//! Một lời gọi model: đọc stream, ghi sự kiện và chốt item/report.

use std::collections::BTreeMap;
use std::pin::pin;
use std::sync::Arc;

use futures_util::StreamExt;
use tokio_util::sync::CancellationToken;
use windagent_gateway_api::Protocol;
use windagent_gateway_api::{
    FinishReason, GatewayError, ModelEvent, ModelGateway, ModelRequest, Usage,
};
use windagent_platform::trace;
use windagent_session_api::SessionUpdate;
use windagent_types::{CallId, ItemId, ModelRef, SafeU64, TurnId};

use crate::session::Session;
use windagent_agent_api::error::SessionError;
use windagent_agent_api::item::{Item, PersistedToolCall, ReasoningData, new_item_id};
use windagent_agent_context::window as context;

use super::summary::finish_reason;
use crate::report::ModelCallReport;

use super::types::{AssembledCall, ModelFailure, StepRouting, StreamEnd, StreamModelOutcome};

const PROPOSED_PLAN_OPEN: &str = "<proposed_plan>";
const PROPOSED_PLAN_CLOSE: &str = "</proposed_plan>";

/// Bộ gom kết quả một call trong lúc đọc stream.
struct StreamAcc {
    attempts: Vec<ModelRef>,
    routing_cause: Option<String>,
    routing_note: Option<String>,
    first_byte_ms: Option<u64>,
    effective_model: ModelRef,
    assistant_item_id: ItemId,
    streamed_ui_item: bool,
    text: String,
    reasoning: String,
    signature: Option<String>,
    calls: BTreeMap<u32, AssembledCall>,
    usage: Option<Usage>,
    stop_reason: String,
    truncated: bool,
    tag_filter: Option<PlanTagFilter>,
    allow_plan_tag_fallback: bool,
}

/// Streams assistant text chunks while buffering the first balanced
/// `<proposed_plan>…</proposed_plan>` block so accepted fallback plans are
/// stripped from visible chunks and unclosed tags are flushed verbatim.
enum PlanTagFilter {
    Searching { pending: String },
    InsideTag { captured: String },
    Done { captured_raw: String },
}

impl PlanTagFilter {
    fn new() -> Self {
        Self::Searching {
            pending: String::new(),
        }
    }

    fn push(&mut self, delta: &str) -> String {
        match self {
            Self::Searching { pending } => {
                pending.push_str(delta);
                if let Some(open_idx) = pending.find(PROPOSED_PLAN_OPEN) {
                    let mut emit = pending[..open_idx].to_string();
                    let captured = pending[open_idx..].to_string();
                    if let Some(close_rel) =
                        captured[PROPOSED_PLAN_OPEN.len()..].find(PROPOSED_PLAN_CLOSE)
                    {
                        let close_end =
                            PROPOSED_PLAN_OPEN.len() + close_rel + PROPOSED_PLAN_CLOSE.len();
                        let raw_block = captured[..close_end].to_string();
                        emit.push_str(&captured[close_end..]);
                        *self = Self::Done {
                            captured_raw: raw_block,
                        };
                    } else {
                        *self = Self::InsideTag { captured };
                    }
                    return emit;
                }
                let keep = partial_open_suffix_len(pending);
                let emit_end = pending.len() - keep;
                let emit = pending[..emit_end].to_string();
                pending.drain(..emit_end);
                emit
            }
            Self::InsideTag { captured } => {
                captured.push_str(delta);
                if let Some(close_rel) =
                    captured[PROPOSED_PLAN_OPEN.len()..].find(PROPOSED_PLAN_CLOSE)
                {
                    let close_end =
                        PROPOSED_PLAN_OPEN.len() + close_rel + PROPOSED_PLAN_CLOSE.len();
                    let raw_block = captured[..close_end].to_string();
                    let after = captured[close_end..].to_string();
                    *self = Self::Done {
                        captured_raw: raw_block,
                    };
                    return after;
                }
                String::new()
            }
            Self::Done { .. } => delta.to_string(),
        }
    }

