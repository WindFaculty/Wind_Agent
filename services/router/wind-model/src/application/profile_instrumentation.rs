//! P3.2 — per-model call instrumentation wired into the real dispatch path.
//!
//! [`crate::routing::model_profile`] owns the *arithmetic* (latency EMA,
//! error-rate EMA, tool-argument rejection ratio). It owns no lifecycle: a
//! profile only ever changes because somebody called
//! [`ModelProfileTracker::record`](crate::routing::model_profile::ModelProfileTracker::record),
//! and until P3.2 nothing in production did. This module is that caller.
//!
//! # Where the facts come from
//!
//! Every observation is taken inside [`ModelGatewayService::dispatch_candidates`]
//! (`application/dispatch.rs`), at the one place a physical attempt reaches a
//! verdict. Both arms of that match — the success and the failure — are
//! covered, so a model call cannot reach the tracker through one path and miss
//! the other. Nothing here re-derives an outcome from a heuristic: the verdict,
//! the measured elapsed time and the reported usage are the same values the
//! gateway already produced for routing and for the attempt ledger.
//!
//! # One attempt, one sample
//!
//! A sample is recorded per **physical attempt**, not per logical request. The
//! tracker is keyed by `model_id`, and a request that retries three times on
//! model A then falls back to model B has no single model to attribute the
//! logical request to — each attempt does. A retry is also a real observation:
//! it is evidence that the model failed once, and folding it into the next
//! success would erase exactly the flakiness the profile exists to measure.
//!
//! # Fail-closed on tool arguments
//!
//! [`ModelOutcome::Failure`] is recorded for a failure and carries no tool
//! sample — the tracker enforces that (`model_profile.rs`, the success arm is
//! the only one that touches `tool_call_samples`). For a success, the flag is
//! read off the delivered response: `true` only when a tool call in that
//! response came back with [`ToolCallStatus::Invalid`], which the assembler
//! sets when the arguments were not a JSON object or did not parse. Policy
//! denials, sandbox failures and timeouts are `Failure`, never this flag.
//!
//! # Stating emission rather than inferring it
//!
//! The tracker accepts an observation either through `record` — which infers
//! emission from the outcome, counting every success as a tool call — or
//! through `record_observation`, which takes the fact explicitly. This module
//! uses the second. The inference is wrong here, and wrong in the direction
//! that hides defects: a text-only response carries no tool arguments, so it is
//! not evidence that a model writes valid ones, and counting it in the
//! denominator drags `invalid_tool_arg_rate` toward zero for a model that never
//! emitted a call at all. The dispatch loop is the only place that can state
//! the fact, because only there is the delivered response in hand.
//!
//! Failures record [`ToolEmission::NoToolCall`] unconditionally. A dying stream
//! may well have emitted a fragment, but the runtime never judged those
//! arguments — they were truncated mid-flight — so admitting them to the
//! denominator would count an unjudged emission as a clean one. That is the
//! fail-closed direction: a rejected argument can lower the rate, never raise
//! it.

