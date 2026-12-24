//! Xử lý phản hồi model: văn bản cuối, finish gate, rỗng/cụt hoặc sang tool.

use std::collections::BTreeSet;
use std::sync::Arc;

use windagent_types::TurnId;

use crate::session::Session;
use windagent_agent_api::error::SessionError;
use windagent_agent_api::item::{Item, new_item_id};
use windagent_agent_context::verification::{BudgetPhase, ReviewGateState};
use windagent_agent_context::workflow::{FinishBlock, WorkflowState};

use super::state::{TurnState, TurnStep};
use super::text::{last_assistant_text, reasoning_cut_nudge};
use super::types::LoopEnd;
use super::{CONTINUE_NUDGE_TEXT, MAX_CONSECUTIVE_EMPTY_NUDGES, SUBMIT_NUDGE_TEXT};

/// A27–A33 và A11 cho phản hồi model: text không tool đi qua finish pipeline
/// (autonomous hoặc legacy), text rỗng/cụt đi qua nudge, tool calls sang bước
/// chạy tool (trừ bước cuối thì bỏ qua tool calls và hoàn tất).
pub(super) async fn handle_response(
    session: &Arc<Session>,
    turn_id: &TurnId,
    state: &mut TurnState,
) -> Result<TurnStep, SessionError> {
    let end = state.response.take().ok_or_else(|| {
        SessionError::Internal("loop state: response missing before handle_response".to_string())
    })?;
    let facts = state.facts()?;
    let max_steps = facts.max_steps;
    let is_last_step = facts.is_last_step;
    let step = state.step;
    if end.tool_calls.is_empty() {
        if !end.text_empty && !end.truncated {
            if session.steers_pending_or_close(turn_id)? {
                // G6 V6-B: có chỉ dẫn chờ đọc: chưa kết thúc lượt, ghi
                // lại và gọi model thêm một bước như bình thường.
                state.empty_streak = 0;
                return Ok(TurnStep::AdvanceStep);
            }
            // M4 P4.3: finish pipeline autonomous — MỘT pipeline cho
            // bare text và submit (submit chặn ở `execute_one`):
            // submit nudge (một lần) → hard workflow → soft workflow
            // → review; mọi đường bounce đều có trần theo khóa
            // (hard 2, soft 1, review 2 tổng) và budget-final hạ cấp
            // xuống note rồi hoàn tất. Đường legacy bên dưới giữ
            // nguyên từng byte cho phiên không phải autonomous.
            if state.autonomous && max_steps.saturating_sub(step) >= 3 {
                let items_now = session.items()?;
                if autonomous_finish_pipeline(session, turn_id, state, &items_now, step, max_steps)
                    .await?
                {
                    return Ok(TurnStep::AdvanceStep);
                }
            } else if session.finish_gate()
                && max_steps.saturating_sub(step) >= 3
                && legacy_finish_gate(session, turn_id, state).await?
            {
                // Brief I finish gate: edits without a passing check
                // after them (or a masked last check) bounce the final
                // answer back once per exact stale set.
                return Ok(TurnStep::AdvanceStep);
            }
            if let Some(plan) = session.take_turn_plan(turn_id) {
                session.record_plan_proposed(plan, Some(turn_id)).await?;
            }
            return Ok(TurnStep::Finish(LoopEnd::Completed));
        }
        state.empty_streak += 1;
        if state.empty_streak > MAX_CONSECUTIVE_EMPTY_NUDGES {
            let message = if end.reasoning_cut.is_some() {
                "Model dùng hết ngân sách trả lời khi đang suy nghĩ, kể cả sau 3 lần nhắc tiếp."
            } else {
                "Model vẫn trả lời rỗng hoặc bị cắt sau 3 lần nhắc tiếp."
            };
            return Ok(TurnStep::Finish(LoopEnd::EmptyResponseLimit(
                message.to_string(),
            )));
        }
        let nudge = end
            .reasoning_cut
            .as_deref()
            .map_or_else(|| CONTINUE_NUDGE_TEXT.to_string(), reasoning_cut_nudge);
        session.persist_continue_nudge(turn_id, nudge).await?;
        return Ok(TurnStep::AdvanceStep);
    }
    state.empty_streak = 0;
    // Brief I graceful cap: tool calls from the last step are ignored
    // and the turn completes with the reply text instead of failing.
    if is_last_step {
        if let Some(plan) = session.take_turn_plan(turn_id) {
            session.record_plan_proposed(plan, Some(turn_id)).await?;
        }
        return Ok(TurnStep::Finish(LoopEnd::Completed));
    }
    state.tool_calls = Some(end.tool_calls);
    Ok(TurnStep::RunTools)
}

