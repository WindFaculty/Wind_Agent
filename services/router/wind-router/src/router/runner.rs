//! The per-logical-request dispatch loop (Phase 4) and its stream consumer.
//!
//! One runner is spawned per admitted request by [`super::RouterService`].
//! The loop owns credential/key selection on top of the Phase 3 pool, opens
//! exactly one physical attempt per iteration (the only budget-consuming
//! step), classifies the failure and either commits, terminates or waits and
//! retries. The Phase 5 time-bound hierarchy bounds every wait and every
//! attempt.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use wind_model::application::{AttemptRecord, ConsumeOutcome, FailurePhase, GatewayConsumer};
use wind_model::domain::{
    CancelToken, CommitmentState, ModelStreamEvent, ProviderError, ProviderErrorKind, Timestamp,
};

use crate::budget::{reserve_budget, BudgetLedger, CostEstimator};
use crate::dispatch::{
    classify_failure, transient_delay_ms, DispatchPolicy, DispatchScheduler, FailureClass,
};
use crate::persistence::StoreError;
use crate::pool::{AcquireOutcome, CredentialLease, CredentialPool};
use crate::runner_support::{
    abandoned_attempt_record, acquire_turn_until, await_dispatch, budget_exhausted_error,
    feed_pool_outcome, finalize_attempt_timeout, is_terminal, pool_error, pool_unavailable_error,
    quota_wait_error, remember_cause, sleep_backoff, stop_boundary, timeout_error,
    wait_for_pool_change, DispatchCompletion, TurnWait,
};
use crate::state::{RequestRegistry, RunInput};
use crate::timeout::{
    viable_attempt_budget, AttemptMonitor, AttemptProgress, RouterClock, TimeoutKind,
    TimeoutProfile,
};

use super::RouterBackend;

/// Bridges the gateway consumer vocabulary into the registry event log and
/// observes cancellation so the backend aborts promptly.
struct RegistryConsumer {
    registry: Arc<RequestRegistry>,
    request_id: String,
    generation: u64,
    cancel: CancelToken,
    /// Phase 5 stream progress tracker for the attempt this consumer belongs to.
    progress: Option<Arc<AttemptProgress>>,
}

impl GatewayConsumer for RegistryConsumer {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        if let Some(progress) = &self.progress {
            progress.observe(event);
        }
        let sequence = self
            .registry
            .push_event(&self.request_id, self.generation, event.clone())
            .map_err(|error| {
                let mut provider_error = ProviderError::new(
                    ProviderErrorKind::ProviderInternal,
                    format!("router persistence failed: {error}"),
                );
                provider_error.retryable = false;
                provider_error
            })?;
        if sequence.is_none() {
            return Ok(ConsumeOutcome::Stop);
        }
        if self.cancel.is_cancelled() {
            Ok(ConsumeOutcome::Stop)
        } else {
            Ok(ConsumeOutcome::Continue)
        }
    }
}

