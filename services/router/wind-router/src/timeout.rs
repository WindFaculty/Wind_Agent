//! Phase 5 — the six-level time-bound hierarchy, stream progress tracking and
//! typed timeout diagnostics (ADR-017 §5, `docs/adr/ADR-016-model-cost-access-policy.md` §7).
//!
//! Before Phase 5 the router applied one 120s ceiling to queue, quota wait,
//! attempt and stream alike, so a long reasoning stream was cut even when the
//! request budget allowed it and every stop looked like the same generic
//! `Timeout`. This module replaces that with:
//!
//! ```text
//! Task deadline                   supplied from above; bounds the whole task
//! Logical request deadline        acceptance -> queue + quota wait + attempts
//!                                 (starts at acceptance, never reset on retry)
//! Attempt timeout                 one physical provider call (up to 360s)
//! First visible output timeout    wait for the first text/tool output
//! Stream idle timeout             max gap between two useful chunks
//! Transport cleanup grace         bounded wait to stop the worker and free I/O
//! ```
//!
//! Two more pieces live here:
//!
//! * [`AttemptProgress`] — the per-attempt progress tracker. It keeps **two**
//!   deliberately different notions of progress apart, because collapsing them
//!   into one flag is what let a hung first-token bound go unnoticed:
//!   * *meaningful* ([`is_meaningful_event`]) — any model chunk, `ReasoningDelta`
//!     included, and that is what keeps the **idle** bound satisfied. Internal
//!     events (`Started`) and pure SSE keepalives are not progress.
//!   * *visible output* ([`is_visible_output_event`]) — text or tool output, the
//!     only thing a user can actually see. This is what releases the
//!     **first-token** bound, so a model that thinks for minutes without
//!     emitting a token is still caught instead of streaming happily forever.
//!
//!   It records the first byte, first/last meaningful chunk, first visible
//!   output, largest idle gap and the reasoning/content/tool chunk counts.
//! * [`TimeoutDiagnostics`] — the typed explanation of a stop: which
//!   [`TimeoutKind`] fired plus the telemetry above. It rides inside
//!   [`ProviderError::details_safe`] so the frozen `wind-model` contract does
//!   not change, and is surfaced again through
//!   [`crate::RequestStatusResponse::timeout_diagnostics`].
//!
//! Local/queue/quota/deadline timeouts are **never** provider failures: they
//! must not push a credential or provider into cooldown / circuit-open state.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use wind_model::domain::{ModelStreamEvent, ProviderError, ProviderErrorKind, Timestamp};

/// How often the attempt monitor re-evaluates the active time bounds.
const MONITOR_TICK_MS: u64 = 10;

/// Which of the six time bounds stopped the request (Phase 5 §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeoutKind {
    /// Exceeded the logical deadline while queued for a transport turn.
    QueueTimeout,
    /// Exceeded the logical deadline while waiting for a credential/quota.
    QuotaWaitTimeout,
    /// The provider accepted the request but never produced a chunk the user
    /// can see (text or tool output). Reasoning deltas do not satisfy this.
    FirstVisibleOutputTimeout,
    /// The stream stalled between two useful chunks for too long.
    StreamIdleTimeout,
    /// One physical attempt exceeded its per-attempt ceiling.
    AttemptDurationTimeout,
    /// The logical request budget (or the task deadline above it) ran out.
    LogicalDeadlineExceeded,
}

impl TimeoutKind {
    /// Stable list for exhaustiveness tests and diagnostics.
    pub const ALL: [TimeoutKind; 6] = [
        TimeoutKind::QueueTimeout,
        TimeoutKind::QuotaWaitTimeout,
        TimeoutKind::FirstVisibleOutputTimeout,
        TimeoutKind::StreamIdleTimeout,
        TimeoutKind::AttemptDurationTimeout,
        TimeoutKind::LogicalDeadlineExceeded,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            TimeoutKind::QueueTimeout => "queue_timeout",
            TimeoutKind::QuotaWaitTimeout => "quota_wait_timeout",
            TimeoutKind::FirstVisibleOutputTimeout => "first_visible_output_timeout",
            TimeoutKind::StreamIdleTimeout => "stream_idle_timeout",
            TimeoutKind::AttemptDurationTimeout => "attempt_duration_timeout",
            TimeoutKind::LogicalDeadlineExceeded => "logical_deadline_exceeded",
        }
    }

    /// Whether this bound is the logical request deadline (queue/quota/total)
    /// rather than a stream-local bound. Deadline exhaustion commits the durable
    /// `Expired` state; stream/attempt bounds stop the request as `Failed`.
    pub const fn is_deadline_exhaustion(self) -> bool {
        matches!(
            self,
            TimeoutKind::QueueTimeout
                | TimeoutKind::QuotaWaitTimeout
                | TimeoutKind::LogicalDeadlineExceeded
        )
    }
}

