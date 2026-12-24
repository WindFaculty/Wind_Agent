//! Gọi model trong một step: chọn auto, vòng thử lại và phục hồi lỗi.

use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;
use windagent_gateway_api::Protocol;
use windagent_gateway_api::{
    AutoResolveInput, CallerKind, GatewayError, Message, ModelGateway, ModelRequest,
};
use windagent_session_api::SessionUpdate;
use windagent_types::{ModelRef, SafeU64, TurnId};

use crate::session::Session;
use windagent_agent_api::error::SessionError;
use windagent_agent_api::item::{Item, new_call_id, new_item_id};
use windagent_agent_context::window as context;

use super::state::{TurnState, TurnStep};
use super::summary::stream_retry_backoff;
use super::text::{build_auto_context_summary, latest_user_prompt};
use super::types::{LoopEnd, ModelFailure, StepRouting, StreamModelOutcome};
use crate::summary::BACKGROUND_TOKEN_CAP_MARKER;

use super::STREAM_RETRY_ATTEMPT_MAX_DELAY;

pub(super) enum RetryNext {
    Retry,
    Done(LoopEnd),
}

struct RetryConfig {
    budget: Option<Duration>,
    attempts: u32,
    base: Duration,
    cap: Duration,
    started: tokio::time::Instant,
}

impl Session {
    pub(super) async fn record_budget_pending(
        &self,
        budget: Option<&windagent_gateway_api::Budget>,
        reason: &str,
    ) {
        let Some(guard) = self.background_guard() else {
            return;
        };
        if let crate::session::permission::BackgroundVerdict::NeedsApproval(pending) =
            guard.on_budget_exhausted(budget, reason).await
        {
            self.record_background_pending(pending);
        }
    }
}

/// `resolve_auto` cho model `auto()`: phát `RoutingDecided`, pin model và trả
/// `Some(LoopEnd)` khi resolve lỗi (A12–A14).
#[allow(clippy::too_many_arguments)]
pub(super) async fn resolve_auto_model<G>(
    session: &Arc<Session>,
    turn_id: &TurnId,
    gateway: &Arc<G>,
    items: &[(u64, Item)],
    compaction: Option<&context::CompactionRecord>,
    has_tools: bool,
    tokens: u64,
    model: &mut ModelRef,
    protocol: &mut Protocol,
    routing: &mut StepRouting,
    state: &mut TurnState,
) -> Result<Option<LoopEnd>, SessionError>
where
    G: ModelGateway + Send + Sync + 'static,
{
    let auto_input = AutoResolveInput {
        caller: match session.kind() {
            Ok(windagent_session_api::log::SessionKind::Subagent) => CallerKind::Worker,
            _ => CallerKind::Main,
        },
        user_prompt: latest_user_prompt(items),
        context_summary: build_auto_context_summary(items, compaction),
        has_tools,
        estimated_tokens: tokens,
    };
    match gateway.resolve_auto(auto_input).await {
        Ok(decision) => {
            routing.task_kind = Some(decision.task_type.clone());
            routing.cause = Some("auto".to_string());
            routing.note = decision.note.clone();
            *model = decision.chosen.clone();
            *protocol = decision.protocol;
            state.pinned_model = Some(model.clone());
            state.pinned_protocol = Some(*protocol);
            session
                .emit_internal(
                    SessionUpdate::RoutingDecided {
                        turn_id: turn_id.clone(),
                        chosen: decision.chosen,
                        cause: windagent_gateway_api::RoutingCause::Auto,
                        tier: Some(decision.tier),
                        task_type: Some(decision.task_type),
                        source: decision.source,
                        classifier: decision.classifier,
                        confidence: decision.confidence,
                        latency_ms: SafeU64::saturating(decision.latency_ms),
                        note: decision.note,
                    },
                    Some(turn_id),
                )
                .await?;
            Ok(None)
        }
        Err(error) => {
            let message = match &error {
                GatewayError::Client { body, .. } if !body.is_empty() => body.clone(),
                _ => error.to_string(),
            };
            session
                .complete_item(Item::Error {
                    item_id: new_item_id(),
                    turn_id: turn_id.clone(),
                    message: message.clone(),
                })
                .await?;
            if let GatewayError::BudgetExhausted { budget } = &error {
                session
                    .record_budget_pending(budget.as_deref(), &message)
                    .await;
                return Ok(Some(LoopEnd::BudgetExhausted(message)));
            }
            Ok(Some(LoopEnd::Failed(message)))
        }
    }
}