/// One runner per logical request: the Phase 4 wait-based dispatch loop.
///
/// The loop owns credential/key selection on top of the Phase 3 pool:
///
/// ```text
/// acquire fair transport turn -> select credential (excluding spent keys)
///   -> open one physical attempt (the only budget-consuming step)
///   -> blocking dispatch
///   -> classify the failure and either commit, terminate or wait + retry
/// ```
///
/// Waiting (cooldown/backoff) releases both the transport turn and the
/// credential lease, so a sleeping request holds no provider slot (the "wait
/// slot vs transport slot" separation). Every wait is cancellable and bounded
/// by the logical request deadline (Phase 5), which is never reset on retry.
///
/// Phase 5 adds the six-level time-bound hierarchy on top of the Phase 4 loop:
/// the fair transport turn is bounded (queue timeout), a physical attempt is
/// only opened when a minimum viable budget remains, and the attempt itself is
/// watched by [`AttemptMonitor`] so first-event/idle/attempt timeouts stop a
/// stalled stream and explain themselves with [`TimeoutDiagnostics`].
#[allow(clippy::too_many_arguments)]
pub(super) async fn run_request(
    registry: Arc<RequestRegistry>,
    backend: Arc<dyn RouterBackend>,
    pool: Option<Arc<CredentialPool>>,
    scheduler: Arc<DispatchScheduler>,
    policy: DispatchPolicy,
    profile: TimeoutProfile,
    clock: Arc<dyn RouterClock>,
    budget: Option<Arc<BudgetLedger>>,
    estimator: Option<Arc<dyn CostEstimator>>,
    request_id: String,
) -> Result<(), StoreError> {
    let Some(scope) = registry.scope(&request_id)? else {
        return Ok(());
    };
    let deadline = scope.effective_deadline_utc();
    let cancel = registry.cancel_token(&request_id);
    let runner_started_monotonic = clock.monotonic_ms();
    let runner_started_at = clock.now_utc();
    let mut attempt_total: u32 = 0;
    let mut per_key: HashMap<String, u32> = HashMap::new();
    let mut all_attempts: Vec<AttemptRecord> = Vec::new();
    let mut last_error: Option<ProviderError> = None;
    let mut transport_recovery = super::recovery::TransportRecovery::default();

    // WP02: reserve before any dispatch. The hold lives for the whole logical
    // request so a bounded retry stays covered by the retry cushion. It settles
    // exactly once: with the observed usage on success, or with the reserved
    // upper bound (conservative) if the runner stops early for any reason.
    let mut budget_hold = match reserve_budget(&budget, &estimator, &scope, &request_id, policy) {
        Ok(hold) => hold,
        Err(error) => {
            registry.finish_failure(
                &request_id,
                registry.generation(),
                error,
                Vec::new(),
                false,
                None,
            )?;
            return Ok(());
        }
    };

    // Commit a request-level (queue/quota/logical) timeout: these are local
    // bounds, so they must never touch provider or credential health.
    loop {
        if is_terminal(&registry, &request_id)? {
            return Ok(());
        }
        if Timestamp::now_utc() >= deadline {
            stop_boundary(
                &registry,
                &request_id,
                clock.as_ref(),
                TimeoutKind::LogicalDeadlineExceeded,
                runner_started_at,
                runner_started_monotonic,
                &scope.model_id,
            )?;
            return Ok(());
        }

        // Session-fair transport turn. Held only across a real provider worker,
        // so a waiting request never occupies a slot. The wait itself is bounded
        // by the logical deadline (queue timeout).
        let turn = match acquire_turn_until(&scheduler, &scope.session_id, &cancel, deadline).await
        {
            TurnWait::Granted(turn) => turn,
            TurnWait::Cancelled => return Ok(()),
            TurnWait::Deadline => {
                stop_boundary(
                    &registry,
                    &request_id,
                    clock.as_ref(),
                    TimeoutKind::QueueTimeout,
                    runner_started_at,
                    runner_started_monotonic,
                    &scope.model_id,
                )?;
                return Ok(());
            }
        };

        // Credential selection (single shot; park on cooldown/concurrency).
        let mut lease: Option<CredentialLease> = None;
        let mut credential_ref: Option<String> = None;
        if let Some(pool) = &pool {
            let excluded: Vec<String> = per_key
                .iter()
                .filter(|(_, used)| **used >= policy.max_attempts_per_key)
                .map(|(id, _)| id.clone())
                .collect();
            match pool.acquire_excluding(
                &scope.model_id,
                scope.provider_id.as_deref(),
                &excluded,
                Timestamp::now_utc(),
            ) {
                AcquireOutcome::Acquired(held) => {
                    credential_ref = Some(held.credential_id().to_string());
                    lease = Some(held);
                }
                AcquireOutcome::Unavailable { error } => {
                    drop(turn);
                    let provider_error = if excluded.is_empty() {
                        pool_unavailable_error(
                            pool_error(&error, &scope.model_id),
                            last_error.as_ref(),
                        )
                    } else {
                        budget_exhausted_error(
                            last_error.as_ref(),
                            &scope.model_id,
                            "every credential spent its per-key attempt budget",
                        )
                    };
                    registry.finish_failure(
                        &request_id,
                        registry.generation(),
                        provider_error,
                        all_attempts,
                        false,
                        None,
                    )?;
                    return Ok(());
                }
                AcquireOutcome::Wait {
                    next_eligible_at_utc,
                    reason,
                } => {
                    drop(turn);
                    if next_eligible_at_utc >= deadline {
                        if attempt_total == 0 {
                            // Nothing dispatched yet and no budget to wait for
                            // the cooldown: report the concrete exhaustion
                            // (Phase 3 contract, preserved).
                            let error = CredentialPool::exhausted_error(
                                next_eligible_at_utc,
                                &scope.model_id,
                            );
                            registry.finish_failure(
                                &request_id,
                                registry.generation(),
                                error,
                                all_attempts,
                                false,
                                None,
                            )?;
                        } else {
                            // Already dispatched: the quota wait outlives the
                            // logical deadline. Typed `QuotaWaitTimeout`; no
                            // attempt is opened that cannot finish in time.
                            stop_boundary(
                                &registry,
                                &request_id,
                                clock.as_ref(),
                                TimeoutKind::QuotaWaitTimeout,
                                runner_started_at,
                                runner_started_monotonic,
                                &scope.model_id,
                            )?;
                        }
                        return Ok(());
                    }
                    let error = quota_wait_error(&next_eligible_at_utc, reason, &scope.model_id);
                    registry.wait_for_quota(
                        &request_id,
                        registry.generation(),
                        next_eligible_at_utc,
                        &error,
                    )?;
                    wait_for_pool_change(pool, next_eligible_at_utc, &cancel).await;
                    if is_terminal(&registry, &request_id)? {
                        return Ok(());
                    }
                    // Same as the backoff path below: a false here means "still
                    // parked" as often as it means "terminal", and abandoning a
                    // parked request loses it. Re-drive; the loop head re-checks.
                    let _ready = registry.activate_ready(&request_id)?;
                    continue;
                }
            }
        }

        // Pre-attempt feasibility (Phase 5 §4): never open a physical attempt
        // that cannot finish inside the logical deadline. This runs after a
        // queue/quota/backoff wait, so a request that just left a cooldown with
        // too little budget expires immediately instead of spending a provider
        // call (and tokens) for nothing.
        if !viable_attempt_budget(
            Timestamp::now_utc(),
            deadline,
            profile.min_viable_attempt_budget_ms,
        ) {
            drop(lease.take());
            drop(turn);
            stop_boundary(
                &registry,
                &request_id,
                clock.as_ref(),
                TimeoutKind::LogicalDeadlineExceeded,
                runner_started_at,
                runner_started_monotonic,
                &scope.model_id,
            )?;
            return Ok(());
        }

        // Dual attempt budget: total ceiling across every credential.
        if attempt_total >= policy.max_total_attempts {
            drop(lease.take());
            drop(turn);
            let error = budget_exhausted_error(
                last_error.as_ref(),
                &scope.model_id,
                "total attempt budget exhausted",
            );
            registry.finish_failure(
                &request_id,
                registry.generation(),
                error,
                all_attempts,
                false,
                None,
            )?;
            return Ok(());
        }

        // Open exactly one physical attempt; this is the only step that spends
        // the attempt budget.
        let Some(RunInput {
            mut model_request,
            generation,
            ..
        }) = registry.begin_run_scoped(&request_id, credential_ref.as_deref())?
        else {
            return Ok(());
        };
        attempt_total += 1;
        transport_recovery.prepare(&mut model_request);
        let attempted_request = model_request.clone();
        if let Some(id) = &credential_ref {
            *per_key.entry(id.clone()).or_insert(0) += 1;
        }

        // Phase 5: per-attempt progress tracker + timeout watchdog. The tracker
        // counts reasoning deltas as progress (which is what keeps the idle
        // bound satisfied) but only text/tool output as visible output (which
        // is what releases the first-token bound); the watchdog turns those and
        // the attempt ceiling into a typed stop.
        let progress = Arc::new(AttemptProgress::new(Arc::clone(&clock)));
        let monitor =
            AttemptMonitor::spawn(profile, Arc::clone(&progress), cancel.clone(), deadline);

        let dispatch_registry = Arc::clone(&registry);
        let dispatch_backend = Arc::clone(&backend);
        let dispatch_id = request_id.clone();
        let dispatch_cancel = cancel.clone();
        let dispatch_credential = credential_ref.clone();
        let dispatch_progress = Arc::clone(&progress);
        let handle = tokio::task::spawn_blocking(move || {
            let mut consumer = RegistryConsumer {
                registry: dispatch_registry,
                request_id: dispatch_id,
                generation,
                cancel: dispatch_cancel.clone(),
                progress: Some(dispatch_progress),
            };
            dispatch_backend.run_with_credential(
                dispatch_credential.as_deref(),
                &model_request,
                &mut consumer,
                &dispatch_cancel,
            )
        });

        let completion = await_dispatch(
            handle,
            &progress,
            &cancel,
            Duration::from_millis(profile.transport_cleanup_grace_ms),
        )
        .await;
        let timed_out = progress.timeout_kind();
        drop(monitor);

        // A worker that ignored cancellation past the cleanup grace is
        // abandoned: the request is finalized now, but the worker keeps its
        // transport turn and credential lease until it actually returns. This
        // is the hard bound that keeps physical provider concurrency at or
        // below the configured ceilings even when a provider hangs (a truly
        // stuck worker is only recovered by restarting the service).
        if let DispatchCompletion::Abandoned(handle) = completion {
            let abandoned_turn = turn;
            let abandoned_lease = lease.take();
            let metrics = Arc::clone(registry.metrics());
            metrics.abandoned_worker_started();
            tokio::spawn(async move {
                if let Err(error) = handle.await {
                    tracing::warn!(
                        component = "wind-router",
                        event = "router.abandoned_worker_failed",
                        error = %error,
                        "abandoned provider worker failed before retirement"
                    );
                }
                drop(abandoned_lease);
                drop(abandoned_turn);
                metrics.abandoned_worker_retired();
            });
            let kind = timed_out.unwrap_or(TimeoutKind::AttemptDurationTimeout);
            let (error, elapsed_ms) = timeout_error(&progress, kind, &scope.model_id);
            // The worker is still running, so nothing downstream will ever
            // record this attempt. Without it the request ends with an empty
            // attempt list and a provider that hangs leaves no trace of ever
            // having been contacted.
            all_attempts.push(abandoned_attempt_record(
                scope.provider_id.as_deref().unwrap_or("unknown"),
                &scope.model_id,
                attempt_total,
                error.clone(),
                elapsed_ms,
            ));
            finalize_attempt_timeout(
                &registry,
                &request_id,
                generation,
                kind,
                error,
                all_attempts,
            )?;
            return Ok(());
        }

        // Feed the pool so a rate limit or auth failure changes future selection
        // and a success banks its observed usage, then release the transport turn
        // (and lease) *before* any sleep: a waiting request must not hold a
        // provider slot.
        feed_pool_outcome(
            pool.as_deref(),
            lease.as_ref(),
            &completion,
            timed_out,
            &scope.model_id,
        );
        drop(lease.take());
        drop(turn);
        match completion {
            DispatchCompletion::Finished(Ok(outcome)) => {
                all_attempts.extend(outcome.attempts.iter().cloned());
                let commitment_reason = match &outcome.response.commitment {
                    CommitmentState::Committed { reason, .. } => Some(*reason),
                    CommitmentState::Uncommitted => None,
                };
                // Settle the budget with the provider-reported cost when present;
                // otherwise keep the reserved upper bound (never under-count a
                // successful, potentially billable call). An estimated cost is
                // best-effort reporting, never a settlement (Phase 5 §6.3).
                budget_hold.settle(&outcome.response.usage);
                registry.finish_success(
                    &request_id,
                    generation,
                    outcome.response,
                    all_attempts,
                    outcome.committed,
                    commitment_reason,
                    outcome.instance_id,
                )?;
                return Ok(());
            }
            DispatchCompletion::Finished(Err(mut error)) => {
                all_attempts.extend(error.attempts.iter().cloned());
                if let Some(kind) = timed_out {
                    let (error, _) = timeout_error(&progress, kind, &scope.model_id);
                    finalize_attempt_timeout(
                        &registry,
                        &request_id,
                        generation,
                        kind,
                        error,
                        all_attempts,
                    )?;
                    return Ok(());
                }
                let last_attempt = error.attempts.iter().rev().find(|attempt| !attempt.skipped);
                // "Ambiguous" is a statement about what the provider never told
                // us, not about how far the request travelled. A phase of
                // `request_sent` alone cannot distinguish a 503 — where the
                // provider answered and there is nothing to double-bill — from
                // a socket that died with the response lost. The HTTP status is
                // what separates them, so an answered request is never
                // ambiguous however far it got.
                let answered = error.error.http_status.is_some();
                let ambiguous = !answered
                    && last_attempt.is_some_and(|attempt| {
                        attempt.provider_id != "scripted"
                            && matches!(
                                attempt.phase,
                                Some(FailurePhase::RequestSent | FailurePhase::StreamStarted)
                            )
                    });
                let terminal_attempt = last_attempt
                    .and_then(|attempt| attempt.phase)
                    .is_some_and(FailurePhase::is_terminal);
                if terminal_attempt
                    || (ambiguous
                        && matches!(
                            error.error.kind,
                            ProviderErrorKind::Timeout
                                | ProviderErrorKind::Connection
                                | ProviderErrorKind::ProviderInternal
                                | ProviderErrorKind::ServiceUnavailable
                                | ProviderErrorKind::MalformedResponse
                                | ProviderErrorKind::StreamInterrupted
                                | ProviderErrorKind::Unknown
                        ))
                {
                    error.error.retryable = false;
                }
                remember_cause(&mut last_error, &error);
                let class = classify_failure(&error.error, error.committed);
                if policy.alternate_stream_on_transient
                    && class == FailureClass::Transient
                    && answered
                {
                    transport_recovery.advance(&attempted_request);
                    tracing::info!(component = "wind-router", event = "router.transport_recovery",
                        request_id = %request_id, attempt = attempt_total,
                        "alternating response transport after an answered transient failure");
                }
                if !class.retryable() {
                    // Committed, invalid payload, context overflow, cancelled or
                    // an unfixable request/model failure: terminal now.
                    registry.finish_failure(
                        &request_id,
                        generation,
                        error.error,
                        all_attempts,
                        error.committed,
                        error.commitment_reason,
                    )?;
                    return Ok(());
                }

                let delay_ms = if class == FailureClass::Transient {
                    transient_delay_ms(policy, attempt_total, error.error.retry_after_ms)
                } else {
                    // Rate limits and auth failures move to another key (or a
                    // pool cooldown wait) immediately; Retry-After is honoured
                    // by the pool's cooldown, never shortened here.
                    0
                };
                let next = Timestamp::now_utc()
                    .plus_millis(delay_ms.min(i64::MAX as u64) as i64)
                    .unwrap_or(deadline);
                registry.schedule_retry(&request_id, generation, next, &error.error)?;
                if is_terminal(&registry, &request_id)? {
                    return Ok(());
                }
                if next >= deadline {
                    stop_boundary(
                        &registry,
                        &request_id,
                        clock.as_ref(),
                        TimeoutKind::QuotaWaitTimeout,
                        runner_started_at,
                        runner_started_monotonic,
                        &scope.model_id,
                    )?;
                    return Ok(());
                }
                if delay_ms > 0 {
                    sleep_backoff(next, &cancel).await;
                }
                // `activate_ready` transitions the request when its retry is due,
                // so the call stays; only its `false` branch was the bug. It is
                // false both when the request is terminal and when it is merely
                // still parked (backoff not elapsed, quota wait not due), and
                // returning here stranded the second case: nothing in the service
                // re-drives a parked request except `recover()` on restart, so the
                // client waited for an event that never came. The loop head
                // re-checks terminality and the deadline, so re-driving is safe
                // and re-parks properly instead of spinning.
                let _ready = registry.activate_ready(&request_id)?;
                continue;
            }
            DispatchCompletion::WorkerFailed(message) => {
                registry.finish_failure(
                    &request_id,
                    generation,
                    ProviderError::new(
                        ProviderErrorKind::ProviderInternal,
                        format!("router worker failed: {message}"),
                    ),
                    all_attempts,
                    false,
                    None,
                )?;
                return Ok(());
            }
            DispatchCompletion::Abandoned(_) => {
                // Handled above: the abandoned branch finalizes the request and
                // returns before pool feedback, keeping the worker's slot.
                unreachable!("abandoned completions are finalized before pool feedback");
            }
        }
    }
}
