//! Wait-based dispatch policy and session-fair transport gate (ADR-017 Phase 4).
//!
//! Phase 4 replaces the "scan the pool once and then declare exhausted" runner
//! with a state-and-time aware loop. Two pieces live here:
//!
//! * [`DispatchPolicy`] — the dual attempt budget (total + per key), the
//!   bounded backoff used for transient provider failures and the bounded
//!   request queue ceiling.
//! * [`classify_failure`] — the canonical event/error-to-behaviour table from
//!   `docs/adr/ADR-016-model-cost-access-policy.md` §6. The runner never inspects provider payloads; it maps
//!   the frozen [`ProviderErrorKind`] taxonomy onto one of eight behaviours.
//! * [`DispatchScheduler`] — a bounded, round-robin **fair gate** that hands out
//!   transport turns per `session_id`, so one task/session cannot monopolize the
//!   credential pool while another waits. A turn is a *transport* slot: it is
//!   held only while a blocking provider worker is actually running and is
//!   released (and re-acquired) around every cooldown/backoff sleep, which keeps
//!   "waiting" strictly separate from "running".
//!
//! Waiting never consumes the physical-attempt budget (ROUTER-09): only a real
//! dispatch calls [`crate::RequestRegistry::begin_run_scoped`], which is the one
//! place the attempt counter advances.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::sync::Notify;

use wind_model::application::RetryPolicy;
use wind_model::domain::{CancelToken, ProviderError, ProviderErrorKind};

/// Dispatch knobs for one router service. All fields are cheap `Copy` values so
/// a runner can carry the policy across `.await` points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DispatchPolicy {
    /// Hard ceiling on physical provider attempts for one logical request,
    /// across every credential (retry-storm protection).
    pub max_total_attempts: u32,
    /// Hard ceiling on physical attempts spent on a single `credential_id`.
    /// Once reached the key is excluded from selection; if no key remains the
    /// request terminates instead of looping on one unstable provider.
    pub max_attempts_per_key: u32,
    /// Opt-in recovery for OpenRouter-compatible endpoints: alternate SSE and
    /// buffered JSON after an answered, uncommitted transient failure.
    pub alternate_stream_on_transient: bool,
    /// Exponential backoff + jitter bounds for transient (`5xx`/network)
    /// failures. `retry_delay_ms` honours a provider `Retry-After` inside these
    /// bounds (never shortened).
    pub retry: RetryPolicy,
    /// Maximum number of provider workers that may run concurrently through the
    /// fair gate. This is the *transport* slot count; credential concurrency is
    /// a second, independent limit enforced by the pool.
    pub max_transport_slots: usize,
    /// Bounded wait queue: maximum number of non-terminal logical requests the
    /// service will accept. Submissions over this ceiling are rejected with a
    /// retryable overload outcome instead of growing memory without bound.
    pub max_pending_requests: usize,
}

impl Default for DispatchPolicy {
    fn default() -> Self {
        Self {
            max_total_attempts: 5,
            max_attempts_per_key: 3,
            alternate_stream_on_transient: false,
            retry: RetryPolicy {
                max_attempts: 3,
                base_backoff_ms: 200,
                max_backoff_ms: 5_000,
            },
            max_transport_slots: 8,
            max_pending_requests: 256,
        }
    }
}

/// How the runner must react to one failed physical attempt.
///
/// Derived once from the canonical [`ProviderError`] plus the gateway's
/// commitment flag; provider payloads are never parsed here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureClass {
    /// 429/quota/overload: record a cooldown for the key *and* its quota group,
    /// then try an independent key; wait out the earliest cooldown otherwise.
    RateLimit,
    /// Network / `5xx` / timeout: retry with exponential backoff + jitter
    /// inside the attempt/time budget.
    Transient,
    /// `401`/`403`: quarantine the key and move to a valid key; the failed key
    /// is never retried.
    Authentication,
    /// `400`: the payload is wrong; fail now, never cycle other keys.
    InvalidRequest,
    /// Context length exceeded: fail now so Wind can compact/trim context.
    ContextOverflow,
    /// The client cancelled the request.
    Cancelled,
    /// A pre-commitment failure of request/model scope that another credential
    /// cannot fix (capability, model access, protocol violation, unknown).
    Fatal,
    /// The stream was already committed: terminal, never retried or stitched.
    Committed,
}