/// Configurable knobs behind the six bounds. `Copy` so a runner can carry it
/// across `.await` points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeoutProfile {
    /// Per physical attempt ceiling. Large enough for long reasoning models;
    /// always bounded by the remaining logical deadline.
    pub attempt_timeout_ms: u64,
    /// How long to wait for the first *visible* model chunk (text or tool
    /// output) before giving up. Reasoning deltas deliberately do not satisfy
    /// it — a model that thinks for minutes and never emits a token is a
    /// failure the operator must see, not a healthy stream. Size this bound
    /// above the longest expected reasoning phase of the model in use.
    pub first_visible_output_timeout_ms: u64,
    /// Maximum silence between two useful chunks before the stream is stopped.
    /// Unlike the bound above, reasoning deltas *do* reset this one.
    pub stream_idle_timeout_ms: u64,
    /// Bounded wait to stop the worker and free the transport after a timeout.
    pub transport_cleanup_grace_ms: u64,
    /// A physical attempt is only opened when at least this much logical budget
    /// remains; below it the request expires immediately instead of spending a
    /// provider call that cannot finish.
    pub min_viable_attempt_budget_ms: u64,
}

impl Default for TimeoutProfile {
    fn default() -> Self {
        Self {
            attempt_timeout_ms: 360_000,
            first_visible_output_timeout_ms: 45_000,
            stream_idle_timeout_ms: 30_000,
            transport_cleanup_grace_ms: 4_000,
            min_viable_attempt_budget_ms: 500,
        }
    }
}

/// The resolved six-level hierarchy of one logical request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeoutHierarchy {
    /// Task deadline supplied from above (Wind), when present.
    pub task_deadline_utc: Option<Timestamp>,
    /// Effective logical deadline: the earlier of the request budget and the
    /// task deadline. Starts at acceptance and never resets on retry.
    pub logical_deadline_utc: Timestamp,
    pub attempt_timeout: Duration,
    pub first_visible_output_timeout: Duration,
    pub stream_idle_timeout: Duration,
    pub transport_cleanup_grace: Duration,
}

/// Time source for one attempt. Production uses [`RealClock`]; a test can inject
/// a time-accelerated clock so a multi-minute reasoning stream runs instantly.
pub trait RouterClock: Send + Sync {
    /// Monotonic milliseconds from an arbitrary epoch; used only for durations.
    fn monotonic_ms(&self) -> u64;
    /// Wall-clock UTC used for the persisted telemetry timestamps.
    fn now_utc(&self) -> Timestamp;
}

/// Real monotonic + system clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct RealClock;

impl RouterClock for RealClock {
    fn monotonic_ms(&self) -> u64 {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        START.get_or_init(Instant::now).elapsed().as_millis() as u64
    }

    fn now_utc(&self) -> Timestamp {
        Timestamp::now_utc()
    }
}

/// Whether one canonical stream event is *useful model progress* — the notion
/// that manages the **idle** bound, and only that one.
///
/// `ReasoningDelta` (thinking tokens) counts even before any visible text, as do
/// content deltas and tool-call fragments. The internal lifecycle events
/// (`Started`), usage ticks, commitment/completion markers, errors and cancels
/// carry no model progress; pure SSE keepalive comments never even reach this
/// layer, so they cannot reset an idle timer either.
///
/// Do not use this predicate to decide whether the user has seen anything: an
/// endlessly reasoning model satisfies it forever, which is exactly the trap
/// the first-token bound used to fall into. Use
/// [`is_visible_output_event`] for that question.
pub fn is_meaningful_event(event: &ModelStreamEvent) -> bool {
    matches!(
        event,
        ModelStreamEvent::TextDelta { .. }
            | ModelStreamEvent::ReasoningDelta { .. }
            | ModelStreamEvent::ToolCallStarted { .. }
            | ModelStreamEvent::ToolCallArgumentsDelta { .. }
            | ModelStreamEvent::ToolCallCompleted { .. }
    )
}

