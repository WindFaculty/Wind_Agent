//! Failure-aware dispatch loop: route selection, same-route retry, provider
//! health gating, circuit breaking and deterministic exhaustion.
//!
//! The loop reads only canonical failure semantics ([`RetryDirective`],
//! [`crate::domain::FailureScope`]); provider payload parsing never happens
//! here. Retry and fallback are refused after commitment or tool-call emission
//! (spec §24/§25).
//!
//! P36: the loop also enforces the cost/access verdict computed by the
//! candidate builder against the request's policy snapshot. A denied candidate
//! is recorded as a skip before adapter lookup, health, credential resolution
//! or the attempt ledger: zero network dispatch and zero physical-attempt
//! budget consumption. No reliability path (retry, fallback, cooldown probe,
//! circuit recovery) can bypass it.

use super::error::{AttemptRecord, FailurePhase, GatewayError};
use super::profile_instrumentation::{partial_usage, tool_emission};
use super::worker_support::PermitReaper;
use super::{GatewayConsumer, GatewayOutcome, ModelGatewayService};
use crate::domain::{
    CallerProvenance, CancelToken, ModelAccessSkipReason, ModelCostClass, ModelRequest,
    ModelStreamEvent, ProviderError, ProviderErrorKind, RetryDirective,
};
use crate::routing::access::PolicySnapshot;
use crate::routing::backoff::{backoff_sleep_for, retry_delay_ms};
use crate::routing::budget::{AttemptLedger, BudgetRejection};
use crate::routing::candidate::{CandidateAccess, RouteCandidate};
use crate::routing::health::{self, HealthEvent, RouteAvailability};
use crate::routing::model_profile::{ModelOutcome, ToolEmission};
use std::sync::Arc;
use std::time::Instant;

