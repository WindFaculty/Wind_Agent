//! Chạy đợt tool của một step: chuẩn bị call, gom kết quả, ghi tool result.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde_json::Value;
use tokio_util::sync::CancellationToken;
use windagent_gateway_api::ModelGateway;
use windagent_session_api::{SessionUpdate, ToolKind, ToolStatus};
use windagent_types::TurnId;

use crate::session::Session;
use windagent_agent_api::error::SessionError;
use windagent_agent_api::item::{Item, PersistedToolCall, new_item_id};
use windagent_agent_api::tool::ToolOutcome;

use super::execute::{paused_tool_result, tool_group_end};
use super::state::{TurnState, TurnStep};
use super::text::{
    fit_inline, latest_user_prompt, parse_tool_arguments, path_attribute, preview_json, tool_title,
    truncate_chars,
};
use super::types::{
    CallRuntime, LoopEnd, SubmitBounce, SubmitGateContext, ToolBatchEnd, ToolRunResult,
};
use windagent_agent_context::untrusted::wrap_untrusted;

enum GroupOutcome {
    Continue { edit_succeeded: bool },
    End(ToolBatchEnd),
}

impl Session {
    pub(super) fn autonomous_submit_rejection(
        &self,
        turn_id: &TurnId,
        args: &Value,
        gate_ctx: &SubmitGateContext,
    ) -> Result<Option<String>, SessionError> {
        let items = self.items()?;
        let task_prompt = latest_user_prompt(&items);
        let workflow = windagent_agent_context::workflow::workflow_state(
            &items,
            (!task_prompt.trim().is_empty()).then_some(task_prompt.as_str()),
        );
        // Chưa có matrix lẫn production edit: để validation riêng của tool
        // submit từ chối (checklist không khớp) thay vì chặn ở pipeline.
        if workflow.rows.is_empty() && workflow.first_edit_seq.is_none() {
            return Ok(None);
        }
        for block in workflow.finish_blocks(gate_ctx.budget_final) {
            let cap = if block.hard {
                windagent_agent_context::workflow::MAX_HARD_BOUNCES
            } else {
                windagent_agent_context::workflow::MAX_SOFT_BOUNCES
            };
            if gate_ctx.bounces.get(&block.key).copied().unwrap_or(0) < cap {
                gate_ctx
                    .consumed
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(SubmitBounce::Block {
                        key: block.key.clone(),
                        hard: block.hard,
                    });
                return Ok(Some(format!(
                    "Submit rejected (the turn is not finished). Fix this, then call submit again:\n{}",
                    workflow.finish_note(std::slice::from_ref(&block))
                )));
            }
        }
        let summary = args
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let review_state = windagent_agent_context::verification::analyze_review_with_text(
            &items, turn_id, summary,
        );
        if let Some(note) = windagent_agent_context::verification::review_gate_block(
            &review_state,
            gate_ctx.budget_low,
            gate_ctx.review_fired_key.as_deref(),
            gate_ctx.review_bounces,
        ) {
            gate_ctx
                .consumed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(SubmitBounce::Review {
                    key: review_state.key(gate_ctx.budget_low),
                });
            return Ok(Some(format!(
                "Submit rejected (the turn is not finished). Fix this, then call submit again:\n{note}"
            )));
        }
        Ok(None)
    }