async fn autonomous_finish_pipeline(
    session: &Arc<Session>,
    turn_id: &TurnId,
    state: &mut TurnState,
    items_now: &[(u64, Item)],
    step: usize,
    max_steps: usize,
) -> Result<bool, SessionError> {
    let task_prompt = super::text::latest_user_prompt(items_now);
    let workflow = windagent_agent_context::workflow::workflow_state(
        items_now,
        (!task_prompt.trim().is_empty()).then_some(task_prompt.as_str()),
    );
    let minutes_left = session
        .turn_deadline_secs()
        .map(|secs| secs.saturating_sub(state.turn_started.elapsed().as_secs()) / 60);
    let phase = windagent_agent_context::verification::budget_phase(step, max_steps);
    let budget_final =
        phase == Some(BudgetPhase::Final) || minutes_left.is_some_and(|mins| mins < 5);
    let budget_low = windagent_agent_context::verification::is_budget_low(minutes_left, phase);
    // Pipeline chỉ chốt khi đã có việc cần chốt trong phiên (matrix hoặc
    // production edit): lượt chỉ-đọc autonomous không có gì để submit/review
    // nên hoàn tất như cũ, không bị bounce vì matrix chưa có.
    if workflow.rows.is_empty() && workflow.first_edit_seq.is_none() {
        return Ok(false);
    }
    // CT3b: khi narrow_tools_by_phase ẩn `submit` khỏi specs thì không nhắc
    // model gọi nó ở bước này.
    let submit_advertised = session
        .tool_specs()
        .map(|specs| specs.iter().any(|spec| spec.name == "submit"))
        .unwrap_or(true);
    if submit_advertised
        && crate::submit_gate::submit_nudge_due(session.submit_required(), state.submit_nudged)
    {
        state.submit_nudged = true;
        session
            .complete_item(Item::Note {
                item_id: new_item_id(),
                turn_id: turn_id.clone(),
                text: SUBMIT_NUDGE_TEXT.to_string(),
            })
            .await?;
        return Ok(true);
    }
    let blocks = workflow.finish_blocks(budget_final);
    if workflow_finish_bounce(session, turn_id, state, &workflow, &blocks).await? {
        return Ok(true);
    }
    // Rulings nằm trong final text chưa persist lúc gate chạy ở các phase
    // trước; items đã chứa assistant message của lần trả lời này nên đọc từ đó.
    let final_text = last_assistant_text(items_now, turn_id);
    let review_state = windagent_agent_context::verification::analyze_review_with_text(
        items_now,
        turn_id,
        &final_text,
    );
    if review_gate_bounce(session, turn_id, state, &review_state, budget_low).await? {
        return Ok(true);
    }
    if budget_final
        && let Some(text) =
            budget_final_downgrade_note(&workflow, &blocks, &review_state, budget_low)
    {
        session
            .complete_item(Item::Note {
                item_id: new_item_id(),
                turn_id: turn_id.clone(),
                text,
            })
            .await?;
    }
    Ok(false)
}