impl ModelGatewayService {
    /// Dispatch through the candidate list until a route succeeds or every
    /// compatible route is exhausted. `provenance` (P3.4) is the caller-declared
    /// identity: it reaches the telemetry call and nothing else, because every
    /// decision below reads the model, instance and canonical failure kind.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn dispatch_candidates(
        &self,
        request: &ModelRequest,
        candidates: &[RouteCandidate],
        access: &PolicySnapshot,
        provenance: Option<&CallerProvenance>,
        deadline: Instant,
        cancel: &CancelToken,
        consumer: &mut dyn GatewayConsumer,
        reaper: &mut PermitReaper,
    ) -> Result<GatewayOutcome, GatewayError> {
        let mut attempts: Vec<AttemptRecord> = Vec::new();
        let mut last_error: Option<ProviderError> = None;
        let mut budget_rejection: Option<BudgetRejection> = None;
        let mut last_directive: Option<RetryDirective> = None;
        let mut last_failed_provider: Option<String> = None;
        let mut last_failed_model: Option<String> = None;
        let mut ledger = AttemptLedger::new(self.reliability.budget, deadline);
        // P36 diagnostics: whether any real physical attempt happened.
        let mut dispatched_any = false;
        // P3.2: how many physical attempts this logical request has spent,
        // across every candidate and every retry. The profile records per
        // attempt; this is what tells a reader that attempt 2 of a request is
        // a retry rather than a second, unrelated request.
        let mut request_attempt: u32 = 0;

        for (candidate_index, candidate) in candidates.iter().enumerate() {
            let instance = &candidate.instance;
            let instance_id = candidate.instance_id();
            let provider_id = candidate.provider_id();
            let route = candidate.key();
            // P37: provider health is shared by provider+account identity, not
            // by process-local instance id, so cooldowns observed by any worker
            // (or any process sharing the store) gate this candidate.
            let health_key = health::provider_health_key(instance);

            // Pre-dispatch rejection (for example provider-option protocol
            // mismatch on a fallback): recorded, never dispatched.
            if let Some(error) = &candidate.preflight_error {
                attempts.push(skipped_record(candidate, Some(error.clone())));
                last_error = Some(error.clone());
                continue;
            }

            if cancel.is_cancelled() {
                // No attempt is in flight here, so no attempt observed the
                // token and nothing has been surfaced yet: the loop owes the
                // consumer the single terminal event a cancelled request must
                // produce.
                surface_cancelled(consumer, request);
                return Err(cancelled_error(attempts));
            }

            // P36 cost/access gate. The verdict was computed once per logical
            // request from the policy snapshot; nothing below this point runs
            // for a denied candidate.
            if let CandidateAccess::Denied(reason) = candidate.access {
                tracing::info!(
                    component = "wind-model",
                    event = "router.route.skipped",
                    reason = reason.as_str(),
                    instance_id,
                    provider_id,
                    model_id = candidate.model_id(),
                    cost_class = candidate.cost_class.as_str(),
                    routing_mode = access.mode().as_str(),
                    policy_revision = access.revision(),
                    "route skipped by the model cost/access policy"
                );
                attempts.push(access_skip_record(candidate, reason));
                continue;
            }

            // Failure-aware eligibility (spec §27): only a route the previous
            // failure's directive permits may be tried.
            if let Some(directive) = last_directive {
                let same_provider = last_failed_provider.as_deref() == Some(provider_id);
                let same_model =
                    same_provider && last_failed_model.as_deref() == Some(candidate.model_id());
                let allowed = if same_provider && same_model {
                    directive.same_route
                } else if same_provider {
                    directive.same_provider_other_model
                } else {
                    directive.other_provider
                };
                if !allowed {
                    tracing::info!(
                        component = "wind-model",
                        event = "router.route.skipped",
                        reason = "failure_directive",
                        instance_id,
                        provider_id,
                        model_id = candidate.model_id(),
                        "route skipped: the previous failure does not permit it"
                    );
                    attempts.push(skipped_record(candidate, None));
                    continue;
                }
            }

            let Some(adapter) = self
                .provider_adapters
                .get(&(
                    instance.protocol.as_str().to_string(),
                    instance.provider_id.clone(),
                ))
                .or_else(|| self.adapters.get(instance.protocol.as_str()))
                .cloned()
            else {
                last_error = Some(ProviderError::new(
                    ProviderErrorKind::ProviderInternal,
                    format!(
                        "no adapter registered for protocol {}",
                        instance.protocol.as_str()
                    ),
                ));
                continue;
            };

            let effective_timeouts = crate::routing::effective_timeouts(request, instance);
            // Health gate (P37: shared store + wall-clock): a rate limit observed
            // by any worker/process steers the others away. It sits at the top of
            // the attempt loop, not before it, so a same-route retry
            // re-evaluates it — another worker may have started a cooldown while
            // this attempt was in flight — and so this is the single place where
            // every `Probe` handed out by `acquire` is paired with a `record_*`
            // or an explicit release.
            loop {
                let availability = self.health.acquire(&health_key, health::now_ms());
                if !availability.is_allowed() {
                    self.metrics.cooldown_skip();
                    tracing::info!(
                        component = "wind-model",
                        event = "router.route.skipped",
                        reason = availability_reason(availability),
                        instance_id,
                        provider_id,
                        model_id = candidate.model_id(),
                        health_key,
                        "route skipped: provider scope is cooling down"
                    );
                    attempts.push(skipped_record(candidate, None));
                    break;
                }
                if availability == RouteAvailability::Probe {
                    health::trace_probe(&health_key, provider_id);
                }

                let credential = match self.resolve_credential(instance) {
                    Ok(credential) => credential,
                    Err(error) => {
                        // A credential failure is terminal: retrying the same
                        // credential is useless and policy forbids falling back on
                        // auth errors (spec §27/§29). The instance is marked
                        // AuthFailed so later requests skip it until its cooldown.
                        // `record_failure` also returns the probe slot taken above.
                        let event = self.health.record_failure(
                            &health_key,
                            error.kind,
                            None,
                            health::now_ms(),
                        );
                        health::trace_health_event(&health_key, provider_id, event);
                        attempts.push(skipped_record(candidate, Some(error.clone())));
                        surface_terminal(consumer, cancel, &error);
                        return Err(GatewayError {
                            error,
                            committed: false,
                            commitment_reason: None,
                            attempts,
                            exhausted: false,
                        });
                    }
                };

                // The ledger alone accounts attempts: the health gate above
                // consumes no budget, and this is the only thing that decides
                // whether an attempt is charged.
                let now = Instant::now();
                if let Err(rejection) = ledger.authorize(&route, now) {
                    // No attempt will be recorded for the probe slot taken
                    // above, so return it instead of leaking it.
                    if availability == RouteAvailability::Probe {
                        self.health.release_probe(&health_key);
                    }
                    tracing::warn!(
                        component = "wind-model",
                        event = "router.budget_exhausted",
                        reason = rejection.reason(),
                        instance_id,
                        provider_id,
                        "routing budget rejected another attempt"
                    );
                    budget_rejection.get_or_insert(rejection);
                    break;
                }
                let route_attempt = ledger.attempts_for_route(&route);
                if candidate_index > 0 || route_attempt > 1 {
                    self.metrics.fallback();
                }
                tracing::info!(
                    component = "wind-model",
                    event = "router.route.selected",
                    instance_id,
                    provider_id,
                    model_id = candidate.model_id(),
                    attempt = route_attempt,
                    fallback = candidate.is_fallback,
                    cost_class = candidate.cost_class.as_str(),
                    "route selected"
                );

                dispatched_any = true;
                // P37 invariant counters: an Unknown-cost or Paid route must
                // never reach this point under FREE_ONLY / unauthorized modes.
                match candidate.cost_class {
                    ModelCostClass::Paid => self.metrics.paid_dispatch(),
                    ModelCostClass::Unknown => self.metrics.unknown_dispatch(),
                    ModelCostClass::Free => {}
                }
                let attempt_started = Instant::now();
                request_attempt = request_attempt.saturating_add(1);
                let attempt = self.run_attempt(
                    request,
                    &candidate.resolved,
                    instance,
                    Arc::clone(&adapter),
                    credential.clone(),
                    route_attempt,
                    deadline,
                    effective_timeouts,
                    consumer,
                    cancel,
                    reaper,
                );
                match attempt {
                    Ok(response) => {
                        if self.health.record_success(&health_key, health::now_ms()) {
                            health::trace_closed(&health_key, provider_id);
                        }
                        // P3.2: the success arm. Latency is measured here
                        // rather than read off the response so that success and
                        // failure feed one clock into the same EMA — a success
                        // that skipped the stopwatch would drag the average
                        // toward zero and look like a fast model.
                        //
                        // Emission is read off the delivered response here,
                        // which is the only place the answer exists: a
                        // text-only response must not enter the tool-argument
                        // denominator.
                        let (emission, emission_invalid) = tool_emission(&response);
                        self.profiles.record_attempt_with_provenance(
                            &request.request_id,
                            request_attempt,
                            route_attempt,
                            candidate.model_id(),
                            provider_id,
                            instance_id,
                            ModelOutcome::Success {
                                tool_args_invalid: emission_invalid,
                            },
                            emission,
                            attempt_started.elapsed().as_millis() as u64,
                            candidate.is_fallback,
                            response.commitment.is_committed(),
                            None,
                            None,
                            Some(response.usage.clone()),
                            provenance,
                            health::now_ms(),
                        );
                        return Ok(GatewayOutcome {
                            committed: response.commitment.is_committed(),
                            response,
                            instance_id: instance.instance_id.to_string(),
                            attempts,
                        });
                    }
                    Err(failure) => {
                        if failure.error.kind == ProviderErrorKind::RateLimit {
                            self.metrics.rate_limit_event();
                        }
                        // P3.2: the failure arm. `ModelOutcome::Failure` never
                        // contributes a tool-argument sample, so a policy
                        // denial or a sandbox failure cannot be mistaken for a
                        // model that writes bad tool arguments. A failure that
                        // was never dispatched (`NotDispatched`, e.g. the
                        // worker could not be spawned) still counts: the request
                        // really did fail, and refusing to record it would let
                        // an unreachable model read as an unmeasured one.
                        self.profiles.record_attempt_with_provenance(
                            &request.request_id,
                            request_attempt,
                            route_attempt,
                            candidate.model_id(),
                            provider_id,
                            instance_id,
                            ModelOutcome::Failure,
                            // Fail-closed: a dying stream's tool-call
                            // fragments were never judged, so they stay out
                            // of the tool-argument denominator entirely.
                            ToolEmission::NoToolCall,
                            attempt_started.elapsed().as_millis() as u64,
                            candidate.is_fallback,
                            failure.committed,
                            Some(failure.error.kind.as_str().to_string()),
                            Some(failure.phase.as_str().to_string()),
                            partial_usage(failure.error.details_safe.as_ref()),
                            provenance,
                            health::now_ms(),
                        );
                        let event = self.health.record_failure(
                            &health_key,
                            failure.error.kind,
                            failure.error.retry_after_ms,
                            health::now_ms(),
                        );
                        health::trace_health_event(&health_key, provider_id, event);
                        tracing::warn!(
                            component = "wind-model",
                            event = "provider.request.failed",
                            instance_id,
                            provider_id,
                            model_id = candidate.model_id(),
                            attempt = route_attempt,
                            kind = failure.error.kind.as_str(),
                            phase = failure.phase.as_str(),
                            http_status = failure.error.http_status.unwrap_or(0),
                            elapsed_ms = failure.elapsed_ms,
                            committed = failure.committed,
                            "provider attempt failed"
                        );
                        attempts.push(AttemptRecord {
                            instance_id: instance_id.to_string(),
                            model_id: instance.model_id.clone(),
                            provider_id: provider_id.to_string(),
                            attempt: route_attempt,
                            committed: failure.committed,
                            error: Some(failure.error.clone()),
                            elapsed_ms: failure.elapsed_ms,
                            fallback: candidate.is_fallback,
                            skipped: false,
                            phase: Some(failure.phase),
                            cost_class: Some(candidate.cost_class),
                            access_skip_reason: None,
                        });

                        if failure.committed || failure.phase.is_terminal() {
                            // Stream safety: after visible output or tool-call
                            // emission the attempt is never retried or stitched.
                            // A committed failure already surfaced its single
                            // Error event in `run_attempt`; an action-bearing
                            // uncommitted failure is surfaced here.
                            if !failure.committed {
                                surface_terminal(consumer, cancel, &failure.error);
                            }
                            return Err(GatewayError {
                                error: failure.error,
                                committed: failure.committed,
                                commitment_reason: failure.commitment_reason,
                                attempts,
                                exhausted: false,
                            });
                        }
                        if cancel.is_cancelled()
                            || failure.error.kind == ProviderErrorKind::Cancelled
                        {
                            if failure.error.kind != ProviderErrorKind::Cancelled {
                                // The attempt failed for another reason, so it
                                // surfaced nothing (it only emits on its own
                                // cancellation or after commitment) and the loop
                                // owes the consumer its single `Cancelled`. A
                                // `Cancelled` failure kind means `run_attempt`
                                // already surfaced it — or a `Completed` was
                                // already delivered, which is that terminal
                                // event — and surfacing again here would hand
                                // the consumer two.
                                surface_cancelled(consumer, request);
                            }
                            return Err(cancelled_error(attempts));
                        }

                        let directive = failure.error.retry_directive();
                        if directive.is_never() {
                            // Canonical non-retryable failure: terminal now,
                            // not after burning the remaining budget.
                            surface_terminal(consumer, cancel, &failure.error);
                            return Err(GatewayError {
                                error: failure.error,
                                committed: false,
                                commitment_reason: None,
                                attempts,
                                exhausted: false,
                            });
                        }
                        last_directive = Some(directive);
                        last_failed_provider = Some(provider_id.to_string());
                        last_failed_model = Some(candidate.model_id().to_string());
                        // Record the cause *before* the retry decision. A same-route
                        // retry leaves this candidate without a terminal error, and
                        // whatever ends the request afterwards — a budget rejection,
                        // a health gate, an exhausted candidate list — must still be
                        // able to report the failure that got us here instead of
                        // fabricating a summary that names no cause at all.
                        last_error = Some(failure.error.clone());

                        // A failure that just opened the circuit or changed the
                        // credential state must not be immediately retried on
                        // the same route (retry-storm protection).
                        let route_cooling = matches!(
                            event,
                            HealthEvent::CircuitOpened { .. }
                                | HealthEvent::RateLimited { .. }
                                | HealthEvent::AuthFailed { .. }
                        );

                        // A provider gateway 504 is transient infrastructure, not a
                        // verdict on the request: the provider took the request and
                        // its own upstream stalled, and it answered before any
                        // stream activity, so a replay cannot duplicate committed
                        // work. Adapters fail closed and clear `retryable` for every
                        // kind outside a narrow allow-list, which lumps a 504 in
                        // with the genuinely ambiguous transport failures where a
                        // replay is unsafe. The router is the layer that knows the
                        // route budget and the overall deadline, so it — not the
                        // adapter — grants the bounded extra attempt, and both the
                        // retry ceiling and the ledger keep it bounded.
                        let gateway_timeout = is_provider_gateway_timeout(&failure.error);

                        if (directive.same_route || gateway_timeout)
                            && (failure.error.retryable || gateway_timeout)
                            && !route_cooling
                            && route_attempt < self.retry.max_attempts
                        {
                            let delay = retry_delay_ms(
                                self.retry,
                                route_attempt,
                                failure.error.retry_after_ms,
                            );
                            tracing::info!(
                                component = "wind-model",
                                event = "provider.retry.scheduled",
                                instance_id,
                                provider_id,
                                attempt = route_attempt,
                                delay_ms = delay,
                                kind = failure.error.kind.as_str(),
                                "same-route retry scheduled"
                            );
                            backoff_sleep_for(
                                self.retry,
                                route_attempt,
                                failure.error.retry_after_ms,
                                cancel,
                            );
                            continue;
                        }
                        last_error = Some(failure.error);
                        break;
                    }
                }
            }
        }

        // Every compatible route was attempted or skipped. When the access
        // policy denied the whole candidate set the failure is a policy
        // outcome, not a provider outage.
        let all_candidates_denied = !candidates.is_empty()
            && candidates
                .iter()
                .all(|candidate| !candidate.access.is_eligible());
        let error = if !dispatched_any && all_candidates_denied {
            access_denied_error(candidates, access)
        } else if let Some(cause) = last_error {
            // A budget rejection is a *consequence* of an earlier failure, never a
            // cause: the loop ran out of attempts or out of time because an attempt
            // failed, so reporting the rejection replaces the cause with its own
            // symptom. That is not cosmetic — the summary is classified as
            // `ServiceUnavailable`, so the failure ledger records every deadline
            // that killed a retried request as an internal provider error instead
            // of a timeout, and the real cause is unrecoverable from the row.
            cause
        } else if let Some(rejection) = budget_rejection {
            // Nothing was ever dispatched and nothing failed, so the rejection is
            // the whole outcome — but it must still be classified as what it is. A
            // deadline is a timeout, not a provider outage.
            ProviderError::new(
                rejection.error_kind(),
                format!("provider routes exhausted: {}", rejection.reason()),
            )
        } else {
            ProviderError::new(
                ProviderErrorKind::ServiceUnavailable,
                "provider routes exhausted: every compatible route failed or is cooling down",
            )
        };
        tracing::warn!(
            component = "wind-model",
            event = "router.routes_exhausted",
            request_id = %request.request_id,
            attempts = attempts.len(),
            kind = error.kind.as_str(),
            routing_mode = access.mode().as_str(),
            policy_revision = access.revision(),
            "all provider routes are exhausted"
        );
        self.metrics.routes_exhausted();
        surface_terminal(consumer, cancel, &error);
        Err(GatewayError {
            error,
            committed: false,
            commitment_reason: None,
            attempts,
            exhausted: true,
        })
    }
}