/// Gọi model cho step hiện tại, lặp lại theo retry/overflow rồi kiểm hủy,
/// trần token sau stream và pin model thực (A16–A26).
pub(super) async fn call_model<G>(
    session: &Arc<Session>,
    turn_id: &TurnId,
    gateway: &Arc<G>,
    cancel: &CancellationToken,
    state: &mut TurnState,
) -> Result<TurnStep, SessionError>
where
    G: ModelGateway + Send + Sync + 'static,
{
    let missing = |what: &str| {
        SessionError::Internal(format!("loop state: {what} missing before model call"))
    };
    let snapshot = state.snapshot.take().ok_or_else(|| missing("snapshot"))?;
    let mut base_request = state.request.take().ok_or_else(|| missing("request"))?;
    let ephemeral = std::mem::take(&mut state.ephemeral);
    let tools_bytes = state.tools_bytes;
    let routing = std::mem::take(&mut state.routing);
    let protocol = state.protocol.take().ok_or_else(|| missing("protocol"))?;
    let model = base_request.model.clone();
    let (retry_base, retry_cap) = session.stream_retry_backoff();
    let retry = RetryConfig {
        budget: session.stream_retry_budget(),
        attempts: session.stream_retry_attempts(),
        base: retry_base,
        cap: retry_cap,
        started: tokio::time::Instant::now(),
    };
    let mut failed_attempts = 0u32;
    // Forced compactions spent recovering this step from a provider
    // context-overflow rejection; separate from the transient
    // retry budget above so overflow never starves it (or vice versa).
    let mut forced_compactions = 0u32;
    let outcome = loop {
        let call_id = new_call_id();
        session
            .emit_model_call_started(&call_id, &model, protocol, turn_id)
            .await?;
        let mut request = base_request.clone();
        request.call_id = call_id.clone();
        match session
            .stream_model_call(
                gateway.as_ref(),
                &call_id,
                &model,
                protocol,
                request,
                &snapshot,
                turn_id,
                cancel,
                &routing,
            )
            .await?
        {
            Ok(outcome) => break outcome,
            Err(failure) => {
                let next = handle_model_failure(
                    session,
                    gateway,
                    turn_id,
                    cancel,
                    failure,
                    &mut forced_compactions,
                    &mut failed_attempts,
                    &mut base_request,
                    &snapshot,
                    &ephemeral,
                    tools_bytes,
                    &retry,
                )
                .await?;
                match next {
                    RetryNext::Retry => continue,
                    RetryNext::Done(end) => return Ok(TurnStep::Finish(end)),
                }
            }
        }
    };
    let StreamModelOutcome { end, model: actual } = outcome;
    if actual != model {
        state.pinned_model = Some(actual);
    }
    if cancel.is_cancelled() {
        return Ok(TurnStep::Finish(LoopEnd::Cancelled));
    }
    if let Some(options) = session.background_options()
        && session.total_tokens_used() > options.token_limit
    {
        return Ok(TurnStep::Finish(LoopEnd::Failed(format!(
            "{BACKGROUND_TOKEN_CAP_MARKER} ({})",
            options.token_limit
        ))));
    }
    state.response = Some(end);
    Ok(TurnStep::HandleResponse)
}

