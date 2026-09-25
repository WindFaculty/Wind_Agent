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
//! First meaningful event timeout  wait for the first useful model chunk
//! Stream idle timeout             max gap between two useful chunks
//! Transport cleanup grace         bounded wait to stop the worker and free I/O
//! ```
//!
//! Two more pieces live here:
//!
//! * [`AttemptProgress`] — the per-attempt progress tracker. `ReasoningDelta`
//!   (thinking tokens) counts as progress even before any visible text, while
//!   internal events (`Started`) and pure SSE keepalives do **not**. It records
//!   the first byte, first/last meaningful chunk, largest idle gap and the
//!   reasoning/content/tool chunk counts.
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
    /// The provider accepted the request but never produced a useful chunk.
    FirstMeaningfulEventTimeout,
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
        TimeoutKind::FirstMeaningfulEventTimeout,
        TimeoutKind::StreamIdleTimeout,
        TimeoutKind::AttemptDurationTimeout,
        TimeoutKind::LogicalDeadlineExceeded,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            TimeoutKind::QueueTimeout => "queue_timeout",
            TimeoutKind::QuotaWaitTimeout => "quota_wait_timeout",
            TimeoutKind::FirstMeaningfulEventTimeout => "first_meaningful_event_timeout",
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
    /// How long to wait for the first useful model chunk before giving up.
    pub first_meaningful_event_timeout_ms: u64,
    /// Maximum silence between two useful chunks before the stream is stopped.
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
            first_meaningful_event_timeout_ms: 45_000,
            stream_idle_timeout_ms: 30_000,
            transport_cleanup_grace_ms: 4_000,
            min_viable_attempt_budget_ms: 500,
        }
    }
}

impl TimeoutProfile {
    /// Preset tuned for models that think for a long time before any visible
    /// output: a very generous first-event window and attempt ceiling.
    pub const fn reasoning() -> Self {
        Self {
            attempt_timeout_ms: 360_000,
            first_meaningful_event_timeout_ms: 120_000,
            stream_idle_timeout_ms: 60_000,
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
    pub first_meaningful_event_timeout: Duration,
    pub stream_idle_timeout: Duration,
    pub transport_cleanup_grace: Duration,
}

impl TimeoutHierarchy {
    /// Resolve the profile against the request's logical deadline and the
    /// optional task deadline bound.
    pub fn resolve(
        profile: &TimeoutProfile,
        logical_deadline_utc: Timestamp,
        task_deadline_utc: Option<Timestamp>,
    ) -> Self {
        let effective = match task_deadline_utc {
            Some(task) if task < logical_deadline_utc => task,
            _ => logical_deadline_utc,
        };
        Self {
            task_deadline_utc,
            logical_deadline_utc: effective,
            attempt_timeout: Duration::from_millis(profile.attempt_timeout_ms),
            first_meaningful_event_timeout: Duration::from_millis(
                profile.first_meaningful_event_timeout_ms,
            ),
            stream_idle_timeout: Duration::from_millis(profile.stream_idle_timeout_ms),
            transport_cleanup_grace: Duration::from_millis(profile.transport_cleanup_grace_ms),
        }
    }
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

/// Whether one canonical stream event is *useful model progress*.
///
/// `ReasoningDelta` (thinking tokens) counts even before any visible text, as do
/// content deltas and tool-call fragments. The internal lifecycle events
/// (`Started`), usage ticks, commitment/completion markers, errors and cancels
/// carry no model progress; pure SSE keepalive comments never even reach this
/// layer, so they cannot reset an idle timer either.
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
    last_meaningful_monotonic_ms: Option<u64>,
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

    /// Observe one canonical event. Returns whether it was useful progress.
    pub fn observe(&self, event: &ModelStreamEvent) -> bool {
        let now_monotonic = self.clock.monotonic_ms();
        let now_utc = self.clock.now_utc();
        let class = classify_chunk(event);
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
        true
    }

    /// Elapsed attempt time in milliseconds.
    pub fn elapsed_ms(&self) -> u64 {
        self.clock
            .monotonic_ms()
            .saturating_sub(self.started_monotonic_ms)
    }

    /// The first time bound that has been exceeded, if any. Deadline takes
    /// precedence, then first-event/idle, then the per-attempt ceiling.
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
            Some(last) if now.saturating_sub(last) >= profile.stream_idle_timeout_ms => {
                Some(TimeoutKind::StreamIdleTimeout)
            }
            None if elapsed >= profile.first_meaningful_event_timeout_ms => {
                Some(TimeoutKind::FirstMeaningfulEventTimeout)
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
        // Internal lifecycle events and terminal markers are not model tokens.
        assert!(!is_meaningful_event(&started()));
        assert!(!is_meaningful_event(&ModelStreamEvent::UsageUpdate {
            usage: Default::default(),
        }));
        assert!(!is_meaningful_event(&ModelStreamEvent::Cancelled));
    }

    #[test]
    fn reasoning_deltas_are_progress_and_reset_the_idle_counter() {
        let clock = Arc::new(ManualClock::default());
        let progress = AttemptProgress::new(clock.clone());
        let profile = TimeoutProfile {
            first_meaningful_event_timeout_ms: 1_000,
            stream_idle_timeout_ms: 2_000,
            ..TimeoutProfile::default()
        };
        let deadline = clock.now_utc().plus_seconds(60).unwrap();

        // No meaningful chunk yet: the first-event bound fires.
        clock.advance_ms(1_100);
        assert_eq!(
            progress.evaluate(&profile, deadline),
            Some(TimeoutKind::FirstMeaningfulEventTimeout)
        );

        // An internal Started event is not progress.
        assert!(!progress.observe(&started()));
        clock.advance_ms(1_100);
        assert_eq!(
            progress.evaluate(&profile, deadline),
            Some(TimeoutKind::FirstMeaningfulEventTimeout)
        );

        // Reasoning progress keeps the stream alive past the first-event bound.
        assert!(progress.observe(&reasoning("think")));
        assert_eq!(progress.evaluate(&profile, deadline), None);

        // A 1.5s reasoning gap is under the idle bound; a further 2.1s is not.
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
            first_meaningful_event_timeout_ms: 5_000,
            stream_idle_timeout_ms: 5_000,
            ..TimeoutProfile::default()
        };
        let deadline = clock.now_utc().plus_seconds(3_600).unwrap();
        // Progress every second: neither first-event nor idle fires, but the
        // attempt ceiling eventually does.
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
    fn hierarchy_uses_the_earlier_task_deadline() {
        let logical = Timestamp::from_unix_seconds(1_800_000_100).unwrap();
        let task = Timestamp::from_unix_seconds(1_800_000_050).unwrap();
        let hierarchy = TimeoutHierarchy::resolve(&TimeoutProfile::default(), logical, Some(task));
        assert_eq!(hierarchy.logical_deadline_utc, task);
        assert_eq!(hierarchy.attempt_timeout, Duration::from_millis(360_000));

        let later_task = Timestamp::from_unix_seconds(1_800_000_200).unwrap();
        let hierarchy =
            TimeoutHierarchy::resolve(&TimeoutProfile::default(), logical, Some(later_task));
        assert_eq!(hierarchy.logical_deadline_utc, logical);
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