/// A provider gateway that answered `504 Gateway Timeout`.
///
/// The HTTP status is what separates this from Wind's own request deadline,
/// which the attempt loop produces locally and never carries a status. Here the
/// provider took the request and *its* upstream stalled — a transient
/// infrastructure condition, not a verdict on the request.
fn is_provider_gateway_timeout(error: &ProviderError) -> bool {
    error.kind == ProviderErrorKind::Timeout && error.http_status == Some(504)
}

fn skipped_record(candidate: &RouteCandidate, error: Option<ProviderError>) -> AttemptRecord {
    AttemptRecord {
        instance_id: candidate.instance_id().to_string(),
        model_id: candidate.instance.model_id.clone(),
        provider_id: candidate.provider_id().to_string(),
        attempt: 0,
        committed: false,
        error,
        elapsed_ms: 0,
        fallback: candidate.is_fallback,
        skipped: true,
        phase: Some(FailurePhase::NotDispatched),
        cost_class: Some(candidate.cost_class),
        access_skip_reason: None,
    }
}

/// Pre-dispatch skip produced by the P36 cost/access gate. Recorded with the
/// typed reason and the canonical cost class; `attempt` stays 0 because no
/// physical attempt happened.
fn access_skip_record(candidate: &RouteCandidate, reason: ModelAccessSkipReason) -> AttemptRecord {
    let error = ProviderError::new(
        ProviderErrorKind::ModelAccessDenied,
        format!(
            "model cost/access policy skipped {}/{}: {reason}",
            candidate.provider_id(),
            candidate.resolved.model.provider_model_id
        ),
    );
    AttemptRecord {
        instance_id: candidate.instance_id().to_string(),
        model_id: candidate.instance.model_id.clone(),
        provider_id: candidate.provider_id().to_string(),
        attempt: 0,
        committed: false,
        error: Some(error),
        elapsed_ms: 0,
        fallback: candidate.is_fallback,
        skipped: true,
        phase: Some(FailurePhase::NotDispatched),
        cost_class: Some(candidate.cost_class),
        access_skip_reason: Some(reason),
    }
}

