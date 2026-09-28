//! Runner support helpers (WP02): dispatch completion, timeout finalization,
//! pool feedback and typed error mapping for the logical-request runner.
//!
//! Split from `router.rs` to keep the router service file under the
//! architecture file-size ceiling. [`crate::router`] owns the loop; these are
//! the small helpers it calls.

use std::time::{Duration, Instant};

use wind_model::application::{AttemptRecord, FailurePhase, GatewayError, GatewayOutcome};
use wind_model::domain::{CancelToken, ProviderError, ProviderErrorKind, Timestamp};

use crate::dispatch::{DispatchScheduler, TurnGuard};
use crate::persistence::StoreError;
use crate::pool::{CredentialLease, CredentialPool, PoolError, PoolWaitReason};
use crate::state::RequestRegistry;
use crate::timeout::{AttemptProgress, RouterClock, TimeoutDiagnostics, TimeoutKind};

/// Stands in for the provider instance of an attempt the runner could not
/// observe to completion — see [`abandoned_attempt_record`].
const UNKNOWN_INSTANCE: &str = "unknown";

/// How one blocking dispatch finished (Phase 5).
#[allow(clippy::large_enum_variant)]
pub(crate) enum DispatchCompletion {
    /// The backend returned an outcome (success or canonical failure).
    Finished(Result<GatewayOutcome, GatewayError>),
    /// The blocking worker panicked or was aborted.
    WorkerFailed(String),
    /// The watchdog fired but the worker ignored cancellation past the cleanup
    /// grace. The handle is returned so the scheduler keeps the worker's
    /// transport turn (and the runner keeps its credential lease) until it
    /// actually returns — the request is finalized immediately, the slot is not.
    Abandoned(tokio::task::JoinHandle<Result<GatewayOutcome, GatewayError>>),
}