async fn workflow_finish_bounce(
    session: &Arc<Session>,
    turn_id: &TurnId,
    state: &mut TurnState,
    workflow: &WorkflowState,
    blocks: &[FinishBlock],
) -> Result<bool, SessionError> {
    let fired = blocks.iter().find(|block| {
        let cap = if block.hard {
            windagent_agent_context::workflow::MAX_HARD_BOUNCES
        } else {
            windagent_agent_context::workflow::MAX_SOFT_BOUNCES
        };
        state
            .finish_gate
            .bounces
            .get(&block.key)
            .copied()
            .unwrap_or(0)
            < cap
    });
    let Some(block) = fired else {
        return Ok(false);
    };
    let (key, hard) = (block.key.clone(), block.hard);
    let note = workflow.finish_note(std::slice::from_ref(block));
    *state.finish_gate.bounces.entry(key).or_default() += 1;
    if hard {
        state.hard_bounce_total = state.hard_bounce_total.saturating_add(1);
    } else {
        state.soft_bounce_total = state.soft_bounce_total.saturating_add(1);
    }
    session
        .complete_item(Item::Note {
            item_id: new_item_id(),
            turn_id: turn_id.clone(),
            text: note,
        })
        .await?;
    Ok(true)
}

async fn review_gate_bounce(
    session: &Arc<Session>,
    turn_id: &TurnId,
    state: &mut TurnState,
    review_state: &ReviewGateState,
    budget_low: bool,
) -> Result<bool, SessionError> {
    let Some(note) = windagent_agent_context::verification::review_gate_block(
        review_state,
        budget_low,
        state.review_fired_key.as_deref(),
        state.finish_gate.review_bounces,
    ) else {
        return Ok(false);
    };
    state.review_fired_key = Some(review_state.key(budget_low));
    state.finish_gate.review_bounces = state.finish_gate.review_bounces.saturating_add(1);
    session
        .complete_item(Item::Note {
            item_id: new_item_id(),
            turn_id: turn_id.clone(),
            text: note,
        })
        .await?;
    Ok(true)
}

/// Hạ cấp budget-final: chỉ hàng mở và test hỏng mới còn chặn (đã tính ở
/// `blocks`); mọi thứ bị bỏ qua được ghi một note rồi hoàn tất.
fn budget_final_downgrade_note(
    workflow: &WorkflowState,
    blocks: &[FinishBlock],
    review_state: &ReviewGateState,
    budget_low: bool,
) -> Option<String> {
    let kept: BTreeSet<&str> = blocks.iter().map(|block| block.key.as_str()).collect();
    let skipped: Vec<FinishBlock> = workflow
        .finish_blocks(false)
        .into_iter()
        .filter(|block| !kept.contains(block.key.as_str()))
        .collect();
    let review_open =
        windagent_agent_context::verification::review_gate_note(review_state, budget_low).is_some();
    if skipped.is_empty() && !review_open {
        return None;
    }
    let mut text = String::from(
        "Workflow gate (autonomous, budget-final downgrade): \
         the following checks are skipped because the budget \
         is final:\n",
    );
    if !skipped.is_empty() {
        text.push_str(&workflow.finish_note(&skipped));
    }
    if review_open {
        text.push_str("- Review gate not satisfied (budget-final).\n");
    }
    text.push_str("Do not describe skipped checks as passing.");
    Some(text)
}

async fn legacy_finish_gate(
    session: &Arc<Session>,
    turn_id: &TurnId,
    state: &mut TurnState,
) -> Result<bool, SessionError> {
    let analysis = windagent_agent_context::verification::analyze_turn(&session.items()?, turn_id);
    if analysis.has_edits
        && (!analysis.stale.is_empty() || analysis.last_masked)
        && state.finish_gate_fired_for.as_deref() != Some(analysis.stale.as_slice())
    {
        state.finish_gate_fired_for = Some(analysis.stale.clone());
        session
            .complete_item(Item::Note {
                item_id: new_item_id(),
                turn_id: turn_id.clone(),
                text: windagent_agent_context::verification::gate_note_text(
                    &analysis.stale,
                    analysis.last_masked,
                ),
            })
            .await?;
        return Ok(true);
    }
    Ok(false)
}