    fn finish(self, accepted_tag: bool) -> String {
        match self {
            Self::Searching { pending } => pending,
            Self::InsideTag { captured } => captured,
            Self::Done { captured_raw } => {
                if accepted_tag {
                    String::new()
                } else {
                    captured_raw
                }
            }
        }
    }
}

fn partial_open_suffix_len(text: &str) -> usize {
    let max_check = text.len().min(PROPOSED_PLAN_OPEN.len().saturating_sub(1));
    for len in (1..=max_check).rev() {
        let start = text.len() - len;
        if text.is_char_boundary(start) && PROPOSED_PLAN_OPEN.starts_with(&text[start..]) {
            return len;
        }
    }
    0
}

impl StreamAcc {
    fn new(model: &ModelRef, routing: &StepRouting) -> Self {
        Self {
            attempts: vec![model.clone()],
            routing_cause: routing.cause.clone(),
            routing_note: routing.note.clone(),
            first_byte_ms: None,
            effective_model: model.clone(),
            assistant_item_id: new_item_id(),
            streamed_ui_item: false,
            text: String::new(),
            reasoning: String::new(),
            signature: None,
            calls: BTreeMap::new(),
            usage: None,
            stop_reason: "stop".to_string(),
            truncated: false,
            tag_filter: None,
            allow_plan_tag_fallback: false,
        }
    }
}

impl Session {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn stream_model_call<G>(
        self: &Arc<Self>,
        gateway: &G,
        call_id: &CallId,
        model: &ModelRef,
        protocol: Protocol,
        request: ModelRequest,
        snapshot: &windagent_agent_context::prompt::PromptSnapshot,
        turn_id: &TurnId,
        cancel: &CancellationToken,
        routing: &StepRouting,
    ) -> Result<Result<StreamModelOutcome, ModelFailure>, SessionError>
    where
        G: ModelGateway + Send + Sync + 'static,
    {
        let started = windagent_clock::now_ms();
        let mut acc = StreamAcc::new(model, routing);
        // M4 P1.5: chụp kích thước request + số result đã che của call này
        // trước khi stream (projection state đã được cập nhật lúc dựng
        // messages ở drive_turn).
        let context_tokens = self.estimated_request_tokens().unwrap_or(0);
        let masked_results = self
            .projection_state()
            .map(|state| u64::try_from(state.masked_seqs.len()).unwrap_or(u64::MAX))
            .unwrap_or(0);
        // CT0.1: đo cơ cấu request thực trước khi đưa vào gateway và ghi
        // đúng một event cho mọi nhánh (thành công lẫn lỗi).
        let breakdown = context::measure_request(&request, turn_id, Some(snapshot), masked_results);
        self.persist_context_breakdown(&breakdown, turn_id).await?;
        // DES-G5-202: the <proposed_plan> tag is a plan-mode fallback only, used when
        // write_plan was not called in this turn.
        let allow_plan_tag_fallback = self.mode()? == windagent_session_api::SessionMode::Plan
            && !self.turn_write_plan_called(turn_id);
        acc.tag_filter = allow_plan_tag_fallback.then(PlanTagFilter::new);
        acc.allow_plan_tag_fallback = allow_plan_tag_fallback;
        // An early `?` return drops the span, which records it as failed.
        let span = trace::span(model.model_id.as_str(), "model");
        let mut stream = pin!(gateway.stream_with_meta(
            request,
            windagent_gateway_api::CallMeta {
                source: windagent_gateway_api::UsageSource::Internal,
                session_id: Some(self.id().clone()),
                turn_id: Some(turn_id.clone()),
            },
            cancel.child_token(),
        ));
        let mut error = None;
        loop {
            tokio::select! {
                item = stream.next() => match item {
                    None => break,
                    Some(Ok(event)) => {
                        record_stream_event(self, turn_id, call_id, started, event, &mut acc)
                            .await?;
                    }
                    // A stop by the user also ends the stream with an error.
                    Some(Err(_)) if cancel.is_cancelled() => break,
                    Some(Err(failure)) => {
                        error = Some(failure);
                        break;
                    }
                },
                () = cancel.cancelled() => break,
            }
        }
        if let Some(error) = error {
            let failure = fail_stream_call(
                self,
                call_id,
                protocol,
                turn_id,
                started,
                context_tokens,
                masked_results,
                routing,
                &acc,
                error,
            )
            .await?;
            span.finish(false);
            return Ok(Err(failure));
        }
        span.finish(!cancel.is_cancelled());
        finish_stream_call(
            self,
            call_id,
            protocol,
            turn_id,
            started,
            context_tokens,
            masked_results,
            routing,
            acc,
            cancel,
        )
        .await
        .map(Ok)
    }
}