/// Await the blocking dispatch while watching the progress tracker. Once a
/// timeout fires the request token is cancelled and the worker is given the
/// bounded transport cleanup grace to stop before it is abandoned.
pub(crate) async fn await_dispatch(
    handle: tokio::task::JoinHandle<Result<GatewayOutcome, GatewayError>>,
    progress: &AttemptProgress,
    cancel: &CancelToken,
    grace: Duration,
) -> DispatchCompletion {
    let mut grace_started: Option<Instant> = None;
    loop {
        if handle.is_finished() {
            return match handle.await {
                Ok(result) => DispatchCompletion::Finished(result),
                Err(join) => DispatchCompletion::WorkerFailed(join.to_string()),
            };
        }
        if progress.timeout_kind().is_some() {
            cancel.cancel();
            let started = *grace_started.get_or_insert_with(Instant::now);
            if started.elapsed() >= grace {
                return DispatchCompletion::Abandoned(handle);
            }
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

pub(crate) fn stop_boundary(
    registry: &RequestRegistry,
    request_id: &str,
    clock: &dyn RouterClock,
    kind: TimeoutKind,
    started_at: Timestamp,
    started_monotonic: u64,
    model_id: &str,
) -> Result<(), StoreError> {
    registry.metrics().timeout(kind);
    let elapsed = clock.monotonic_ms().saturating_sub(started_monotonic);
    let diagnostics = TimeoutDiagnostics::boundary(kind, started_at, elapsed, clock.now_utc());
    let error = diagnostics.to_error(format!(
        "router {} for {model_id}: exceeded the logical request deadline",
        kind.as_str()
    ));
    registry.expire_with(request_id, registry.generation(), error)?;
    Ok(())
}

/// The typed error a timeout stop produces for `model_id`, paired with the
/// attempt time it reports.
///
/// Built once and used twice where that matters: as the request's terminal
/// error, and — for an attempt abandoned in flight — as the error recorded on
/// that attempt. Building it twice would let the two disagree about the instant
/// the bound fired, which is the first field an operator reads.
pub(crate) fn timeout_error(
    progress: &AttemptProgress,
    kind: TimeoutKind,
    model_id: &str,
) -> (ProviderError, u64) {
    let diagnostics = progress.diagnostics(kind);
    let elapsed_ms = diagnostics.elapsed_ms;
    (
        diagnostics.to_error(format!("router {} for {model_id}", kind.as_str())),
        elapsed_ms,
    )
}

/// The attempt record for an attempt abandoned while still in flight.
///
/// A worker that ignored cancellation past the cleanup grace never returns, so
/// the gateway produces no `AttemptRecord` for it and the request would end
/// `Failed` with an *empty* attempt list. The same provider hanging would then
/// leave no evidence it was ever contacted, while the same provider dropping
/// the connection is recorded normally — an operator chasing a hang would have
/// nothing to go on.
///
/// The instance id is reported as `"unknown"` on purpose: it is chosen inside
/// the gateway, and the runner never learns it, because the call that would
/// have returned it is the call that is stuck. Guessing the provider's primary
/// instance would put a plausible-looking id in a persisted audit record, which
/// is worse than an honest gap.
///
/// The record carries timeout diagnostics only: no provider internals, no
/// credential. It is deliberately still not counted against provider health,
/// because a client-side bound firing is not the provider misbehaving.
pub(crate) fn abandoned_attempt_record(
    provider_id: &str,
    model_id: &str,
    attempt: u32,
    error: ProviderError,
    elapsed_ms: u64,
) -> AttemptRecord {
    AttemptRecord {
        instance_id: UNKNOWN_INSTANCE.to_string(),
        model_id: model_id.to_string(),
        provider_id: provider_id.to_string(),
        attempt,
        committed: false,
        error: Some(error),
        elapsed_ms,
        fallback: false,
        skipped: false,
        phase: Some(FailurePhase::RequestSent),
        cost_class: None,
        access_skip_reason: None,
    }
}

/// Commit a first-event / idle / attempt timeout. Deadline-exhaustion kinds end
/// as durable `Expired`; stream/attempt bounds end as `Failed` (terminal, never
/// retried and never recorded against provider health).
pub(crate) fn finalize_attempt_timeout(
    registry: &RequestRegistry,
    request_id: &str,
    generation: u64,
    kind: TimeoutKind,
    error: ProviderError,
    attempts: Vec<AttemptRecord>,
) -> Result<(), StoreError> {
    registry.metrics().timeout(kind);
    if kind.is_deadline_exhaustion() {
        registry.expire_with(request_id, generation, error)?;
    } else {
        registry.finish_failure(request_id, generation, error, attempts, false, None)?;
    }
    Ok(())
}

/// Bounded, cancellable wait for a credential slot to free (wake-up) or a
/// cooldown to elapse. Always yields at least one slice so a concurrency wait
/// with `target <= now` cannot busy-spin, and a sleeping request holds no
/// transport turn.
pub(crate) async fn wait_for_pool_change(
    pool: &CredentialPool,
    target: Timestamp,
    cancel: &CancelToken,
) {
    loop {
        if cancel.is_cancelled() {
            return;
        }
        let notify = pool.notify_handle();
        tokio::select! {
            _ = notify.notified() => {}
            _ = tokio::time::sleep(Duration::from_millis(25)) => {}
        }
        if Timestamp::now_utc() >= target {
            return;
        }
    }
}

/// Cancellable exponential-backoff sleep for transient failures.
pub(crate) async fn sleep_backoff(target: Timestamp, cancel: &CancelToken) {
    loop {
        if cancel.is_cancelled() {
            return;
        }
        if Timestamp::now_utc() >= target {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

pub(crate) fn is_terminal(
    registry: &RequestRegistry,
    request_id: &str,
) -> Result<bool, StoreError> {
    Ok(registry
        .status(request_id)?
        .is_some_and(|status| status.state.is_terminal()))
}

/// The request-level error to report when the attempt budget is spent.
///
/// The cause's HTTP metadata is carried through for the same reason
/// [`pool_unavailable_error`] carries it: this path is reached *because* a real
/// provider answer consumed the budget, and dropping that answer's status left
/// the caller with "every credential spent its per-key attempt budget" and no
/// way to tell a 429 from a 503. Observed live against OpenRouter, where the
/// budget message arrived with `http_status: None` while the attempt record
/// correctly held the 429.
pub(crate) fn budget_exhausted_error(
    last_error: Option<&ProviderError>,
    model_id: &str,
    reason: &str,
) -> ProviderError {
    let Some(error) = last_error else {
        return ProviderError::new(
            ProviderErrorKind::ServiceUnavailable,
            format!("{reason} for {model_id}"),
        );
    };
    let mut exhausted = ProviderError::new(
        error.kind,
        format!(
            "{reason} for {model_id}; last failure: {}",
            error.message_safe
        ),
    );
    if let Some(status) = error.http_status {
        exhausted = exhausted.with_status(status);
    }
    if let Some(code) = error.provider_code.as_deref() {
        exhausted = exhausted.with_provider_code(code);
    }
    if let Some(retry_after) = error.retry_after_ms {
        exhausted = exhausted.with_retry_after_ms(retry_after);
    }
    exhausted
}

/// The request-level error to report when the pool cannot offer another
/// credential.
///
/// When nothing has been dispatched yet the pool's own error is the whole
/// story, and it is returned untouched. Once a physical attempt *has* run, the
/// pool being empty is a **consequence** of that attempt — a 401 quarantines
/// the key, a 429 cools it — so the pool's "no credential available" is a
/// symptom and reporting it as the failure replaces the diagnosis with a
/// misleading one.
///
/// Observed live against OpenRouter with a deliberately invalid key: the
/// attempt was classified correctly (`Authentication`, HTTP 401, "User not
/// found."), the key was quarantined, and the request then surfaced
/// `ModelAccessDenied: no credential available for model …` with no status at
/// all. An operator reading that goes looking for a model or pool
/// misconfiguration when the cause was a bad credential the whole time. The
/// real error survived only in the attempt records.
///
/// So the cause's kind, status, provider code and retry hint are carried
/// through, and the pool's reason is appended as context rather than replacing
/// it.
pub(crate) fn pool_unavailable_error(
    pool_error: ProviderError,
    last_error: Option<&ProviderError>,
) -> ProviderError {
    let Some(last) = last_error else {
        return pool_error;
    };
    let mut error = ProviderError::new(
        last.kind,
        format!(
            "{}; last failure: {}",
            pool_error.message_safe, last.message_safe
        ),
    );
    if let Some(status) = last.http_status {
        error = error.with_status(status);
    }
    if let Some(code) = last.provider_code.as_deref() {
        error = error.with_provider_code(code);
    }
    if let Some(retry_after) = last.retry_after_ms {
        error = error.with_retry_after_ms(retry_after);
    }
    error
}

/// Whether a dispatch result is worth remembering as *the* cause, or is only a
/// summary of what earlier failures already caused.
///
/// A gateway call whose every candidate was skipped because the provider scope
/// is cooling down learned nothing new: it never reached a provider. It reports
/// `exhausted` with `ServiceUnavailable: provider routes exhausted …` and no
/// HTTP status (`dispatch.rs:458-462`), because its `last_error` is local to one
/// call and the failure that opened the cooldown happened in the *previous*
/// call. Remembering that summary would erase the real answer.
///
/// Observed through the local fault server on a 402: the attempt record held
/// `Quota`/402 and the request ended `ServiceUnavailable` with no status, so
/// "out of credit" was reported as "routes exhausted" — the same substitution
/// [`pool_unavailable_error`] exists to prevent, one layer up.
///
/// The asymmetry is deliberate. An exhausted summary that still carries a
/// status got it from a provider in *this* call, so it is the newest cause. An
/// exhausted summary with no status never reached one, and a non-exhausted
/// error without a status (a socket that died before the response) is a real
/// answer of its own — newer, so it wins.
pub(crate) fn worth_remembering(error: &GatewayError) -> bool {
    !(error.exhausted
        && error.error.http_status.is_none()
        && error.error.provider_code.is_none())
}

/// Keep the cause the runner already holds, when the dispatch just reported a
/// summary rather than a new failure. See [`worth_remembering`].
pub(crate) fn remember_cause(
    last_error: &mut Option<ProviderError>,
    error: &GatewayError,
) {
    if worth_remembering(error) || last_error.is_none() {
        *last_error = Some(error.error.clone());
    }
}

pub(crate) fn record_pool_failure(
    pool: &CredentialPool,
    lease: &CredentialLease,
    error: &ProviderError,
) {
    let now = Timestamp::now_utc();
    match error.kind {
        ProviderErrorKind::RateLimit | ProviderErrorKind::Quota | ProviderErrorKind::Overloaded => {
            // Scoped to the model that was actually refused. A 429 on one model
            // says nothing about the key's other models, and cooling the whole
            // key is what made one bad model take a healthy one down with it. The
            // lease carries the model this dispatch used, so the scope is exact
            // rather than guessed.
            pool.record_rate_limit_for_model(
                lease.credential_id(),
                lease.model_id(),
                error.retry_after_ms,
                now,
            );
        }
        ProviderErrorKind::Authentication | ProviderErrorKind::Permission => {
            pool.record_auth_failure(lease.credential_id(), now);
        }
        _ => {}
    }
}

/// Feed the pool what one finished dispatch taught it, so a rate limit or an
/// auth failure changes future selection and a success banks the usage it
/// observed against its group's quota window.
///
/// A router-owned timeout is never recorded as a provider/credential failure
/// (Phase 5 circuit-breaker rule), which is what the `timed_out` guard is for.
pub(crate) fn feed_pool_outcome(
    pool: Option<&CredentialPool>,
    lease: Option<&CredentialLease>,
    completion: &DispatchCompletion,
    timed_out: Option<TimeoutKind>,
    model_id: &str,
) {
    let (Some(pool), Some(held)) = (pool, lease) else {
        return;
    };
    match completion {
        DispatchCompletion::Finished(Ok(outcome)) => {
            // Scoped to the model that succeeded: a success on model B must not
            // lift a cooldown that model A's 429 put on this key, and must never
            // touch the shared quota group.
            pool.record_success_for_model(held.credential_id(), model_id, Timestamp::now_utc());
            // Phase 5 §6.4: the only usage the router observes is on this path.
            // Provider-reported tokens/cost only — never the char/4 estimate,
            // because a window is a ceiling on what the provider will sell.
            pool.record_window_usage(held.quota_group(), &outcome.response.usage);
        }
        DispatchCompletion::Finished(Err(error)) if timed_out.is_none() => {
            record_pool_failure(pool, held, &error.error)
        }
        _ => {}
    }
}

pub(crate) fn pool_error(error: &PoolError, model_id: &str) -> ProviderError {
    match error {
        PoolError::RateLimitExhausted {
            next_eligible_at_utc,
        } => CredentialPool::exhausted_error(*next_eligible_at_utc, model_id),
        // A window is a prediction the pool had before it spent an attempt, so
        // the failure is `Quota` (the cap, not a refusal) and the message carries
        // the reset instant instead of a retry hint. `ProviderErrorKind::Quota`
        // is what a budget-cap refusal already uses, and a non-retryable kind
        // would make the runner re-dispatch against a ceiling it already knows
        // it cannot pass.
        PoolError::QuotaExhausted { resets_at } => ProviderError::new(
            ProviderErrorKind::Quota,
            format!(
                "QuotaExhausted: every quota window is spent for {model_id}; resets at {resets_at}"
            ),
        ),
        PoolError::NoEligibleCredential {
            model_id,
            provider_id,
        } => ProviderError::new(
            ProviderErrorKind::ModelAccessDenied,
            format!("no credential available for model {model_id} (provider {provider_id:?})"),
        ),
    }
}

pub(crate) fn quota_wait_error(
    next_eligible_at_utc: &Timestamp,
    reason: PoolWaitReason,
    model_id: &str,
) -> ProviderError {
    let reason = match reason {
        PoolWaitReason::Cooldown => "cooldown",
        PoolWaitReason::ProbeLease => "half-open probe lease held",
        PoolWaitReason::Concurrency => "concurrency limit reached",
    };
    ProviderError::new(
        ProviderErrorKind::RateLimit,
        format!(
            "waiting for a credential to serve {model_id}: {reason}; \
             next eligible at {next_eligible_at_utc}"
        ),
    )
}

pub(crate) enum TurnWait {
    Granted(TurnGuard),
    Cancelled,
    Deadline,
}

pub(crate) async fn acquire_turn_until(
    scheduler: &DispatchScheduler,
    session_id: &str,
    cancel: &CancelToken,
    deadline_utc: Timestamp,
) -> TurnWait {
    let acquire = scheduler.acquire_turn(session_id, cancel);
    tokio::select! {
        granted = acquire => match granted {
            Some(turn) => TurnWait::Granted(turn),
            None => TurnWait::Cancelled,
        },
        _ = sleep_until_deadline(deadline_utc, cancel) => {
            if Timestamp::now_utc() >= deadline_utc {
                TurnWait::Deadline
            } else {
                TurnWait::Cancelled
            }
        }
    }
}

async fn sleep_until_deadline(deadline_utc: Timestamp, cancel: &CancelToken) {
    loop {
        if cancel.is_cancelled() || Timestamp::now_utc() >= deadline_utc {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