    async fn prepare_tool_runtimes(
        &self,
        turn_id: &TurnId,
        calls: &[(PersistedToolCall, Option<String>)],
    ) -> Result<Vec<CallRuntime>, SessionError> {
        let mut runtimes = Vec::with_capacity(calls.len());
        for (call, raw_memory_args) in calls {
            let tool = self.tool(&call.tool)?;
            let args = parse_tool_arguments(&call.arguments);
            let title = match &args {
                Ok(value) => tool_title(&call.tool, value),
                Err(_) => call.tool.clone(),
            };
            let kind = tool
                .as_ref()
                .map(|tool| tool.manifest().kind)
                .unwrap_or(ToolKind::Other);
            let args_preview = match &args {
                Ok(value) => preview_json(value),
                Err(_) => String::new(),
            };
            self.emit_internal(
                SessionUpdate::ToolCall {
                    item_id: new_item_id(),
                    tool_call_id: call.tool_call_id.clone(),
                    tool: call.tool.clone(),
                    title,
                    kind,
                    args_preview,
                },
                Some(turn_id),
            )
            .await?;
            runtimes.push(CallRuntime {
                call: call.clone(),
                tool,
                args: raw_memory_args
                    .as_deref()
                    .map_or(args, parse_tool_arguments),
            });
        }
        Ok(runtimes)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn execute_tool_calls(
        self: &Arc<Self>,
        turn_id: &TurnId,
        calls: &[(PersistedToolCall, Option<String>)],
        cancel: &CancellationToken,
        repeat_guard: &mut windagent_agent_context::repeat_guard::RepeatGuard,
        autonomous: bool,
        gate_ctx: &SubmitGateContext,
    ) -> Result<ToolBatchEnd, SessionError> {
        let runtimes = self.prepare_tool_runtimes(turn_id, calls).await?;
        // Single pass in model order: a maximal run of consecutive reads
        // runs in parallel (chunked), up to three consecutive spawn_agent
        // calls run in parallel, and every other call runs alone. A
        // non-read call ends the current read group, so a read after an
        // edit in the same step sees the edited content.
        let mut index = 0usize;
        while index < runtimes.len() {
            if cancel.is_cancelled() {
                return Ok(ToolBatchEnd::Cancelled);
            }
            // Peek (take + restore; the post-batch check in drive_turn
            // consumes the flag) so a hook-stopped turn starts no new group.
            if let Some(reason) = self.take_hook_stop(turn_id) {
                self.request_hook_stop(turn_id, reason);
                return Ok(ToolBatchEnd::Continue);
            }
            let (end, _parallel) = tool_group_end(&runtimes, index);
            // Không khởi chạy trước công cụ có thể nằm sau ngưỡng dừng.
            let limit = self
                .safety_guard()
                .map(|guard| guard.max_consecutive_blocks().max(1));
            let end = if let Some(limit) = limit {
                let remaining = limit
                    .saturating_sub(self.safety_blocks.load(Ordering::SeqCst))
                    .max(1);
                end.min(index.saturating_add(usize::try_from(remaining).unwrap_or(usize::MAX)))
            } else {
                end
            };
            // M4 P4.3: repetition guard (chỉ Autonomous, L5) quan sát theo
            // thứ tự model ngay trước khi nhóm chạy; lời gọi bị block trả
            // error tool result thay vì thực thi, warn để lại Note sau đó.
            let decisions: Vec<windagent_agent_context::repeat_guard::RepeatDecision> = runtimes
                [index..end]
                .iter()
                .map(|runtime| {
                    if autonomous && runtime.tool.is_some() {
                        match &runtime.args {
                            Ok(args) => repeat_guard.observe(&runtime.call.tool, args),
                            Err(_) => windagent_agent_context::repeat_guard::RepeatDecision::Allow,
                        }
                    } else {
                        windagent_agent_context::repeat_guard::RepeatDecision::Allow
                    }
                })
                .collect();
            let edit_succeeded = match self
                .run_tool_group(turn_id, &runtimes[index..end], &decisions, cancel, gate_ctx)
                .await?
            {
                GroupOutcome::Continue { edit_succeeded } => edit_succeeded,
                GroupOutcome::End(end) => return Ok(end),
            };
            let blocks = self.safety_blocks.load(Ordering::SeqCst);
            if limit.is_some_and(|limit| blocks >= limit) {
                for runtime in &runtimes[end..] {
                    self.emit_tool_cancelled(turn_id, &runtime.call).await?;
                }
                return Ok(ToolBatchEnd::SafetyStopped(blocks));
            }
            // Reset-on-edit: sửa thành công mở đường mới cho guard (P2.5).
            if edit_succeeded {
                repeat_guard.reset();
            }
            index = end;
        }
        Ok(ToolBatchEnd::Continue)
    }

    async fn run_tool_group(
        self: &Arc<Self>,
        turn_id: &TurnId,
        runtimes: &[CallRuntime],
        decisions: &[windagent_agent_context::repeat_guard::RepeatDecision],
        cancel: &CancellationToken,
        gate_ctx: &SubmitGateContext,
    ) -> Result<GroupOutcome, SessionError> {
        type BoxedResult<'a> =
            futures_util::future::BoxFuture<'a, Result<ToolRunResult, SessionError>>;
        let mut futures: Vec<BoxedResult<'_>> = Vec::with_capacity(runtimes.len());
        for (runtime, decision) in runtimes.iter().zip(decisions) {
            if decision.is_block() {
                let blocked = ToolRunResult {
                    call: runtime.call.clone(),
                    tool_name: runtime.call.tool.clone(),
                    outcome: ToolOutcome::error(decision.message()),
                };
                futures.push(Box::pin(async { Ok(blocked) }));
            } else {
                futures.push(Box::pin(
                    self.execute_one(turn_id, runtime, cancel, gate_ctx),
                ));
            }
        }
        let results = futures_util::future::join_all(futures).await;
        let mut edit_succeeded = false;
        let mut results_iter = results.into_iter().zip(decisions.iter());
        while let Some((result, decision)) = results_iter.next() {
            let result = result?;
            if result.outcome.cancelled {
                if let Some(category) = self.background_pending_category() {
                    // The turn pauses for an orchestration approval: keep
                    // one ToolResult per call so the next turn (woken by
                    // the answer) has a valid history for the provider.
                    let paused = paused_tool_result(&result, category);
                    self.append_tool_result(turn_id, &paused).await?;
                    for (rest, _) in results_iter {
                        let rest = rest?;
                        if rest.outcome.cancelled {
                            let paused = paused_tool_result(&rest, category);
                            self.append_tool_result(turn_id, &paused).await?;
                        } else {
                            self.append_tool_result(turn_id, &rest).await?;
                        }
                    }
                    return Ok(GroupOutcome::End(ToolBatchEnd::Cancelled));
                }
                self.emit_tool_cancelled(turn_id, &result.call).await?;
                return Ok(GroupOutcome::End(ToolBatchEnd::Cancelled));
            }
            if windagent_agent_context::progress::is_successful_edit_tool(
                &result.tool_name,
                result.outcome.is_error,
            ) {
                edit_succeeded = true;
            }
            self.append_tool_result(turn_id, &result).await?;
            if matches!(
                decision,
                windagent_agent_context::repeat_guard::RepeatDecision::Warn { .. }
            ) {
                self.complete_item(Item::Note {
                    item_id: new_item_id(),
                    turn_id: turn_id.clone(),
                    text: decision.message(),
                })
                .await?;
            }
        }
        Ok(GroupOutcome::Continue { edit_succeeded })
    }

    pub(super) async fn emit_tool_cancelled(
        &self,
        turn_id: &TurnId,
        call: &PersistedToolCall,
    ) -> Result<(), SessionError> {
        self.emit_internal(
            SessionUpdate::ToolCallUpdate {
                tool_call_id: call.tool_call_id.clone(),
                status: ToolStatus::Cancelled,
                output_preview: None,
                content_ref: None,
                citations: None,
            },
            Some(turn_id),
        )
        .await?;
        Ok(())
    }

    pub(super) async fn append_tool_result(
        &self,
        turn_id: &TurnId,
        result: &ToolRunResult,
    ) -> Result<(), SessionError> {
        let path = path_attribute(&result.call.arguments);
        let mut wrapped = if result.outcome.skip_untrusted {
            result.outcome.text.clone()
        } else {
            wrap_untrusted(
                &result.tool_name,
                path.as_deref(),
                &result.outcome.text,
                result.outcome.untrusted_source.as_deref(),
                result.outcome.untrusted_url.as_deref(),
            )
        };
        if result.tool_name == "memory" {
            wrapped = windagent_redaction::redact_secrets(&wrapped).0;
        }
        let inline_limit = result
            .outcome
            .inline_limit
            .unwrap_or(super::INLINE_TOOL_LIMIT);
        let (inline, content_ref) = fit_inline(
            self,
            &wrapped,
            result.outcome.content_ref.clone(),
            inline_limit,
        )?;
        self.complete_item(Item::ToolResult {
            item_id: new_item_id(),
            turn_id: turn_id.clone(),
            tool_call_id: result.call.tool_call_id.clone(),
            tool: result.tool_name.clone(),
            text: inline.clone(),
            is_error: result.outcome.is_error,
            content_ref: content_ref.clone(),
            citations: result.outcome.citations.clone(),
        })
        .await?;
        let status = if result.outcome.is_error {
            ToolStatus::Failed
        } else {
            ToolStatus::Completed
        };
        self.emit_internal(
            SessionUpdate::ToolCallUpdate {
                tool_call_id: result.call.tool_call_id.clone(),
                status,
                output_preview: Some(truncate_chars(&inline, 400)),
                content_ref,
                citations: result.outcome.citations.clone(),
            },
            Some(turn_id),
        )
        .await?;
        Ok(())
    }
}

/// A34–A41: chạy đợt tool, cộng bounce submit, hook stop sau đợt, nén sau
/// đợt autonomous, NoNews/NoProgress hoặc SafetyStopped/Cancelled.
pub(super) async fn run_tools<G>(
    session: &Arc<Session>,
    turn_id: &TurnId,
    gateway: &Arc<G>,
    cancel: &CancellationToken,
    state: &mut TurnState,
) -> Result<TurnStep, SessionError>
where
    G: ModelGateway + Send + Sync + 'static,
{
    let max_steps = state.facts()?.max_steps;
    let step = state.step;
    let tool_calls = state.tool_calls.take().ok_or_else(|| {
        SessionError::Internal("loop state: tool_calls missing before run_tools".to_string())
    })?;
    let gate_ctx = {
        let minutes_left = session
            .turn_deadline_secs()
            .map(|secs| secs.saturating_sub(state.turn_started.elapsed().as_secs()) / 60);
        let phase = windagent_agent_context::verification::budget_phase(step, max_steps);
        SubmitGateContext {
            budget_final: phase == Some(windagent_agent_context::verification::BudgetPhase::Final)
                || minutes_left.is_some_and(|mins| mins < 5),
            budget_low: windagent_agent_context::verification::is_budget_low(minutes_left, phase),
            bounces: state.finish_gate.bounces.clone(),
            review_bounces: state.finish_gate.review_bounces,
            review_fired_key: state.review_fired_key.clone(),
            consumed: std::sync::Mutex::new(Vec::new()),
        }
    };
    let progress_seq_before = session.last_seq();
    let autonomous = state.autonomous;
    let batch_end = session
        .execute_tool_calls(
            turn_id,
            &tool_calls,
            cancel,
            &mut state.repeat_guard,
            autonomous,
            &gate_ctx,
        )
        .await?;
    let consumed = std::mem::take(
        &mut *gate_ctx
            .consumed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    apply_submit_bounces(state, consumed);
    match batch_end {
        ToolBatchEnd::Continue => {
            if let Some(stop_reason) = session.take_hook_stop(turn_id) {
                if !stop_reason.trim().is_empty() {
                    session.record_hook_context(turn_id, stop_reason).await?;
                }
                return Ok(TurnStep::Finish(LoopEnd::HookStopped));
            }
            // M4 P1.1/P4.3: kiểm tra ngưỡng nén ngay sau đợt tool,
            // trước model call kế tiếp; hỏng thì note và đi tiếp
            // không nén như đường cũ ở đầu step. Chỉ Autonomous
            // (L5): interactive giữ đúng nhịp nén cũ ở đầu step.
            if autonomous {
                state.post_batch_compact_tried = true;
                match session
                    .compact_after_tool_batch(gateway.clone(), turn_id, cancel.child_token())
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
            }
            if cancel.is_cancelled() {
                return Ok(TurnStep::Finish(LoopEnd::Cancelled));
            }
            observe_after_tools(session, turn_id, state, &tool_calls, progress_seq_before).await?;
            Ok(TurnStep::AdvanceStep)
        }
        ToolBatchEnd::SafetyStopped(count) => {
            let message =
                format!("Đã dừng lượt vì bị chặn liên tiếp {count} lần trong chế độ tự động.");
            session
                .complete_item(Item::Error {
                    item_id: new_item_id(),
                    turn_id: turn_id.clone(),
                    message: message.clone(),
                })
                .await?;
            Ok(TurnStep::Finish(LoopEnd::Failed(message)))
        }
        ToolBatchEnd::Cancelled => Ok(TurnStep::Finish(LoopEnd::Cancelled)),
    }
}

fn apply_submit_bounces(state: &mut TurnState, consumed: Vec<SubmitBounce>) {
    for bounce in consumed {
        match bounce {
            SubmitBounce::Block { key, hard } => {
                *state.finish_gate.bounces.entry(key).or_default() += 1;
                if hard {
                    state.hard_bounce_total = state.hard_bounce_total.saturating_add(1);
                } else {
                    state.soft_bounce_total = state.soft_bounce_total.saturating_add(1);
                }
            }
            SubmitBounce::Review { key } => {
                state.review_fired_key = Some(key);
                state.finish_gate.review_bounces =
                    state.finish_gate.review_bounces.saturating_add(1);
            }
        }
    }
}

async fn observe_after_tools(
    session: &Arc<Session>,
    turn_id: &TurnId,
    state: &mut TurnState,
    tool_calls: &[(PersistedToolCall, Option<String>)],
    progress_seq_before: u64,
) -> Result<(), SessionError> {
    let mut no_news_note = None;
    {
        let new_items = session.items()?;
        for (call, _) in tool_calls {
            let result = new_items.iter().find_map(|(seq, item)| match item {
                Item::ToolResult {
                    tool_call_id,
                    text,
                    is_error,
                    ..
                } if *seq > progress_seq_before && *tool_call_id == call.tool_call_id => {
                    Some((text, *is_error))
                }
                _ => None,
            });
            let Some((text, is_error)) = result else {
                continue;
            };
            let args = parse_tool_arguments(&call.arguments).ok();
            let command = args
                .as_ref()
                .and_then(|args| args.get("command"))
                .and_then(serde_json::Value::as_str);
            let note = state.no_news.observe(&call.tool, command, text, is_error);
            no_news_note = no_news_note.or(note);
        }
    }
    if let Some(text) = no_news_note {
        session
            .complete_item(Item::Note {
                item_id: new_item_id(),
                turn_id: turn_id.clone(),
                text: text.to_string(),
            })
            .await?;
    }
    if let Some(detector) = state.no_progress.as_mut() {
        let new_items = session.items()?;
        let edit_succeeded = new_items.iter().any(|(seq, item)| {
            *seq > progress_seq_before
                && matches!(
                    item,
                    Item::ToolResult {
                        tool, is_error, ..
                    } if windagent_agent_context::progress::is_successful_edit_tool(tool, *is_error)
                )
        });
        let fingerprints = tool_calls.iter().filter_map(|(call, raw_memory_args)| {
            let args = raw_memory_args.as_deref().map_or_else(
                || parse_tool_arguments(&call.arguments),
                parse_tool_arguments,
            );
            let args = args.ok()?;
            Some(windagent_agent_context::repeat_guard::fingerprint(
                &call.tool, &args,
            ))
        });
        if let Some(text) = detector.observe_batch(fingerprints, edit_succeeded) {
            session
                .complete_item(Item::Note {
                    item_id: new_item_id(),
                    turn_id: turn_id.clone(),
                    text,
                })
                .await?;
        }
    }
    Ok(())
}