async fn record_stream_event(
    session: &Arc<Session>,
    turn_id: &TurnId,
    call_id: &CallId,
    started: i64,
    event: ModelEvent,
    acc: &mut StreamAcc,
) -> Result<(), SessionError> {
    match event {
        ModelEvent::Rerouted { to, cause, .. } => {
            apply_rerouted(session, turn_id, to, cause, acc).await?;
        }
        ModelEvent::Retrying {
            model: retrying_model,
            attempt,
            max_attempts,
            delay_ms,
            reason,
        } => {
            session
                .emit_internal(
                    SessionUpdate::ModelCallRetrying {
                        call_id: call_id.clone(),
                        provider_id: retrying_model.provider_id,
                        model_id: retrying_model.model_id,
                        attempt: SafeU64::saturating(u64::from(attempt)),
                        max_attempts: max_attempts.map(|m| SafeU64::saturating(u64::from(m))),
                        delay_ms: SafeU64::saturating(delay_ms),
                        reason,
                    },
                    Some(turn_id),
                )
                .await?;
        }
        ModelEvent::Started { .. } => {
            if acc.first_byte_ms.is_none() {
                acc.first_byte_ms =
                    Some(u64::try_from(windagent_clock::now_ms() - started).unwrap_or(0));
            }
        }
        ModelEvent::TextDelta(delta) => {
            acc.text.push_str(&delta);
            let visible = match acc.tag_filter.as_mut() {
                Some(filter) => filter.push(&delta),
                None => delta,
            };
            if !visible.is_empty() {
                acc.streamed_ui_item = true;
                session
                    .emit_internal(
                        SessionUpdate::AgentMessageChunk {
                            item_id: acc.assistant_item_id.clone(),
                            text: visible,
                        },
                        Some(turn_id),
                    )
                    .await?;
            }
        }
        ModelEvent::ReasoningDelta { text, signature } => {
            acc.reasoning.push_str(&text);
            if signature.is_some() {
                acc.signature = signature;
            }
            acc.streamed_ui_item = true;
            session
                .emit_internal(
                    SessionUpdate::AgentReasoningChunk {
                        item_id: acc.assistant_item_id.clone(),
                        text,
                    },
                    Some(turn_id),
                )
                .await?;
        }
        ModelEvent::ToolCallStart { index, id, name } => {
            let entry = acc.calls.entry(index).or_insert_with(|| AssembledCall {
                index,
                id: String::new(),
                name: String::new(),
                arguments: String::new(),
            });
            if !id.is_empty() {
                entry.id = id;
            }
            if !name.is_empty() {
                entry.name = name;
            }
        }
        ModelEvent::ToolCallArgsDelta { index, delta } => {
            let entry = acc.calls.entry(index).or_insert_with(|| AssembledCall {
                index,
                id: String::new(),
                name: String::new(),
                arguments: String::new(),
            });
            entry.arguments.push_str(&delta);
        }
        ModelEvent::Usage(seen) => {
            let current = acc.usage.get_or_insert_with(Usage::default);
            current.merge(&seen);
        }
        ModelEvent::Finish { reason } => {
            acc.truncated = reason == FinishReason::Length;
            acc.stop_reason = finish_reason(reason).to_string();
        }
    }
    Ok(())
}