/// Terminal error when no candidate survived the access policy: policy
/// outcome, no provider was called. Safe details only (no credentials).
fn access_denied_error(candidates: &[RouteCandidate], access: &PolicySnapshot) -> ProviderError {
    let mut paid_not_authorized = 0u64;
    let mut unknown_cost = 0u64;
    for candidate in candidates {
        match candidate.access {
            CandidateAccess::Denied(ModelAccessSkipReason::PaidNotAuthorized) => {
                paid_not_authorized += 1
            }
            CandidateAccess::Denied(ModelAccessSkipReason::UnknownModelCost) => unknown_cost += 1,
            CandidateAccess::Denied(_) | CandidateAccess::Eligible => {}
        }
    }
    ProviderError::new(
        ProviderErrorKind::ModelAccessDenied,
        "no candidate route is authorized by the model cost/access policy; paid models require an explicit provider+model authorization",
    )
    .with_details(serde_json::json!({
        "routing_mode": access.mode().as_str(),
        "policy_revision": access.revision(),
        "paid_not_authorized": paid_not_authorized,
        "unknown_model_cost": unknown_cost,
    }))
}

fn cancelled_error(attempts: Vec<AttemptRecord>) -> GatewayError {
    GatewayError {
        error: ProviderError::cancelled(),
        committed: false,
        commitment_reason: None,
        attempts,
        exhausted: false,
    }
}