impl FailureClass {
    /// Whether another physical attempt is worth scheduling.
    pub const fn retryable(self) -> bool {
        matches!(
            self,
            FailureClass::RateLimit | FailureClass::Transient | FailureClass::Authentication
        )
    }
}

/// The Phase 4 dispatch behaviour table. Order matters: a committed attempt is
/// terminal regardless of the underlying error kind (ROUTER-06).
///
/// Rate limits, auth and payload/context failures follow the kind directly. The
/// transient arm additionally honours the canonical `retryable` flag: a `5xx`
/// that the provider/gateway marked non-retryable is a `Fatal` terminal outcome
/// rather than a retry storm.
pub fn classify_failure(error: &ProviderError, committed: bool) -> FailureClass {
    use ProviderErrorKind as K;
    if committed {
        return FailureClass::Committed;
    }
    match error.kind {
        K::RateLimit | K::Quota | K::Overloaded => FailureClass::RateLimit,
        K::Authentication | K::Permission => FailureClass::Authentication,
        K::InvalidRequest | K::ContentFiltered => FailureClass::InvalidRequest,
        K::ContextOverflow => FailureClass::ContextOverflow,
        K::Cancelled => FailureClass::Cancelled,
        K::Timeout
        | K::Connection
        | K::ProviderInternal
        | K::ServiceUnavailable
        | K::MalformedResponse
        | K::StreamInterrupted
        | K::Unknown => {
            if error.retryable {
                FailureClass::Transient
            } else {
                FailureClass::Fatal
            }
        }
        K::CapabilityUnsupported
        | K::ModelUnavailable
        | K::ModelNotFound
        | K::ModelAccessDenied
        | K::ProtocolViolation => FailureClass::Fatal,
    }
}

/// Delay before the next physical attempt for a transient failure.
///
/// The exponential backoff (with jitter) from the shared `wind-model` policy is
/// the baseline. A provider `Retry-After` hint acts as a **floor**, never a
/// ceiling: a valid hint is never shortened to retry early. The request
/// deadline still bounds the wait, so an absurd hint becomes an `Expired`
/// outcome instead of an unbounded sleep.
pub fn transient_delay_ms(
    policy: DispatchPolicy,
    attempt: u32,
    retry_after_ms: Option<u64>,
) -> u64 {
    let backoff = wind_model::routing::backoff::retry_delay_ms(policy.retry, attempt, None);
    match retry_after_ms {
        Some(hint) => backoff.max(hint),
        None => backoff,
    }
}

/// Round-robin fair gate over `session_id`.
///
/// A ticket is granted only when the request's session is at the head of a
/// least-recently-served rotation and a transport slot is free. Serving a
/// session moves it to the back, so a burst from one session cannot starve
/// another that arrives later. The gate is `Arc`-shared and cancellation-safe:
/// abandoning [`DispatchScheduler::acquire_turn`] removes the ticket.
#[derive(Debug)]
pub struct DispatchScheduler {
    inner: Arc<SchedulerInner>,
}

#[derive(Debug)]
struct SchedulerInner {
    capacity: usize,
    state: Mutex<GateState>,
    notify: Notify,
}

#[derive(Debug, Default)]
struct GateState {
    in_flight: usize,
    /// Sessions with waiting tickets, ordered least-recently-served first.
    rotation: VecDeque<String>,
    /// Per-session FIFO of ticket ids.
    waiters: HashMap<String, VecDeque<u64>>,
    next_ticket: u64,
    waiting_total: usize,
}