async fn apply_rerouted(
    session: &Arc<Session>,
    turn_id: &TurnId,
    to: ModelRef,
    cause: windagent_gateway_api::RerouteCause,
    acc: &mut StreamAcc,
) -> Result<(), SessionError> {
    use windagent_gateway_api::RoutingCause;
    let (cause, note) = match cause {
        windagent_gateway_api::RerouteCause::Failover => (
            RoutingCause::Failover,
            "Đã chuyển sang model dự phòng do lỗi provider.",
        ),
        windagent_gateway_api::RerouteCause::QualityDowngrade => (
            RoutingCause::Failover,
            "Đã chuyển sang model dự phòng ở tầng thấp hơn do các model cùng tầng đều lỗi.",
        ),
        windagent_gateway_api::RerouteCause::BudgetDowngrade => (
            RoutingCause::BudgetDowngrade,
            "Đã chuyển sang model miễn phí hoặc cục bộ vì hết ngân sách.",
        ),
    };
    acc.attempts.push(to.clone());
    acc.routing_cause = Some(match cause {
        RoutingCause::BudgetDowngrade => "budget_downgrade".to_string(),
        _ => "failover".to_string(),
    });
    acc.routing_note = Some(note.to_string());
    acc.effective_model = to.clone();
    session
        .emit_internal(
            SessionUpdate::RoutingDecided {
                turn_id: turn_id.clone(),
                chosen: to,
                cause,
                tier: None,
                task_type: None,
                source: windagent_gateway_api::RoutingSource::None,
                classifier: None,
                confidence: None,
                latency_ms: SafeU64::new(0),
                note: Some(note.to_string()),
            },
            Some(turn_id),
        )
        .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn fail_stream_call(
    session: &Arc<Session>,
    call_id: &CallId,
    protocol: Protocol,
    turn_id: &TurnId,
    started: i64,
    context_tokens: u64,
    masked_results: u64,
    routing: &StepRouting,
    acc: &StreamAcc,
    error: GatewayError,
) -> Result<ModelFailure, SessionError> {
    let budget_exhausted = matches!(error, GatewayError::BudgetExhausted { .. });
    // Tokens billed by a failed attempt still count toward the
    // session totals (and background token caps) when retried.
    if let Some(seen) = acc.usage {
        session.record_model_usage(seen.input, seen.output);
    }
    let message = if budget_exhausted {
        error.to_string()
    } else {
        format!("Provider trả lỗi: {error}")
    };
    session
        .persist_model_call_finished(
            call_id,
            &acc.effective_model,
            protocol,
            &ModelCallReport {
                usage: acc.usage,
                stop_reason: "error".to_string(),
                error: Some(message.clone()),
                error_code: Some(
                    windagent_agent_api::wire::WireCode::error_code(&error)
                        .as_str()
                        .to_string(),
                ),
                started,
                ended: windagent_clock::now_ms(),
                first_byte_ms: acc.first_byte_ms,
                context_tokens,
                masked_results,
                task_kind: routing.task_kind.clone(),
                routing_cause: acc.routing_cause.clone(),
                routing_note: acc.routing_note.clone(),
                attempts: acc.attempts.clone(),
            },
            turn_id,
        )
        .await?;
    Ok(ModelFailure {
        error,
        message,
        partial_item_id: acc.streamed_ui_item.then(|| acc.assistant_item_id.clone()),
    })
}

#[allow(clippy::too_many_arguments)]
async fn finish_stream_call(
    session: &Arc<Session>,
    call_id: &CallId,
    protocol: Protocol,
    turn_id: &TurnId,
    started: i64,
    context_tokens: u64,
    masked_results: u64,
    routing: &StepRouting,
    mut acc: StreamAcc,
    cancel: &CancellationToken,
) -> Result<StreamModelOutcome, SessionError> {
    let tool_calls = assemble_tool_calls(std::mem::take(&mut acc.calls));
    let raw_text_empty = acc.text.trim().is_empty();
    let fallback_plan = if acc.allow_plan_tag_fallback
        && tool_calls.is_empty()
        && !acc.truncated
        && !cancel.is_cancelled()
    {
        windagent_agent_context::plan::extract_proposed_plan_tag(&acc.text)
    } else {
        None
    };
    let mut displayed_text = acc.text.clone();
    let mut accepted_tag = false;
    if let Some((stripped, plan_body)) = fallback_plan
        && let Ok(written) =
            windagent_agent_context::plan::write_plan_file(&**session.workspace(), None, &plan_body)
    {
        session.record_turn_plan(
            turn_id,
            windagent_agent_api::plan::ProposedPlanRecord {
                plan_id: written.plan_id,
                path: written.path,
                title: written.title,
                text: written.text,
            },
        );
        displayed_text = stripped;
        accepted_tag = true;
    }
    if let Some(filter) = acc.tag_filter.take() {
        let tail = filter.finish(accepted_tag);
        if !tail.is_empty() {
            session
                .emit_internal(
                    SessionUpdate::AgentMessageChunk {
                        item_id: acc.assistant_item_id.clone(),
                        text: tail,
                    },
                    Some(turn_id),
                )
                .await?;
        }
    }

    if let Some(seen) = acc.usage {
        session.observe_usage(seen.input)?;
    }
    let (usage_input, usage_output) = acc
        .usage
        .map(|seen| (seen.input, seen.output))
        .unwrap_or((0, 0));
    session.record_model_usage(usage_input, usage_output);
    if !displayed_text.is_empty()
        || !acc.reasoning.is_empty()
        || !tool_calls.is_empty()
        || accepted_tag
    {
        session
            .complete_item(Item::AssistantMessage {
                item_id: acc.assistant_item_id.clone(),
                turn_id: turn_id.clone(),
                text: displayed_text,
                reasoning: (!acc.reasoning.is_empty()).then(|| ReasoningData {
                    text: acc.reasoning.clone(),
                    signature: acc.signature,
                }),
                tool_calls: tool_calls.iter().map(|(call, _)| call.clone()).collect(),
            })
            .await?;
    }
    let report = ModelCallReport {
        usage: acc.usage,
        stop_reason: if cancel.is_cancelled() {
            "cancelled".to_string()
        } else {
            acc.stop_reason.clone()
        },
        error: None,
        error_code: None,
        started,
        ended: windagent_clock::now_ms(),
        first_byte_ms: acc.first_byte_ms,
        context_tokens,
        masked_results,
        task_kind: routing.task_kind.clone(),
        routing_cause: acc.routing_cause,
        routing_note: acc.routing_note,
        attempts: acc.attempts,
    };
    session
        .persist_model_call_finished(call_id, &acc.effective_model, protocol, &report, turn_id)
        .await?;
    let reasoning_cut = acc.truncated && raw_text_empty && !acc.reasoning.is_empty();
    Ok(StreamModelOutcome {
        end: StreamEnd {
            reasoning_cut: (reasoning_cut && tool_calls.is_empty()).then_some(acc.reasoning),
            tool_calls,
            text_empty: raw_text_empty && !accepted_tag,
            truncated: acc.truncated,
        },
        model: acc.effective_model,
    })
}

fn assemble_tool_calls(
    calls: BTreeMap<u32, AssembledCall>,
) -> Vec<(PersistedToolCall, Option<String>)> {
    calls
        .into_values()
        .filter(|call| !call.name.is_empty())
        .map(|call| {
            let raw_args = if call.arguments.trim().is_empty() {
                "{}".to_string()
            } else {
                call.arguments
            };
            let (arguments, raw_memory_args) = if call.name == "memory" {
                (
                    windagent_redaction::redact_secrets(&raw_args).0,
                    Some(raw_args),
                )
            } else {
                (raw_args, None)
            };
            let persisted = PersistedToolCall {
                tool_call_id: windagent_types::ToolCallId::from(if call.id.is_empty() {
                    format!("call-{}", call.index)
                } else {
                    call.id
                }),
                tool: call.name,
                arguments,
            };
            (persisted, raw_memory_args)
        })
        .collect()
}
