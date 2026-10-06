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
//!
//! # Caller-declared identity (P3.4)
//!
//! [`ModelAttemptEvent::provenance`] carries whatever identity the caller
//! supplied for the logical request ([`CallerProvenance`]) and nothing more. It
//! is metadata, not behaviour: the dispatch path passes it straight through to
//! the raw fact and never branches on it, so declaring a provenance cannot
//! change which route is chosen, what a retry is allowed to do, or how a profile
//! is keyed. A field that fed a routing decision would be a different contract,
//! and one this module must not grow.

use crate::domain::{CallerProvenance, ToolCallStatus, Usage};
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
    /// Identity the caller stated for the logical request, or `None` when it
    /// stated none.
    ///
    /// Only ever copied from the value the caller passed to
    /// [`ModelProfileInstrumentation::record_attempt_with_provenance`]; nothing
    /// in this module derives one. `None` means "the caller said nothing", which
    /// is a different claim from any value the caller did supply, so it is never
    /// collapsed into a placeholder version string.
    ///
    /// Added after the fields above: the attribute pair keeps an event written by
    /// an older build deserializing unchanged, and keeps one with no provenance
    /// serializing to exactly the field set it had before, so the durable sinks
    /// that map these fields onto columns are unaffected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<CallerProvenance>,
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
    /// Whether this destination intends to persist events. This is a contract
    /// declaration, not a health check or proof of durability. A diagnostic
    /// sink that discards rows must override it to return false.
    fn is_durable(&self) -> bool {
        true
    }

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
    fn is_durable(&self) -> bool {
        false
    }

    fn persist(&self, _event: &ModelAttemptEvent) -> Result<(), ModelAttemptSinkError> {
        Ok(())
    }
}

/// How many raw events the process-local tail keeps. Oldest are dropped first.
const DEFAULT_EVENT_CAPACITY: usize = 512;

/// Process-local telemetry completeness since instrumentation construction.
///
/// Counters measure observations and sink acknowledgements, not billing,
/// database row counts or recovery after a restart. In particular, all zeros
/// mean no attempts have been observed; they do not certify a healthy store.
/// Independently sampled atomics are eventually consistent while attempts are
/// in flight. Once writers are quiescent, observed_attempts equals persisted
/// plus refused plus unconfigured attempts. Tail evictions affect diagnostics
/// only and must never be subtracted from persisted acknowledgements.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelObservabilitySnapshot {
    pub observed_attempts: u64,
    /// Successful acknowledgements from a sink declaring durability.
    pub persisted_attempts: u64,
    pub refused_attempts: u64,
    /// No sink or a sink explicitly declaring that it discards events.
    pub unconfigured_attempts: u64,
    pub tail_evictions: u64,
    pub retained_tail_events: usize,
    pub tail_capacity: usize,
    /// Configured persistence intent, independent of acknowledgement counts.
    pub durable_sink: bool,
}

#[derive(Debug, Default)]
struct ObservabilityCounters {
    observed: AtomicU64,
    persisted: AtomicU64,
    unconfigured: AtomicU64,
    tail_evictions: AtomicU64,
}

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
    completeness: Arc<ObservabilityCounters>,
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
            completeness: Arc::new(ObservabilityCounters::default()),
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
            completeness: Arc::new(ObservabilityCounters::default()),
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
        self.sink.as_ref().is_some_and(|sink| sink.is_durable())
    }

    /// Read-only, eventually consistent process-local loss diagnostics.
    pub fn observability_snapshot(&self) -> ModelObservabilitySnapshot {
        let retained_tail_events = self
            .events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len();
        ModelObservabilitySnapshot {
            observed_attempts: self.completeness.observed.load(Ordering::Relaxed),
            persisted_attempts: self.completeness.persisted.load(Ordering::Relaxed),
            refused_attempts: self.persist_failures(),
            unconfigured_attempts: self.completeness.unconfigured.load(Ordering::Relaxed),
            tail_evictions: self.completeness.tail_evictions.load(Ordering::Relaxed),
            retained_tail_events,
            tail_capacity: self.capacity,
            durable_sink: self.has_durable_sink(),
        }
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
    /// Declares no caller identity. Use
    /// [`Self::record_attempt_with_provenance`] when the caller supplied some;
    /// this entry point stays exactly what it was so an existing caller cannot
    /// acquire an identity by accident.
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
        self.record_attempt_with_provenance(
            request_id,
            request_attempt,
            route_attempt,
            model_id,
            provider_id,
            instance_id,
            outcome,
            emission,
            latency_ms,
            fallback,
            committed,
            error_kind,
            failure_phase,
            usage,
            None,
            now_ms,
        )
    }

    /// [`Self::record_attempt`], plus the identity the caller stated for the
    /// logical request (P3.4).
    ///
    /// `provenance` is copied onto the raw fact and nowhere else: the profile
    /// still accumulates under the same key it always did, and the sink still
    /// receives the same event. Declaring an identity therefore changes what the
    /// record *says* about who called, never which model is chosen, whether a
    /// retry happens, or how long it waits.
    ///
    /// A provenance that states nothing — or only blanks — is stored as `None`,
    /// so "the caller declared an empty identity" and "the caller declared
    /// nothing" cannot be told apart downstream. That is deliberate: an empty
    /// version string would otherwise read as a real, blank-valued version.
    #[allow(clippy::too_many_arguments)]
    pub fn record_attempt_with_provenance(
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
        provenance: Option<&CallerProvenance>,
        now_ms: u64,
    ) -> bool {
        self.completeness.observed.fetch_add(1, Ordering::Relaxed);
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
            provenance: provenance
                .cloned()
                .map(CallerProvenance::normalized)
                .filter(|provenance| !provenance.is_empty()),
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
            self.completeness
                .unconfigured
                .fetch_add(1, Ordering::Relaxed);
            return;
        };
        if !sink.is_durable() {
            self.completeness
                .unconfigured
                .fetch_add(1, Ordering::Relaxed);
        } else if sink.persist(event).is_err() {
            self.persist_failures.fetch_add(1, Ordering::Relaxed);
        } else {
            self.completeness.persisted.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn push_event(&self, event: ModelAttemptEvent) {
        let mut events = self.events.lock().unwrap_or_else(PoisonError::into_inner);
        if events.len() >= self.capacity {
            events.pop_front();
            self.completeness
                .tail_evictions
                .fetch_add(1, Ordering::Relaxed);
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