impl DispatchScheduler {
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: Arc::new(SchedulerInner {
                capacity: capacity.max(1),
                state: Mutex::new(GateState::default()),
                notify: Notify::new(),
            }),
        }
    }

    pub fn capacity(&self) -> usize {
        self.inner.capacity
    }

    /// Transport slots currently held by running (or cleaning-up) workers.
    pub fn in_flight(&self) -> usize {
        self.inner.lock().in_flight
    }

    /// Logical requests currently queued for a transport turn.
    pub fn waiting(&self) -> usize {
        self.inner.lock().waiting_total
    }

    fn enqueue_waiter(&self, session_id: &str) -> GateWaiter {
        let ticket = {
            let mut state = self.inner.lock();
            let ticket = state.next_ticket;
            state.next_ticket = state.next_ticket.wrapping_add(1);
            state.waiting_total += 1;
            let queue = state.waiters.entry(session_id.to_string()).or_default();
            let first = queue.is_empty();
            queue.push_back(ticket);
            if first {
                state.rotation.push_front(session_id.to_string());
            }
            ticket
        };
        self.inner.notify.notify_waiters();
        GateWaiter {
            inner: Arc::clone(&self.inner),
            session_id: session_id.to_string(),
            ticket,
            active: true,
        }
    }

    /// Acquire a transport turn for `session_id`, observing cancellation while
    /// queued. Returns `None` when cancelled before the turn was granted.
    pub async fn acquire_turn(&self, session_id: &str, cancel: &CancelToken) -> Option<TurnGuard> {
        let mut waiter = self.enqueue_waiter(session_id);
        loop {
            if cancel.is_cancelled() {
                return None;
            }
            // Register interest before re-checking so a concurrent release is
            // not lost between the check and the await.
            let notified = self.inner.notify.notified();
            if self.inner.try_grant(&waiter.session_id, waiter.ticket) {
                waiter.active = false;
                return Some(TurnGuard {
                    inner: Arc::clone(&self.inner),
                });
            }
            tokio::select! {
                _ = notified => {}
                _ = tokio::time::sleep(Duration::from_millis(10)) => {}
            }
        }
    }
}

impl SchedulerInner {
    fn lock(&self) -> MutexGuard<'_, GateState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn try_grant(&self, session_id: &str, ticket: u64) -> bool {
        let mut state = self.lock();
        if state.in_flight >= self.capacity {
            return false;
        }
        let Some(front) = state.rotation.front().cloned() else {
            return false;
        };
        if front != session_id {
            return false;
        }
        let emptied = {
            let Some(queue) = state.waiters.get_mut(session_id) else {
                return false;
            };
            if queue.front() != Some(&ticket) {
                return false;
            }
            queue.pop_front();
            queue.is_empty()
        };
        state.waiting_total = state.waiting_total.saturating_sub(1);
        state
            .rotation
            .retain(|session| session.as_str() != session_id);
        if emptied {
            state.waiters.remove(session_id);
        } else {
            // Least-recently-served again: the session goes to the back.
            state.rotation.push_back(session_id.to_string());
        }
        state.in_flight += 1;
        true
    }

    fn cancel_waiter(&self, session_id: &str, ticket: u64) {
        {
            let mut state = self.lock();
            let (removed, emptied) = match state.waiters.get_mut(session_id) {
                Some(queue) => {
                    let removed = queue
                        .iter()
                        .position(|candidate| *candidate == ticket)
                        .map(|index| queue.remove(index))
                        .is_some();
                    (removed, queue.is_empty())
                }
                None => (false, false),
            };
            if removed {
                state.waiting_total = state.waiting_total.saturating_sub(1);
            }
            if emptied {
                state.waiters.remove(session_id);
                state
                    .rotation
                    .retain(|session| session.as_str() != session_id);
            }
        }
        self.notify.notify_waiters();
    }

    fn release(&self) {
        {
            let mut state = self.lock();
            state.in_flight = state.in_flight.saturating_sub(1);
        }
        self.notify.notify_waiters();
    }
}

/// A queued ticket; removing itself on drop keeps the rotation consistent when
/// a runner is cancelled or aborted before it is granted.
struct GateWaiter {
    inner: Arc<SchedulerInner>,
    session_id: String,
    ticket: u64,
    active: bool,
}

impl Drop for GateWaiter {
    fn drop(&mut self) {
        if self.active {
            self.inner.cancel_waiter(&self.session_id, self.ticket);
        }
    }
}

/// A held transport slot. Dropping it (after the blocking worker has returned)
/// frees the slot for the next fair waiter.
pub struct TurnGuard {
    inner: Arc<SchedulerInner>,
}

impl Drop for TurnGuard {
    fn drop(&mut self) {
        self.inner.release();
    }
}