use crate::domain::{ToolCallStatus, Usage};
use crate::routing::model_profile::{
    ModelObservation, ModelOutcome, ModelProfileTracker, ProfilePolicy, ProfileSnapshot,
    ToolEmission,
};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// Raw per-attempt facts, kept so a reader can audit what the EMAs were built
/// from instead of trusting a smoothed number.
///
/// Bounded: the deque drops its oldest entry when full. This is a process-local
/// diagnostic tail, not the durable raw-event store — durability is P3.1's
/// owner and its SQLite port. Losing the tail loses diagnostics; it must never
/// cost unbounded memory in a long-running process.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelAttemptEvent {
    /// Logical request id. Shared by every attempt of one request, which is
    /// what makes a retry groupable.
    pub request_id: String,
    /// Attempts spent on this request so far, including this one. `1` means no
    /// retry happened.
    pub request_attempt: u32,
    /// The gateway's own per-route attempt counter (`AttemptRecord::attempt`).
    pub route_attempt: u32,
    pub model_id: String,
    pub provider_id: String,
    pub instance_id: String,
    pub outcome: ModelOutcome,
    /// Measured wall time of the physical attempt, in milliseconds.
    pub latency_ms: u64,
    /// True when this attempt ran against a fallback candidate.
    pub fallback: bool,
    /// Stream commitment at the moment the attempt ended.
    pub committed: bool,
    /// What the delivered response actually contained.
    ///
    /// Carried because it is the denominator of `invalid_tool_arg_rate`, and a
    /// raw event that omits it cannot rebuild that rate: the tracker consumes
    /// the fact here, so the event that outlives the process would not hold it.
    /// P3.3 wants derived statistics rebuilt from raw facts, and this field is
    /// the difference between a replay that reproduces the rate and one that
    /// silently reports no samples at all.
    pub emission: ToolEmission,
    /// Canonical provider error kind, when the attempt failed.
    pub error_kind: Option<String>,
    /// Where in the stream lifecycle the attempt failed.
    pub failure_phase: Option<String>,
    /// Provider-reported (or assembler-estimated) usage. `None` when the
    /// attempt produced none — never a zero-filled row, which would read as
    /// "this call was free" instead of "this call was not measured".
    pub usage: Option<Usage>,
    /// Wall-clock milliseconds when the sample was folded into the profile.
    pub recorded_at_ms: u64,
}

impl ModelAttemptEvent {
    /// True when this attempt is a retry of the same logical request.
    pub fn is_retry(&self) -> bool {
        self.request_attempt > 1
    }
}

/// Why one raw attempt fact did not reach durable storage.
///
/// Deliberately opaque. The sink knows whether SQLite was locked, the disk was
/// full or the row was malformed, and none of that changes what the caller must
/// do with it, which is count the loss and keep serving the model call.
///
/// Carries no part of the event. A sink that reported its failure by echoing
/// the row would turn the error path into a place secrets and prompt text could
/// be printed from, which is the one thing the raw-fact rules forbid.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ModelAttemptSinkError {
    #[error("model attempt sink unavailable: {0}")]
    Unavailable(String),
    #[error("model attempt sink rejected the event: {0}")]
    Rejected(String),
}

/// Where a raw attempt fact goes when it must outlive the process (P3.1).
///
/// # Why a trait and not a dependency
///
/// `wind-model` cannot write to SQLite. Its whole dependency list is
/// `wind-kernel`, serde, serde_json, thiserror and tracing — adding rusqlite or
/// `wind-adapters` would point the service layer at the infrastructure layer
/// and invert the hexagonal rule the rest of the tree is built on. So the
/// destination is declared here and implemented in the layer that owns storage.
///
/// # Why this is not `ProfileStore`
///
/// `ProfileStore` holds the smoothed aggregates these events are the raw
/// evidence FOR. Routing raw facts through it would leave the EMA as the only
/// copy of them — the single arrangement P3.3 exists to undo, and one that
/// would also lose every attempt the deque dropped.
pub trait ModelAttemptSink: Send + Sync + std::fmt::Debug {
    /// Persist one raw attempt fact.
    ///
    /// Returning `Err` records a loss. It must not panic, and it must not hold
    /// the caller longer than the store's own latency budget: this runs inside
    /// the dispatch path, after a provider call has already been paid for.
    fn persist(&self, event: &ModelAttemptEvent) -> Result<(), ModelAttemptSinkError>;
}

/// A sink that keeps nothing, so instrumentation can be built without one.
///
/// Not the same as a sink that fails: this one succeeds at doing nothing,
/// which keeps `persist_failures` at zero and would hide a wiring mistake. Use
/// it only where the absence of durability is the intended, documented state.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoAttemptSink;

impl ModelAttemptSink for NoAttemptSink {
    fn persist(&self, _event: &ModelAttemptEvent) -> Result<(), ModelAttemptSinkError> {
        Ok(())
    }
}

/// How many raw events the process-local tail keeps. Oldest are dropped first.
const DEFAULT_EVENT_CAPACITY: usize = 512;