fn surface_terminal(
    consumer: &mut dyn GatewayConsumer,
    cancel: &CancelToken,
    error: &ProviderError,
) {
    // Surface the final uncommitted failure exactly once. A cancellation is not
    // an Error event.
    if error.kind != ProviderErrorKind::Cancelled && !cancel.is_cancelled() {
        if let Err(delivery) = consumer.on_event(&ModelStreamEvent::Error {
            error: error.clone(),
        }) {
            // The terminal event itself did not reach the consumer, so the
            // caller cannot learn the outcome from the stream: report it on the
            // diagnostic channel instead of silently dropping it.
            tracing::error!(
                component = "wind-model",
                event = "provider.terminal_event.undelivered",
                kind = error.kind.as_str(),
                delivery_kind = delivery.kind.as_str(),
                "terminal error event could not be delivered to the consumer"
            );
        }
    }
}

/// A cancelled request owes the consumer exactly one terminal event, and a
/// cancellation is not an `Error` event: `surface_terminal` deliberately stays
/// silent once the token is tripped, so `Cancelled` needs its own path. Callers
/// must have established that no terminal event was emitted already.
fn surface_cancelled(consumer: &mut dyn GatewayConsumer, request: &ModelRequest) {
    if let Err(delivery) = consumer.on_event(&ModelStreamEvent::Cancelled) {
        // Same reason as in `surface_terminal`: a terminal event that never
        // reached the consumer leaves the request outcome invisible downstream.
        tracing::error!(
            component = "wind-model",
            event = "provider.terminal_event.undelivered",
            kind = "cancelled",
            request_id = %request.request_id,
            delivery_kind = delivery.kind.as_str(),
            "terminal cancellation event could not be delivered to the consumer"
        );
    }
}

const fn availability_reason(availability: RouteAvailability) -> &'static str {
    match availability {
        RouteAvailability::Cooling => "cooling_down",
        RouteAvailability::CircuitOpen => "circuit_open",
        RouteAvailability::Allowed | RouteAvailability::Probe => "allowed",
    }
}