/// Whether one canonical stream event is *output the user can actually see* —
/// the notion that manages the **first-token** bound.
///
/// Text and tool-call fragments only. `ReasoningDelta` is explicitly excluded:
/// thinking tokens are real work, but a stream that only thinks has shown the
/// user nothing, and must not be read as "the first token arrived". Usage ticks
/// and the internal lifecycle events (`Started`, commit/complete/cancel/error)
/// are not output either. `ToolCallCompleted` counts: a tool the user can see
/// being invoked is visible output, even though the assembler ignores that event
/// entirely (adapters do not emit it — the assembler owns completion).
pub fn is_visible_output_event(event: &ModelStreamEvent) -> bool {
    matches!(
        event,
        ModelStreamEvent::TextDelta { .. }
            | ModelStreamEvent::ToolCallStarted { .. }
            | ModelStreamEvent::ToolCallArgumentsDelta { .. }
            | ModelStreamEvent::ToolCallCompleted { .. }
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChunkClass {
    Reasoning,
    Content,
    Tool,
}

fn classify_chunk(event: &ModelStreamEvent) -> Option<ChunkClass> {
    match event {
        ModelStreamEvent::ReasoningDelta { .. } => Some(ChunkClass::Reasoning),
        ModelStreamEvent::TextDelta { .. } => Some(ChunkClass::Content),
        ModelStreamEvent::ToolCallStarted { .. }
        | ModelStreamEvent::ToolCallArgumentsDelta { .. }
        | ModelStreamEvent::ToolCallCompleted { .. } => Some(ChunkClass::Tool),
        _ => None,
    }
}

#[derive(Debug, Default)]
struct ProgressState {
    first_byte_at_utc: Option<Timestamp>,
    first_meaningful_chunk_at_utc: Option<Timestamp>,
    last_meaningful_chunk_at_utc: Option<Timestamp>,
    /// Drives the idle bound: any model chunk, reasoning included.
    last_meaningful_monotonic_ms: Option<u64>,
    /// Set by the first text/tool chunk. `None` is the *only* correct way to
    /// ask "has the user seen anything yet" — `last_meaningful_monotonic_ms`
    /// answers a different question and is set by reasoning too.
    first_visible_output_at_utc: Option<Timestamp>,
    /// Visible counterpart of `last_meaningful_monotonic_ms`, for callers that
    /// need to know how long ago the last thing the user could see arrived.
    last_visible_output_monotonic_ms: Option<u64>,
    max_idle_ms: u64,
    reasoning_chunks_count: u64,
    content_chunks_count: u64,
    tool_chunks_count: u64,
    timeout_kind: Option<TimeoutKind>,
}

/// Per-attempt stream progress tracker (Phase 5 §2). Cheap to share behind an
/// `Arc` between the dispatch thread (which calls [`AttemptProgress::observe`])
/// and the async monitor (which calls [`AttemptProgress::evaluate`]).
pub struct AttemptProgress {
    clock: Arc<dyn RouterClock>,
    started_monotonic_ms: u64,
    started_at_utc: Timestamp,
    state: Mutex<ProgressState>,
}

impl AttemptProgress {
    pub fn new(clock: Arc<dyn RouterClock>) -> Self {
        let started_monotonic_ms = clock.monotonic_ms();
        let started_at_utc = clock.now_utc();
        Self {
            clock,
            started_monotonic_ms,
            started_at_utc,
            state: Mutex::new(ProgressState::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, ProgressState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Observe one canonical event. Returns whether it was useful progress
    /// (see [`is_meaningful_event`]); note that a `true` here does **not** mean
    /// the user has seen anything — that is [`is_visible_output_event`].
    pub fn observe(&self, event: &ModelStreamEvent) -> bool {
        let now_monotonic = self.clock.monotonic_ms();
        let now_utc = self.clock.now_utc();
        let class = classify_chunk(event);
        let visible = is_visible_output_event(event);
        let mut state = self.lock();
        if state.first_byte_at_utc.is_none() {
            state.first_byte_at_utc = Some(now_utc);
        }
        let Some(class) = class else {
            return false;
        };
        match class {
            ChunkClass::Reasoning => state.reasoning_chunks_count += 1,
            ChunkClass::Content => state.content_chunks_count += 1,
            ChunkClass::Tool => state.tool_chunks_count += 1,
        }
        if state.first_meaningful_chunk_at_utc.is_none() {
            state.first_meaningful_chunk_at_utc = Some(now_utc);
        }
        state.last_meaningful_chunk_at_utc = Some(now_utc);
        let previous = state
            .last_meaningful_monotonic_ms
            .unwrap_or(self.started_monotonic_ms);
        let idle = now_monotonic.saturating_sub(previous);
        state.max_idle_ms = state.max_idle_ms.max(idle);
        state.last_meaningful_monotonic_ms = Some(now_monotonic);
        if visible {
            if state.first_visible_output_at_utc.is_none() {
                state.first_visible_output_at_utc = Some(now_utc);
            }
            state.last_visible_output_monotonic_ms = Some(now_monotonic);
        }
        true
    }

    /// Monotonic timestamp of the last text/tool chunk, or `None` when the
    /// stream has produced nothing visible yet. Lets a caller tell "never showed
    /// anything" apart from "showed something, then went quiet" without
    /// reaching into the mutex.
    pub fn last_visible_output_monotonic_ms(&self) -> Option<u64> {
        self.lock().last_visible_output_monotonic_ms
    }

    /// Elapsed attempt time in milliseconds.
    pub fn elapsed_ms(&self) -> u64 {
        self.clock
            .monotonic_ms()
            .saturating_sub(self.started_monotonic_ms)
    }

    /// The first time bound that has been exceeded, if any. Deadline takes
    /// precedence, then idle/first-visible-output, then the per-attempt ceiling.
    pub fn evaluate(
        &self,
        profile: &TimeoutProfile,
        deadline_utc: Timestamp,
    ) -> Option<TimeoutKind> {
        if self.clock.now_utc() >= deadline_utc {
            return Some(TimeoutKind::LogicalDeadlineExceeded);
        }
        let now = self.clock.monotonic_ms();
        let elapsed = now.saturating_sub(self.started_monotonic_ms);
        let state = self.lock();
        match state.last_meaningful_monotonic_ms {
            // Idle is asked first: a stream that has gone quiet is a stall even
            // if it never showed anything, and the stall is the actionable fact.
            Some(last) if now.saturating_sub(last) >= profile.stream_idle_timeout_ms => {
                Some(TimeoutKind::StreamIdleTimeout)
            }
            // The first-token bound keys on the *visible* flag, not on the
            // meaningful one, and it is `_` rather than `None` because a stream
            // that thinks for minutes keeps resetting the idle timer above
            // without ever releasing this bound. Measuring it from the attempt
            // start is deliberate: the visible-output wait is one bound for the
            // whole attempt, not restarted by reasoning.
            _ if state.first_visible_output_at_utc.is_none()
                && elapsed >= profile.first_visible_output_timeout_ms =>
            {
                Some(TimeoutKind::FirstVisibleOutputTimeout)
            }
            _ if elapsed >= profile.attempt_timeout_ms => Some(TimeoutKind::AttemptDurationTimeout),
            _ => None,
        }
    }

    /// Record the timeout that stopped the attempt (first one wins).
    pub fn record_timeout(&self, kind: TimeoutKind) {
        let mut state = self.lock();
        if state.timeout_kind.is_none() {
            state.timeout_kind = Some(kind);
        }
    }

    /// The recorded timeout kind, if the monitor stopped this attempt.
    pub fn timeout_kind(&self) -> Option<TimeoutKind> {
        self.lock().timeout_kind
    }

    /// Full typed diagnostics for `kind`, including the largest idle gap seen so
    /// far (which for an idle stop is the stall that triggered it).
    pub fn diagnostics(&self, kind: TimeoutKind) -> TimeoutDiagnostics {
        let now = self.clock.monotonic_ms();
        let state = self.lock();
        let since_last = state
            .last_meaningful_monotonic_ms
            .unwrap_or(self.started_monotonic_ms);
        let max_idle_ms = state.max_idle_ms.max(now.saturating_sub(since_last));
        TimeoutDiagnostics {
            kind,
            elapsed_ms: now.saturating_sub(self.started_monotonic_ms),
            attempt_started_at_utc: self.started_at_utc,
            timed_out_at_utc: self.clock.now_utc(),
            first_byte_at_utc: state.first_byte_at_utc,
            first_meaningful_chunk_at_utc: state.first_meaningful_chunk_at_utc,
            last_meaningful_chunk_at_utc: state.last_meaningful_chunk_at_utc,
            first_visible_output_at_utc: state.first_visible_output_at_utc,
            max_idle_ms,
            reasoning_chunks_count: state.reasoning_chunks_count,
            content_chunks_count: state.content_chunks_count,
            tool_chunks_count: state.tool_chunks_count,
        }
    }
}

/// Typed, self-explaining timeout payload. Persisted inside the canonical error
/// so a client can answer "which bound fired, when, and after how much useful
/// progress" without a second event dialect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimeoutDiagnostics {
    pub kind: TimeoutKind,
    /// Attempt elapsed when the bound fired (0 for a request-level bound that
    /// stopped before any attempt).
    pub elapsed_ms: u64,
    /// When the attempt (or the logical request for a boundary stop) started.
    pub attempt_started_at_utc: Timestamp,
    /// When the bound fired.
    pub timed_out_at_utc: Timestamp,
    #[serde(default)]
    pub first_byte_at_utc: Option<Timestamp>,
    #[serde(default)]
    pub first_meaningful_chunk_at_utc: Option<Timestamp>,
    #[serde(default)]
    pub last_meaningful_chunk_at_utc: Option<Timestamp>,
    /// When the first text/tool chunk arrived. `None` next to a non-zero
    /// `reasoning_chunks_count` is the fingerprint of a model that thought for a
    /// long time and never showed a token — the log reader can tell that case
    /// apart from an idle stall without replaying the stream.
    #[serde(default)]
    pub first_visible_output_at_utc: Option<Timestamp>,
    pub max_idle_ms: u64,
    pub reasoning_chunks_count: u64,
    pub content_chunks_count: u64,
    pub tool_chunks_count: u64,
}

impl TimeoutDiagnostics {
    /// Key under which the diagnostics live inside `ProviderError::details_safe`.
    pub const DETAILS_KEY: &'static str = "router_timeout";

    /// Diagnostics for a bound that fired before/without a physical attempt
    /// (queue, quota wait, logical deadline). All stream telemetry is empty.
    pub fn boundary(
        kind: TimeoutKind,
        started_at_utc: Timestamp,
        elapsed_ms: u64,
        at_utc: Timestamp,
    ) -> Self {
        Self {
            kind,
            elapsed_ms,
            attempt_started_at_utc: started_at_utc,
            timed_out_at_utc: at_utc,
            first_byte_at_utc: None,
            first_meaningful_chunk_at_utc: None,
            last_meaningful_chunk_at_utc: None,
            first_visible_output_at_utc: None,
            max_idle_ms: 0,
            reasoning_chunks_count: 0,
            content_chunks_count: 0,
            tool_chunks_count: 0,
        }
    }

    /// Build the canonical non-retryable timeout error. `retryable = false`
    /// keeps a router-owned timeout out of any retry storm; the error also never
    /// counts toward provider/credential health.
    pub fn to_error(&self, message: impl Into<String>) -> ProviderError {
        let mut error = ProviderError::new(ProviderErrorKind::Timeout, message);
        error.retryable = false;
        let mut details = Map::new();
        details.insert(
            Self::DETAILS_KEY.to_string(),
            serde_json::to_value(self).unwrap_or(Value::Null),
        );
        error.details_safe = Some(Value::Object(details));
        error
    }

    /// Recover the diagnostics from a canonical error, if present.
    pub fn from_error(error: &ProviderError) -> Option<Self> {
        let details = error.details_safe.as_ref()?.get(Self::DETAILS_KEY)?;
        serde_json::from_value(details.clone()).ok()
    }
}

/// Timeout watchdog for one physical attempt. It runs beside the blocking
/// dispatch, re-evaluates the progress tracker and cancels the request token
/// when a bound fires, which makes the provider worker abort.
pub(crate) struct AttemptMonitor {
    handle: tokio::task::JoinHandle<()>,
}

impl AttemptMonitor {
    pub(crate) fn spawn(
        profile: TimeoutProfile,
        progress: Arc<AttemptProgress>,
        cancel: wind_model::domain::CancelToken,
        deadline_utc: Timestamp,
    ) -> Self {
        let handle = tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(MONITOR_TICK_MS)).await;
                if cancel.is_cancelled() {
                    return;
                }
                if let Some(kind) = progress.evaluate(&profile, deadline_utc) {
                    progress.record_timeout(kind);
                    cancel.cancel();
                    return;
                }
            }
        });
        Self { handle }
    }
}