#[allow(clippy::too_many_arguments)]
async fn handle_model_failure<G>(
    session: &Arc<Session>,
    gateway: &Arc<G>,
    turn_id: &TurnId,
    cancel: &CancellationToken,
    failure: ModelFailure,
    forced_compactions: &mut u32,
    failed_attempts: &mut u32,
    base_request: &mut ModelRequest,
    snapshot: &windagent_agent_context::prompt::PromptSnapshot,
    ephemeral: &[Message],
    tools_bytes: u64,
    retry: &RetryConfig,
) -> Result<RetryNext, SessionError>
where
    G: ModelGateway + Send + Sync + 'static,
{
    // Provider says the request itself is too large:
    // force-compact and retry the same step (at most 2
    // per step), without touching the transient budget.
    if crate::summary::is_context_overflow(&failure.error)
        && *forced_compactions < 2
        && !cancel.is_cancelled()
    {
        complete_partial_item(session, turn_id, &failure).await?;
        *forced_compactions = forced_compactions.saturating_add(1);
        match session
            .compact_if_needed(gateway.clone(), turn_id, true, cancel.child_token())
            .await
        {
            Ok(_) => {
                let fresh_compaction = session.compaction()?;
                let fresh_items = session.items()?;
                base_request.system = context::build_system_snapshot(
                    snapshot,
                    &fresh_items,
                    fresh_compaction.as_ref(),
                    true,
                );
                let policy = session.context_policy().unwrap_or_default();
                base_request.messages = context::build_messages_with_policy(
                    &**session.workspace(),
                    &fresh_items,
                    fresh_compaction.as_ref(),
                    &policy,
                );
                base_request.messages.extend(ephemeral.iter().cloned());
                let fixed_system = snapshot.compose();
                session.record_request_overhead(fixed_system.len() as u64 + tools_bytes);
            }
            Err(error) => {
                session
                    .complete_item(Item::Note {
                        item_id: new_item_id(),
                        turn_id: turn_id.clone(),
                        text: format!(
                            "Compaction failed (nén ngữ cảnh thất bại): {error}. \
                             Continuing uncompacted."
                        ),
                    })
                    .await?;
            }
        }
        if cancel.is_cancelled() {
            return Ok(RetryNext::Done(LoopEnd::Cancelled));
        }
        return Ok(RetryNext::Retry);
    }
    if (retry.budget.is_some() || retry.attempts > 0)
        && failure.error.is_transient()
        && !cancel.is_cancelled()
    {
        complete_partial_item(session, turn_id, &failure).await?;
        *failed_attempts = failed_attempts.saturating_add(1);
        // Like the gateway, a provider Retry-After wins over
        // a shorter jittered back-off.
        let retry_after = match &failure.error {
            GatewayError::RateLimited { retry_after } => Some(*retry_after),
            GatewayError::Overloaded { retry_after } => *retry_after,
            _ => None,
        };
        let delay = stream_retry_backoff(retry.base, retry.cap, *failed_attempts)
            .max(retry_after.unwrap_or_default());
        let in_budget = retry
            .budget
            .is_some_and(|budget| retry.started.elapsed().saturating_add(delay) <= budget);
        // An exhausted quota or a long Retry-After does not
        // clear up within a few attempts.
        let in_attempts = *failed_attempts <= retry.attempts
            && !matches!(failure.error, GatewayError::QuotaExceeded { .. })
            && delay <= STREAM_RETRY_ATTEMPT_MAX_DELAY;
        if in_budget || in_attempts {
            if !delay.is_zero() {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Ok(RetryNext::Done(LoopEnd::Cancelled)),
                    () = tokio::time::sleep(delay) => {}
                }
            }
            if cancel.is_cancelled() {
                return Ok(RetryNext::Done(LoopEnd::Cancelled));
            }
            return Ok(RetryNext::Retry);
        }
    }
    session
        .complete_item(Item::Error {
            item_id: new_item_id(),
            turn_id: turn_id.clone(),
            message: failure.message.clone(),
        })
        .await?;
    if let GatewayError::BudgetExhausted { budget } = &failure.error {
        session
            .record_budget_pending(budget.as_deref(), &failure.message)
            .await;
        return Ok(RetryNext::Done(LoopEnd::BudgetExhausted(failure.message)));
    }
    Ok(RetryNext::Done(LoopEnd::Failed(failure.message)))
}

async fn complete_partial_item(
    session: &Arc<Session>,
    turn_id: &TurnId,
    failure: &ModelFailure,
) -> Result<(), SessionError> {
    if let Some(item_id) = &failure.partial_item_id {
        session
            .emit_internal(
                SessionUpdate::ItemCompleted {
                    item_id: item_id.clone(),
                    kind: windagent_agent_api::item::KIND_AGENT_MESSAGE.to_string(),
                },
                Some(turn_id),
            )
            .await?;
    }
    Ok(())
}
