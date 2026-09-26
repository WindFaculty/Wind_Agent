//! Runner support helpers (WP02): dispatch completion, timeout finalization,
//! pool feedback and typed error mapping for the logical-request runner.
//!
//! Split from `router.rs` to keep the router service file under the
//! architecture file-size ceiling. [`crate::router`] owns the loop; these are
//! the small helpers it calls.

use std::time::{Duration, Instant};

use wind_model::application::{AttemptRecord, GatewayError, GatewayOutcome};
use wind_model::domain::{CancelToken, ProviderError, ProviderErrorKind, Timestamp};

use crate::dispatch::{DispatchScheduler, TurnGuard};
use crate::persistence::StoreError;
use crate::pool::{CredentialLease, CredentialPool, PoolError, PoolWaitReason};
use crate::state::RequestRegistry;
use crate::timeout::{AttemptProgress, RouterClock, TimeoutDiagnostics, TimeoutKind};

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

/// Commit a first-event / idle / attempt timeout. Deadline-exhaustion kinds end
/// as durable `Expired`; stream/attempt bounds end as `Failed` (terminal, never
/// retried and never recorded against provider health).
#[allow(clippy::too_many_arguments)]
pub(crate) fn finalize_attempt_timeout(
    registry: &RequestRegistry,
    request_id: &str,
    generation: u64,
    progress: &AttemptProgress,
    kind: TimeoutKind,
    model_id: &str,
    attempts: Vec<AttemptRecord>,
) -> Result<(), StoreError> {
    registry.metrics().timeout(kind);
    let diagnostics = progress.diagnostics(kind);
    let error = diagnostics.to_error(format!("router {} for {model_id}", kind.as_str()));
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

pub(crate) fn budget_exhausted_error(
    last_error: Option<&ProviderError>,
    model_id: &str,
    reason: &str,
) -> ProviderError {
    match last_error {
        Some(error) => ProviderError::new(
            error.kind,
            format!(
                "{reason} for {model_id}; last failure: {}",
                error.message_safe
            ),
        ),
        None => ProviderError::new(
            ProviderErrorKind::ServiceUnavailable,
            format!("{reason} for {model_id}"),
        ),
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