impl std::fmt::Debug for TurnGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TurnGuard").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider_error(kind: ProviderErrorKind) -> ProviderError {
        ProviderError::new(kind, "test")
    }

    #[test]
    fn behaviour_table_matches_the_phase4_matrix() {
        use ProviderErrorKind as K;
        let cases = [
            (K::RateLimit, FailureClass::RateLimit),
            (K::Quota, FailureClass::RateLimit),
            (K::Overloaded, FailureClass::RateLimit),
            (K::Timeout, FailureClass::Transient),
            (K::Connection, FailureClass::Transient),
            (K::ProviderInternal, FailureClass::Transient),
            (K::ServiceUnavailable, FailureClass::Transient),
            (K::Authentication, FailureClass::Authentication),
            (K::Permission, FailureClass::Authentication),
            (K::InvalidRequest, FailureClass::InvalidRequest),
            (K::ContextOverflow, FailureClass::ContextOverflow),
            (K::Cancelled, FailureClass::Cancelled),
            (K::ProtocolViolation, FailureClass::Fatal),
            (K::ModelNotFound, FailureClass::Fatal),
        ];
        for (kind, expected) in cases {
            assert_eq!(
                classify_failure(&provider_error(kind), false),
                expected,
                "{kind:?}"
            );
        }
        // Commitment is terminal regardless of kind.
        assert_eq!(
            classify_failure(&provider_error(K::RateLimit), true),
            FailureClass::Committed
        );
        // A 5xx explicitly marked non-retryable is terminal, not a retry storm.
        let mut non_retryable = provider_error(K::Timeout);
        non_retryable.retryable = false;
        assert_eq!(classify_failure(&non_retryable, false), FailureClass::Fatal);
    }

    #[test]
    fn retry_after_hint_is_a_floor_not_a_ceiling() {
        let policy = DispatchPolicy {
            retry: RetryPolicy {
                max_attempts: 3,
                base_backoff_ms: 50,
                max_backoff_ms: 100,
            },
            ..DispatchPolicy::default()
        };
        let without_hint = transient_delay_ms(policy, 1, None);
        assert!((50..=61).contains(&without_hint), "{without_hint}");
        assert_eq!(
            transient_delay_ms(policy, 1, Some(9_000)),
            9_000,
            "a large Retry-After is never shortened"
        );
        let small_hint = transient_delay_ms(policy, 1, Some(10));
        assert!(
            (50..=61).contains(&small_hint),
            "a hint below the jittered backoff cannot retry early: {small_hint}"
        );
    }

    async fn wait_until_waiting(scheduler: &DispatchScheduler, expected: usize) {
        for _ in 0..200 {
            if scheduler.waiting() >= expected {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("scheduler never reached {expected} waiters");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn fairness_rotates_between_sessions() {
        let scheduler = Arc::new(DispatchScheduler::new(1));
        let cancel = CancelToken::new();
        let order = Arc::new(Mutex::new(Vec::<String>::new()));

        let held = scheduler
            .acquire_turn("session_a", &cancel)
            .await
            .expect("slot free");
        assert_eq!(scheduler.in_flight(), 1);

        let mut handles = Vec::new();
        for _ in 0..4 {
            let scheduler = Arc::clone(&scheduler);
            let cancel = cancel.clone();
            let order = Arc::clone(&order);
            handles.push(tokio::spawn(async move {
                let _turn = scheduler.acquire_turn("session_a", &cancel).await;
                order.lock().unwrap().push("session_a".to_string());
            }));
        }
        wait_until_waiting(&scheduler, 4).await;

        let scheduler_b = Arc::clone(&scheduler);
        let cancel_b = cancel.clone();
        let order_b = Arc::clone(&order);
        handles.push(tokio::spawn(async move {
            let _turn = scheduler_b.acquire_turn("session_b", &cancel_b).await;
            order_b.lock().unwrap().push("session_b".to_string());
        }));
        wait_until_waiting(&scheduler, 5).await;

        drop(held);
        for handle in handles {
            handle.await.unwrap();
        }
        let order = order.lock().unwrap().clone();
        assert_eq!(
            order.first().map(String::as_str),
            Some("session_b"),
            "the late session is served before session_a's backlog"
        );
        assert_eq!(
            order.iter().filter(|entry| *entry == "session_a").count(),
            4
        );
    }
}
