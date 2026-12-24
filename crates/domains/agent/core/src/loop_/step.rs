//! Các bước đầu của vòng lượt: hook prompt, vào step, dựng request.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;
use windagent_gateway_api::{Message, ModelGateway, ModelRequest, Part, Role, ToolChoice};
use windagent_types::{CallId, TurnId};

use crate::session::Session;
use windagent_agent_api::error::SessionError;
use windagent_agent_api::item::{Item, new_item_id};
use windagent_agent_context::window as context;

use super::model::resolve_auto_model;
use super::state::{StepFacts, TurnState, TurnStep};
use super::text::{latest_user_prompt, turn_user_prompt};
use super::types::{LoopEnd, StepRouting};
use crate::summary::{BACKGROUND_TOKEN_CAP_MARKER, BACKGROUND_TURN_CAP_MARKER};

/// Reset trạng thái phụ của lượt rồi chạy hook `UserPromptSubmit` một lần
/// trước lời gọi model đầu tiên (A1–A4).
pub(super) async fn prepare(
    session: &Arc<Session>,
    turn_id: &TurnId,
    cancel: &CancellationToken,
) -> Result<TurnStep, SessionError> {
    session.reset_turn_plan(turn_id);
    let _ = session.refresh_skills();
    session.clear_hook_stop(turn_id);
    if let Some(prompt_text) = turn_user_prompt(&session.items()?, turn_id) {
        let hook_runner = session.tool_hook_runner();
        let prompt_outcome = hook_runner
            .on_user_prompt_submit(
                windagent_agent_api::hooks::UserPromptHookInput {
                    session_id: session.id(),
                    turn_id,
                    prompt: &prompt_text,
                },
                cancel,
            )
            .await;
        if cancel.is_cancelled() {
            return Ok(TurnStep::Finish(LoopEnd::Cancelled));
        }
        if let Some(reason) = prompt_outcome.blocked {
            session
                .complete_item(Item::Error {
                    item_id: new_item_id(),
                    turn_id: turn_id.clone(),
                    message: reason.clone(),
                })
                .await?;
            return Ok(TurnStep::Finish(LoopEnd::Failed(reason)));
        }
        if let Some(ctx) = prompt_outcome.additional_context
            && !ctx.trim().is_empty()
        {
            session.record_hook_context(turn_id, ctx).await?;
        }
        if let Some(stop_reason) = prompt_outcome.stop_reason {
            if !stop_reason.trim().is_empty() {
                session.record_hook_context(turn_id, stop_reason).await?;
            }
            return Ok(TurnStep::Finish(LoopEnd::HookStopped));
        }
    }
    Ok(TurnStep::EnterStep)
}