/// Tracker plus the raw events behind it, shared by every worker in the
/// process.
///
/// Cheap to clone and to hand to the gateway: both halves are `Arc`-backed.
#[derive(Debug, Clone)]
pub struct ModelProfileInstrumentation {
    tracker: Arc<ModelProfileTracker>,
    events: Arc<Mutex<VecDeque<ModelAttemptEvent>>>,
    capacity: usize,
    /// Durable destination for the same raw facts (P3.1). `None` preserves the
    /// behaviour this module had before P3.1: a process-local tail and nothing
    /// else, which is what a unit test and an unwired process both want.
    sink: Option<Arc<dyn ModelAttemptSink>>,
    /// Raw facts that were observed and did NOT reach durable storage.
    ///
    /// P3.1's gate is "không mất request lặng lẽ" — no request disappears
    /// quietly. A silent drop is indistinguishable from a request that never
    /// happened, which is the failure this counter exists to make visible.
    persist_failures: Arc<AtomicU64>,
}

impl Default for ModelProfileInstrumentation {
    fn default() -> Self {
        Self::with_policy(ProfilePolicy::default())
    }
}

impl ModelProfileInstrumentation {
    /// Process-local instrumentation with the default smoothing policy.
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_policy(policy: ProfilePolicy) -> Self {
        Self {
            tracker: Arc::new(ModelProfileTracker::new(policy)),
            events: Arc::new(Mutex::new(VecDeque::new())),
            capacity: DEFAULT_EVENT_CAPACITY,
            sink: None,
            persist_failures: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Instrumentation whose smoothing state lives in a shared store, so it
    /// survives a restart and is visible to every worker reading it.
    pub fn with_store(
        policy: ProfilePolicy,
        store: Arc<dyn crate::routing::model_profile::ProfileStore>,
    ) -> Self {
        Self {
            tracker: Arc::new(ModelProfileTracker::with_store(policy, store)),
            events: Arc::new(Mutex::new(VecDeque::new())),
            capacity: DEFAULT_EVENT_CAPACITY,
            sink: None,
            persist_failures: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Also persist every raw attempt fact to `sink` (P3.1).
    ///
    /// The tail and the sink receive the SAME event, not two summaries of it.
    /// They exist for different readers — the tail answers "what just happened",
    /// the sink answers "what happened before the process restarted" — and a
    /// store built from a second, separately-assembled record is a store whose
    /// disagreements with the tail cannot be attributed to either one.
    pub fn with_sink(mut self, sink: Arc<dyn ModelAttemptSink>) -> Self {
        self.sink = Some(sink);
        self
    }

    /// Raw facts observed since construction that the sink refused.
    ///
    /// A non-zero value means the durable store is behind the process. It does
    /// NOT fail a model call: losing telemetry is worse than losing nothing,
    /// but failing a paid provider request because a diagnostic row did not
    /// fit would be a worse trade than either.
    pub fn persist_failures(&self) -> u64 {
        self.persist_failures.load(Ordering::Relaxed)
    }

    /// Facts observed by the sink's owner, when there is one.
    pub fn has_durable_sink(&self) -> bool {
        self.sink.is_some()
    }

    /// Bound on the retained raw events. A smaller tail drops older facts
    /// sooner; it never changes what the tracker recorded.
    pub fn with_capacity(mut self, capacity: usize) -> Self {
        self.capacity = capacity.max(1);
        self
    }

    pub fn tracker(&self) -> &Arc<ModelProfileTracker> {
        &self.tracker
    }

    /// Fold one physical attempt into the profile and append its raw facts.
    ///
    /// `emission` states what the response actually contained. It is a
    /// parameter rather than something derived from `outcome` because the
    /// tracker gates the tool-argument denominator on it and only the caller
    /// holding the delivered response knows the answer — see the module note.
    ///
    /// `usage` is the usage the attempt actually produced. A failed attempt
    /// carries whatever the dying stream had accumulated (the gateway puts it
    /// on the error's safe details), so a timeout after minutes of billed
    /// reasoning is not recorded as a free call.
    ///
    /// Returns `true` when this call created the model's first profile.
    #[allow(clippy::too_many_arguments)]
    pub fn record_attempt(
        &self,
        request_id: &str,
        request_attempt: u32,
        route_attempt: u32,
        model_id: &str,
        provider_id: &str,
        instance_id: &str,
        outcome: ModelOutcome,
        emission: ToolEmission,
        latency_ms: u64,
        fallback: bool,
        committed: bool,
        error_kind: Option<String>,
        failure_phase: Option<String>,
        usage: Option<Usage>,
        now_ms: u64,
    ) -> bool {
        // The tracker is the authority for the numbers; the tail is only ever
        // a copy of what it was given.
        let created = self.tracker.record_observation(
            model_id,
            ModelObservation::new(outcome, emission, Some(latency_ms), now_ms),
        );

        let event = ModelAttemptEvent {
            request_id: request_id.to_string(),
            request_attempt,
            route_attempt,
            model_id: model_id.to_string(),
            provider_id: provider_id.to_string(),
            instance_id: instance_id.to_string(),
            outcome,
            latency_ms,
            fallback,
            committed,
            emission,
            error_kind,
            failure_phase,
            usage: usage.filter(|usage| !usage.is_empty()),
            recorded_at_ms: now_ms,
        };
        // Durable before volatile. If the process dies between the two, the
        // row survives and the tail does not -- which is the direction to
        // fail, because the tail is a convenience and the row is the record.
        self.persist(&event);
        self.push_event(event);
        created
    }

    /// Hand one fact to the durable sink, counting a refusal instead of
    /// propagating it.
    fn persist(&self, event: &ModelAttemptEvent) {
        let Some(sink) = self.sink.as_ref() else {
            return;
        };
        if sink.persist(event).is_err() {
            self.persist_failures.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn push_event(&self, event: ModelAttemptEvent) {
        let mut events = self.events.lock().unwrap_or_else(PoisonError::into_inner);
        if events.len() >= self.capacity {
            events.pop_front();
        }
        events.push_back(event);
    }

    /// Raw events, oldest first.
    pub fn events(&self) -> Vec<ModelAttemptEvent> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }

    /// Events belonging to one logical request, in the order they were taken.
    pub fn events_for_request(&self, request_id: &str) -> Vec<ModelAttemptEvent> {
        self.events()
            .into_iter()
            .filter(|event| event.request_id == request_id)
            .collect()
    }

    /// Snapshots for every observed model, in `model_id` order.
    pub fn snapshots(&self) -> Vec<ProfileSnapshot> {
        self.tracker.snapshots()
    }

    /// Snapshot for one model, or `None` when that model was never called.
    pub fn snapshot(&self, model_id: &str) -> Option<ProfileSnapshot> {
        self.tracker.snapshot(model_id)
    }
}

/// What a delivered response says about tool calls, as the two facts the
/// tracker needs: did any call get emitted at all (the denominator), and did
/// any of them come back malformed (the numerator).
///
/// The argument verdict is `true` only for a tool call whose arguments did not
/// parse or were not a JSON object — the shape faults
/// [`crate::streaming::StreamAssembler`] marks [`ToolCallStatus::Invalid`]. A
/// response with no tool call at all is a plain success: it rejected no
/// arguments, and it also contributes nothing to the denominator, because
/// never having emitted a call is not evidence of writing valid ones.
pub fn tool_emission(response: &crate::domain::ModelResponse) -> (ToolEmission, bool) {
    if response.tool_calls.is_empty() {
        return (ToolEmission::NoToolCall, false);
    }
    let invalid = response
        .tool_calls
        .iter()
        .any(|call| call.status == ToolCallStatus::Invalid);
    (ToolEmission::ToolCallEmitted, invalid)
}

/// Usage carried by a failed attempt, when the dying stream had accumulated
/// any.
///
/// The gateway attaches it to the error's safe details so a request that runs
/// to its deadline after streaming reasoning is not recorded as free. An
/// all-null block parses cleanly into a default `Usage`, so emptiness is
/// filtered explicitly: "no measurement" must not become "zero tokens".
pub fn partial_usage(details: Option<&serde_json::Value>) -> Option<Usage> {
    let raw = details?.get("partial_usage")?;
    let usage: Usage = serde_json::from_value(raw.clone()).ok()?;
    if usage.is_empty() {
        None
    } else {
        Some(usage)
    }
}