impl Drop for AttemptMonitor {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

/// Whether at least `min_viable_ms` of the logical budget remains. A request
/// that cannot finish a useful attempt must not spend one.
pub fn viable_attempt_budget(now: Timestamp, deadline_utc: Timestamp, min_viable_ms: u64) -> bool {
    if now >= deadline_utc {
        return false;
    }
    if min_viable_ms == 0 {
        return true;
    }
    match now.plus_millis(min_viable_ms.min(i64::MAX as u64) as i64) {
        Some(threshold) => threshold <= deadline_utc,
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    use wind_model::domain::{CommitmentReason, ToolCallStatus};

    #[derive(Debug, Default)]
    struct ManualClock {
        monotonic_ms: AtomicU64,
        utc_seconds: AtomicU64,
    }

    impl ManualClock {
        fn advance_ms(&self, ms: u64) {
            self.monotonic_ms.fetch_add(ms, Ordering::SeqCst);
            self.utc_seconds.fetch_add(ms / 1_000, Ordering::SeqCst);
        }
    }

    impl RouterClock for ManualClock {
        fn monotonic_ms(&self) -> u64 {
            self.monotonic_ms.load(Ordering::SeqCst)
        }

        fn now_utc(&self) -> Timestamp {
            Timestamp::from_unix_seconds(self.utc_seconds.load(Ordering::SeqCst) as i64)
                .expect("valid timestamp")
        }
    }

    fn reasoning(text: &str) -> ModelStreamEvent {
        ModelStreamEvent::ReasoningDelta {
            text: text.to_string(),
        }
    }

    fn text(value: &str) -> ModelStreamEvent {
        ModelStreamEvent::TextDelta {
            text: value.to_string(),
        }
    }

    fn started() -> ModelStreamEvent {
        ModelStreamEvent::Started {
            request_id: "mreq".to_string(),
            provider: "p".to_string(),
            model_id: "m".to_string(),
            attempt: 1,
            at: Timestamp::now_utc(),
        }
    }

    /// A finished tool call. The assembler ignores this event outright, but a
    /// user watching the stream can see the tool being invoked, so it still
    /// counts as visible output.
    fn tool_completed() -> ModelStreamEvent {
        ModelStreamEvent::ToolCallCompleted {
            index: 0,
            call_id: wind_kernel::ToolCallId::new("tl_1").expect("valid tool call id"),
            provider_call_id: None,
            tool_name: "read".to_string(),
            arguments: Value::Null,
            status: ToolCallStatus::ArgumentsComplete,
        }
    }

    #[test]
    fn only_model_chunks_count_as_meaningful_progress() {
        assert!(is_meaningful_event(&reasoning("t")));
        assert!(is_meaningful_event(&text("t")));
        assert!(is_meaningful_event(&ModelStreamEvent::ToolCallStarted {
            index: 0,
            provider_call_id: None,
            tool_name: Some("read".to_string()),
        }));
        assert!(is_meaningful_event(
            &ModelStreamEvent::ToolCallArgumentsDelta {
                index: 0,
                arguments_delta: "{".to_string(),
            }
        ));
        assert!(is_meaningful_event(&tool_completed()));
        // Internal lifecycle events and terminal markers are not model tokens.
        assert!(!is_meaningful_event(&started()));
        assert!(!is_meaningful_event(&ModelStreamEvent::UsageUpdate {
            usage: Default::default(),
        }));
        assert!(!is_meaningful_event(&ModelStreamEvent::Cancelled));
    }

    #[test]
    fn visible_output_is_text_and_tool_only() {
        // Reasoning is real work and therefore progress, but it is not something
        // the user can see — it must not release the first-token bound.
        assert!(!is_visible_output_event(&reasoning("thinking")));
        assert!(is_visible_output_event(&text("t")));
        assert!(is_visible_output_event(
            &ModelStreamEvent::ToolCallStarted {
                index: 0,
                provider_call_id: None,
                tool_name: Some("read".to_string()),
            }
        ));
        assert!(is_visible_output_event(
            &ModelStreamEvent::ToolCallArgumentsDelta {
                index: 0,
                arguments_delta: "{".to_string(),
            }
        ));
        assert!(is_visible_output_event(&tool_completed()));
        // Nothing a user could look at.
        assert!(!is_visible_output_event(&started()));
        assert!(!is_visible_output_event(&ModelStreamEvent::UsageUpdate {
            usage: Default::default(),
        }));
        assert!(!is_visible_output_event(&ModelStreamEvent::Cancelled));
        assert!(!is_visible_output_event(&ModelStreamEvent::Committed {
            reason: CommitmentReason::UserVisibleContent,
            at: Timestamp::now_utc(),
        }));
    }

    /// The core invariant of the split: a stream that only thinks is *alive*
    /// (so the idle bound never fires) yet has shown the user nothing. The bound
    /// that must fire is the first-visible-output one — reporting
    /// `StreamIdleTimeout` here would blame a stall that never happened, and
    /// reporting nothing at all (the old behaviour) is the bug this fixes.
    #[test]
    fn reasoning_only_stream_dies_of_the_first_visible_output_bound() {
        let clock = Arc::new(ManualClock::default());
        let progress = AttemptProgress::new(clock.clone());
        let profile = TimeoutProfile {
            attempt_timeout_ms: 60_000,
            first_visible_output_timeout_ms: 1_000,
            stream_idle_timeout_ms: 2_000,
            ..TimeoutProfile::default()
        };
        let deadline = clock.now_utc().plus_seconds(600).unwrap();

        // 1.2s of unbroken thinking, a delta every 100ms: no idle gap ever
        // reaches 2s, so only the visible-output bound can fire. Nothing fires
        // while the attempt is still under 1s.
        for index in 0..12 {
            clock.advance_ms(100);
            assert!(progress.observe(&reasoning(&format!("think {index}"))));
            if index < 9 {
                assert_eq!(progress.evaluate(&profile, deadline), None);
            }
        }
        assert_eq!(
            progress.evaluate(&profile, deadline),
            Some(TimeoutKind::FirstVisibleOutputTimeout),
            "reasoning alone must not satisfy the first-token bound"
        );

        assert!(
            progress.last_visible_output_monotonic_ms().is_none(),
            "no text or tool chunk ever arrived"
        );
        let diagnostics = progress.diagnostics(TimeoutKind::FirstVisibleOutputTimeout);
        assert_eq!(diagnostics.reasoning_chunks_count, 12);
        assert!(
            diagnostics.first_meaningful_chunk_at_utc.is_some(),
            "the model was busy the whole time"
        );
        assert!(
            diagnostics.first_visible_output_at_utc.is_none(),
            "…and busy is not the same as visible"
        );
    }

    /// The mirror image of the test above: one text delta releases the
    /// first-token bound for good, while a later silence is still caught by the
    /// idle bound. Elapsed time alone never re-arms the first-token bound.
    #[test]
    fn text_output_clears_the_first_visible_bound_while_idle_still_fires() {
        let clock = Arc::new(ManualClock::default());
        let progress = AttemptProgress::new(clock.clone());
        let profile = TimeoutProfile {
            attempt_timeout_ms: 60_000,
            first_visible_output_timeout_ms: 1_000,
            stream_idle_timeout_ms: 2_000,
            ..TimeoutProfile::default()
        };
        let deadline = clock.now_utc().plus_seconds(600).unwrap();

        assert!(progress.observe(&reasoning("think")));
        clock.advance_ms(600);
        assert_eq!(progress.evaluate(&profile, deadline), None);

        assert!(progress.observe(&text("answer")));
        assert_eq!(progress.last_visible_output_monotonic_ms(), Some(600));

        // Past the first-token bound (1s) but still talking: the first-token
        // bound is released and must not fire again, and the 1.2s gap is under
        // the idle bound.
        clock.advance_ms(1_200);
        assert_eq!(progress.evaluate(&profile, deadline), None);

        // A further 1s of silence crosses the 2s idle bound: that is the bound
        // that owns a stall after output.
        clock.advance_ms(1_000);
        assert_eq!(
            progress.evaluate(&profile, deadline),
            Some(TimeoutKind::StreamIdleTimeout)
        );
        assert!(progress
            .diagnostics(TimeoutKind::StreamIdleTimeout)
            .first_visible_output_at_utc
            .is_some());
    }

    /// The idle half of the split, on its own: thinking keeps a stream alive
    /// across gaps that would otherwise read as a stall. The first-token bound
    /// is pushed out of the way on purpose (visible output arrives first), so
    /// this test only ever exercises the idle timer.
    #[test]
    fn reasoning_deltas_reset_the_idle_counter() {
        let clock = Arc::new(ManualClock::default());
        let progress = AttemptProgress::new(clock.clone());
        let profile = TimeoutProfile {
            attempt_timeout_ms: 60_000,
            first_visible_output_timeout_ms: 1_000,
            stream_idle_timeout_ms: 2_000,
            ..TimeoutProfile::default()
        };
        let deadline = clock.now_utc().plus_seconds(60).unwrap();

        // An internal Started event is not progress and cannot start the idle
        // countdown.
        assert!(!progress.observe(&started()));
        assert!(progress.observe(&text("hello")));
        clock.advance_ms(1_500);
        assert_eq!(progress.evaluate(&profile, deadline), None);

        // Thinking mid-stream still counts: a 1.5s reasoning gap is under the
        // idle bound, a further 0.6s is not.
        assert!(progress.observe(&reasoning("think")));
        clock.advance_ms(1_500);
        assert_eq!(progress.evaluate(&profile, deadline), None);
        clock.advance_ms(600);
        assert_eq!(
            progress.evaluate(&profile, deadline),
            Some(TimeoutKind::StreamIdleTimeout)
        );
    }

    #[test]
    fn attempt_ceiling_bounds_an_endlessly_progressing_stream() {
        let clock = Arc::new(ManualClock::default());
        let progress = AttemptProgress::new(clock.clone());
        let profile = TimeoutProfile {
            attempt_timeout_ms: 10_000,
            // Deliberately above the attempt ceiling: this stream never emits a
            // visible token, so the point of the test is which of the two
            // whole-attempt bounds gets there first.
            first_visible_output_timeout_ms: 30_000,
            stream_idle_timeout_ms: 5_000,
            ..TimeoutProfile::default()
        };
        let deadline = clock.now_utc().plus_seconds(3_600).unwrap();
        // Progress every second: neither first-visible-output nor idle fires,
        // but the attempt ceiling eventually does.
        for _ in 0..10 {
            clock.advance_ms(1_000);
            progress.observe(&reasoning("tick"));
        }
        clock.advance_ms(1_000);
        assert_eq!(
            progress.evaluate(&profile, deadline),
            Some(TimeoutKind::AttemptDurationTimeout)
        );
    }

    #[test]
    fn logical_deadline_takes_precedence_over_stream_bounds() {
        let clock = Arc::new(ManualClock::default());
        let progress = AttemptProgress::new(clock.clone());
        let profile = TimeoutProfile::default();
        let deadline = clock.now_utc().plus_seconds(1).unwrap();
        progress.observe(&reasoning("t"));
        // Move past the logical deadline while progress is recent.
        clock.advance_ms(1_500);
        assert_eq!(
            progress.evaluate(&profile, deadline),
            Some(TimeoutKind::LogicalDeadlineExceeded)
        );
    }

    #[test]
    fn diagnostics_roundtrip_and_carry_telemetry() {
        let clock = Arc::new(ManualClock::default());
        let progress = AttemptProgress::new(clock.clone());
        progress.observe(&started());
        clock.advance_ms(100);
        for _ in 0..3 {
            progress.observe(&reasoning("r"));
            clock.advance_ms(50);
        }
        progress.observe(&text("hello"));
        progress.observe(&ModelStreamEvent::ToolCallStarted {
            index: 0,
            provider_call_id: None,
            tool_name: None,
        });

        let diagnostics = progress.diagnostics(TimeoutKind::StreamIdleTimeout);
        assert_eq!(diagnostics.reasoning_chunks_count, 3);
        assert_eq!(diagnostics.content_chunks_count, 1);
        assert_eq!(diagnostics.tool_chunks_count, 1);
        assert!(diagnostics.first_byte_at_utc.is_some());
        assert!(diagnostics.first_meaningful_chunk_at_utc.is_some());
        assert!(diagnostics.last_meaningful_chunk_at_utc.is_some());
        assert!(
            diagnostics.first_visible_output_at_utc.is_some(),
            "the text delta is the first thing the user could see"
        );
        assert_eq!(diagnostics.kind, TimeoutKind::StreamIdleTimeout);

        let error = diagnostics.to_error("router stream idle timeout");
        assert_eq!(error.kind, ProviderErrorKind::Timeout);
        assert!(
            !error.retryable,
            "a local timeout is not a retry storm input"
        );
        let recovered = TimeoutDiagnostics::from_error(&error).expect("diagnostics recover");
        assert_eq!(recovered, diagnostics);

        let serialized = serde_json::to_string(&error).unwrap();
        assert!(serialized.contains("stream_idle_timeout"));
        assert!(serialized.contains("elapsed_ms"));
        assert!(!serialized.to_lowercase().contains("bearer"));
    }

    #[test]
    fn viable_budget_gate_refuses_a_hopeless_attempt() {
        let now = Timestamp::from_unix_seconds(1_800_000_000).unwrap();
        let soon = now.plus_millis(2_000).unwrap();
        assert!(!viable_attempt_budget(now, soon, 5_000));
        assert!(viable_attempt_budget(now, soon, 1_000));
        let far = now.plus_seconds(60).unwrap();
        assert!(viable_attempt_budget(now, far, 5_000));
        assert!(!viable_attempt_budget(soon, soon, 0));
    }

    #[test]
    fn timeout_kinds_are_stable_and_serialize() {
        for kind in TimeoutKind::ALL {
            let raw = serde_json::to_string(&kind).unwrap();
            let parsed: TimeoutKind = serde_json::from_str(&raw).unwrap();
            assert_eq!(parsed, kind);
            assert!(!kind.as_str().is_empty());
            assert_eq!(parsed.as_str(), kind.as_str());
        }
        assert!(TimeoutKind::QueueTimeout.is_deadline_exhaustion());
        assert!(!TimeoutKind::StreamIdleTimeout.is_deadline_exhaustion());
    }
}