/// Đầu mỗi step: hủy, trần background, `max_steps`, steer, nhắc draft,
/// ngưỡng prepare/compact và ghi `StepFacts` (A5–A10).
pub(super) async fn enter_step<G>(
    session: &Arc<Session>,
    turn_id: &TurnId,
    gateway: &Arc<G>,
    cancel: &CancellationToken,
    state: &mut TurnState,
) -> Result<TurnStep, SessionError>
where
    G: ModelGateway + Send + Sync + 'static,
{
    if cancel.is_cancelled() {
        return Ok(TurnStep::Finish(LoopEnd::Cancelled));
    }
    // Background per-run caps (DES-G5-309) fire before the generic
    // step limit so the executor sees the cap marker.
    if let Some(options) = session.background_options() {
        if options
            .usage
            .calls
            .load(std::sync::atomic::Ordering::SeqCst)
            >= options.step_limit as u64
        {
            return Ok(TurnStep::Finish(LoopEnd::Failed(format!(
                "{BACKGROUND_TURN_CAP_MARKER} ({})",
                options.step_limit
            ))));
        }
        if options.token_limit > 0 && session.total_tokens_used() > options.token_limit {
            return Ok(TurnStep::Finish(LoopEnd::Failed(format!(
                "{BACKGROUND_TOKEN_CAP_MARKER} ({})",
                options.token_limit
            ))));
        }
    }
    if state.step > session.max_steps() {
        return Ok(TurnStep::Finish(LoopEnd::Failed(format!(
            "Đã vượt quá số bước tối đa ({}).",
            session.max_steps()
        ))));
    }
    // G6 V6-B: chỉ dẫn người dùng gửi giữa lượt được ghi như tin nhắn
    // người dùng bình thường trước lần gọi model kế tiếp.
    for content in session.take_steers(turn_id)? {
        session
            .persist_user_message(new_item_id(), turn_id, content)
            .await?;
    }
    if session.is_pausing(turn_id)? {
        return Ok(TurnStep::Finish(LoopEnd::Paused));
    }
    session.remind_draft(turn_id, state.step).await?;
    // Brief I graceful cap: the last allowed step goes out without
    // tools and completes with the model's text instead of failing.
    let max_steps = session.max_steps();
    let is_last_step = max_steps > 0 && state.step >= max_steps;
    let tokens = session.estimated_tokens()?;
    let thresholds = session.thresholds();
    // FW1: phiên có ngân sách so cả system + tool specs với ngưỡng,
    // để request đầu của phiên mới/tải lại không vượt ngưỡng cứng.
    let budgeted = session.is_budgeted();
    let pressure = if budgeted {
        let snapshot = session.prompt_snapshot_for_turn(turn_id, &session.items()?)?;
        session.record_request_overhead(
            snapshot.compose().len() as u64 + context::tool_specs_bytes(&session.tool_specs()?),
        );
        session.estimated_request_tokens()?
    } else {
        tokens
    };
    if pressure >= thresholds.prepare && pressure < thresholds.compact {
        session.spawn_prepare(gateway.clone(), cancel.child_token());
    }
    if pressure >= thresholds.compact && !(state.autonomous && state.post_batch_compact_tried) {
        // A failed compaction must not kill the turn: note it and
        // continue uncompacted (the next step retries compaction).
        // Autonomous đã thử ngay sau đợt tool thì bỏ qua lượt lặp ở
        // đây (P4.3) — cờ được tiêu thụ ngay bên dưới.
        match session
            // `compact_if_needed` không ép sẽ so theo ước lượng thuần
            // item, thấp hơn `pressure` khi provider chưa báo usage.
            .compact_if_needed(gateway.clone(), turn_id, budgeted, cancel.child_token())
            .await
        {
            Ok(_) => {}
            Err(error) => {
                if cancel.is_cancelled() {
                    return Ok(TurnStep::Finish(LoopEnd::Cancelled));
                }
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
            return Ok(TurnStep::Finish(LoopEnd::Cancelled));
        }
    }
    state.post_batch_compact_tried = false;
    state.facts = Some(StepFacts {
        max_steps,
        is_last_step,
        tokens,
        thresholds,
    });
    Ok(TurnStep::BuildRequest)
}

/// Dựng system/messages/ephemeral/tools, xử lý model auto, tăng bộ đếm
/// background call và tạo `ModelRequest` nền (A11–A15).
pub(super) async fn build_request<G>(
    session: &Arc<Session>,
    turn_id: &TurnId,
    gateway: &Arc<G>,
    state: &mut TurnState,
) -> Result<TurnStep, SessionError>
where
    G: ModelGateway + Send + Sync + 'static,
{
    let facts = state.facts()?;
    let max_steps = facts.max_steps;
    let is_last_step = facts.is_last_step;
    let tokens = facts.tokens;
    let thresholds = facts.thresholds;

    let mut model = match &state.pinned_model {
        Some(model) => model.clone(),
        None => session.model_ref()?,
    };
    let mut protocol = match state.pinned_protocol {
        Some(protocol) => protocol,
        None => session.protocol()?,
    };
    let compaction = session.compaction()?;
    let items = session.items()?;
    // M4 P1.3: snapshot system prompt của lượt (workspace instructions,
    // memory, skills catalog, repo map, model adaptation) chụp đúng
    // một lần và dùng lại mọi step; sửa AGENTS.md/memory giữa lượt
    // không đổi tiền tố cho tới lượt kế. Capture tính reviewer mode
    // (phiên con chỉ đọc của `spawn_agent` trong Plan mode) như cũ.
    let snapshot = session.prompt_snapshot_for_turn(turn_id, &items)?;
    // M4 P1.2: tiền tố qua session để autonomous chiếu lịch sử và đặt
    // pinned ở hậu tố ephemeral; interactive giữ nguyên từng byte.
    let (system, mut messages) =
        session.main_request_prefix(&items, compaction.as_ref(), turn_id)?;
    // Brief I: ephemeral suffixes built per request, never persisted,
    // so history and the prompt-cache prefix stay unchanged.
    let ephemeral = build_ephemeral_suffixes(
        session,
        turn_id,
        state,
        &items,
        is_last_step,
        max_steps,
        tokens,
        thresholds,
    );
    messages.extend(ephemeral.clone());
    let tools = if is_last_step {
        Vec::new()
    } else {
        session.tool_specs()?
    };
    // Measure the fixed request overhead (system without the
    // compaction summary, plus serialized tool specs) so
    // post-compaction estimates include it; estimates add the
    // summary itself separately.
    let tools_bytes = context::tool_specs_bytes(&tools);
    let fixed_system = snapshot.compose();
    session.record_request_overhead(fixed_system.len() as u64 + tools_bytes);

    let mut routing = StepRouting::default();
    if model.is_auto()
        && let Some(end) = resolve_auto_model(
            session,
            turn_id,
            gateway,
            &items,
            compaction.as_ref(),
            !tools.is_empty(),
            tokens,
            &mut model,
            &mut protocol,
            &mut routing,
            state,
        )
        .await?
    {
        return Ok(TurnStep::Finish(end));
    }

    if let Some(options) = session.background_options()
        && options
            .usage
            .calls
            .fetch_update(
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
                |used| (used < options.step_limit as u64).then(|| used + 1),
            )
            .is_err()
    {
        return Ok(TurnStep::Finish(LoopEnd::Failed(format!(
            "{BACKGROUND_TURN_CAP_MARKER} ({})",
            options.step_limit
        ))));
    }
    let base_request = ModelRequest {
        call_id: CallId::new(String::new()),
        model,
        system,
        messages,
        tools,
        tool_choice: if is_last_step {
            ToolChoice::None
        } else {
            ToolChoice::Auto
        },
        max_output_tokens: session.request_max_output_tokens(),
        temperature: session.temperature(),
        reasoning_effort: session.model_call_options().reasoning_effort,
        stop: Vec::new(),
        background: session.is_background(),
        spend_scope: session.spend_scope(),
        budget_exemptions: session
            .background_guard()
            .map(|guard| guard.approved_budget_identities())
            .unwrap_or_default(),
    };
    state.request = Some(base_request);
    state.snapshot = Some(snapshot);
    state.ephemeral = ephemeral;
    state.tools_bytes = tools_bytes;
    state.routing = routing;
    state.protocol = Some(protocol);
    Ok(TurnStep::CallModel)
}

/// Hậu tố ephemeral theo thứ tự cố định: workflow (autonomous) → budget
/// block → final-step message.
#[allow(clippy::too_many_arguments)]
fn build_ephemeral_suffixes(
    session: &Session,
    turn_id: &TurnId,
    state: &TurnState,
    items: &[(u64, Item)],
    is_last_step: bool,
    max_steps: usize,
    tokens: u64,
    thresholds: context::Thresholds,
) -> Vec<Message> {
    let mut ephemeral: Vec<Message> = Vec::new();
    if state.autonomous {
        let task_prompt = latest_user_prompt(items);
        let workflow = windagent_agent_context::workflow::workflow_state(
            items,
            (!task_prompt.trim().is_empty()).then_some(task_prompt.as_str()),
        );
        ephemeral.push(Message {
            role: Role::User,
            parts: vec![Part::Text(workflow.render_block())],
        });
    }
    if session.verification_gate() {
        let stale_count = windagent_agent_context::verification::stale_paths(items, turn_id).len();
        let minutes_left = session
            .turn_deadline_secs()
            .map(|secs| secs.saturating_sub(state.turn_started.elapsed().as_secs()) / 60);
        let block = if state.autonomous {
            let masked_count = session
                .projection_state()
                .map(|projection| projection.masked_seqs.len())
                .unwrap_or(0);
            windagent_agent_context::verification::budget_block_full(
                &windagent_agent_context::verification::BudgetBlockInput {
                    step: state.step,
                    max_steps,
                    stale_count,
                    minutes_left,
                    context_tokens: Some(tokens),
                    compact_tokens: Some(thresholds.compact),
                    masked_count,
                    hard_bounces: state.hard_bounce_total,
                    soft_bounces: state.soft_bounce_total,
                },
            )
        } else {
            // Đường interactive giữ nguyên từng byte của budget cũ.
            windagent_agent_context::verification::budget_block(
                state.step,
                max_steps,
                stale_count,
                minutes_left,
            )
        };
        if let Some(block) = block {
            ephemeral.push(Message {
                role: Role::User,
                parts: vec![Part::Text(block)],
            });
        }
    }
    if is_last_step {
        ephemeral.push(Message {
            role: Role::User,
            parts: vec![Part::Text(
                windagent_agent_context::verification::FINAL_STEP_MESSAGE.to_string(),
            )],
        });
    }
    ephemeral
}
