//! The agent loop (DES-G3-030): model call, streaming, tools and policy.

use std::collections::BTreeMap;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use windagent_gateway::{
    FinishReason, GatewayError, Message, ModelEvent, ModelGateway, ModelRequest, Part, Role,
    ToolChoice, Usage,
};
use windagent_platform::trace;
use windagent_policy::{Decision, action_hash, evaluate};
use windagent_protocol::v3::{
    CallId, ItemId, PermissionCategory, PermissionDecision, PermissionResolvedBy, SafeU64,
    SessionUpdate, ToolKind, ToolStatus, TurnId, TurnState,
};
use windagent_workspace::paths::PathError;

use crate::context;
use crate::session::{
    Item, PersistedToolCall, ReasoningData, Session, SessionError, new_call_id, new_item_id,
    new_request_id,
};
use crate::tools::{ToolContext, ToolOutcome, head_tail};
use crate::turn::TurnOutcome;

const MAX_PARALLEL_READS: usize = 4;
const INLINE_TOOL_LIMIT: usize = 16 * 1024;
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);
const STREAM_RETRY_ATTEMPT_MAX_DELAY: Duration = Duration::from_secs(120);
const MAX_CONSECUTIVE_EMPTY_NUDGES: usize = 3;
const CONTINUE_NUDGE_TEXT: &str = "Your last reply was empty or cut off. Continue the task: call a tool or give your final answer.";
/// Cắt khi còn đang suy nghĩ: model không thấy lại phần đó (gửi lại ở trường
/// riêng thì Flint tính token nhưng không đọc), nên lời nhắc chép đoạn cuối.
const REASONING_CUT_NUDGE_TEXT: &str = "Your last reply used the whole output budget while still thinking, so nothing was produced. Do not start the analysis over: do the next step now (write the file or call a tool) with what you have, and keep your thinking short.";
/// Đoạn cuối phần suy nghĩ bị cắt được chép vào lời nhắc.
const CUT_THINKING_TAIL_BYTES: usize = 16 * 1024;
/// M4 P4.3 (A2 §3.8 qua P2.5): bare-text final answer đầu tiên ở Autonomous
/// được nhắc đúng một lần để gọi `submit`; sau đó finish gate thường áp dụng.
const SUBMIT_NUDGE_TEXT: &str = "Submit gate (autonomous): finish with the `submit` tool instead of a bare-text reply. Call submit with `summary`, one `checklist` entry per spec row (S1, ...), `known_failures` (exact commands of failing/masked/unrun checks after your last edit; empty claims none) and `diff_reviewed` (true only after you ran `git diff` post-edit and read it). A rejection names every problem and does not finish the turn; fix it and submit again.";

/// Marker in the turn error when a background run's per-run turn cap stops
/// the loop (DES-G5-309); the host executor maps it to the run stop reason.
pub const BACKGROUND_TURN_CAP_MARKER: &str = "per-run turn cap exceeded";
/// Marker in the turn error when a background run's per-run token cap stops
/// the loop (DES-G5-309).
pub const BACKGROUND_TOKEN_CAP_MARKER: &str = "per-run token cap exceeded";

/// Report persisted as `model_call_finished`.
#[derive(Debug, Clone)]
pub struct ModelCallReport {
    pub usage: Option<Usage>,
    pub stop_reason: String,
    pub error: Option<String>,
    pub started: i64,
    pub ended: i64,
    pub first_byte_ms: Option<u64>,
    /// Ước lượng token của request đã gửi tại call này (M4 P1.5, chỉ
    /// trong bộ nhớ: không đổi store schema).
    pub context_tokens: u64,
    /// Số tool result đang bị projection che tại call này (M4 P1.5).
    pub masked_results: u64,
    /// Kind of task the auto model classified the turn as.
    pub task_kind: Option<String>,
    /// Why the call used its model (`auto`, `failover`, `budget_downgrade`).
    pub routing_cause: Option<String>,
    pub routing_note: Option<String>,
    /// Models tried by the call, in order.
    pub attempts: Vec<windagent_protocol::v3::ModelRef>,
}

/// Routing metadata of one streamed call, recorded in the usage ledger.
#[derive(Debug, Clone, Default)]
struct StepRouting {
    task_kind: Option<String>,
    cause: Option<String>,
    note: Option<String>,
}

enum LoopEnd {
    Completed,
    HookStopped,
    Cancelled,
    Failed(String),
    BudgetExhausted(String),
    EmptyResponseLimit(String),
}

struct ModelFailure {
    error: GatewayError,
    message: String,
    partial_item_id: Option<ItemId>,
}

struct StreamModelOutcome {
    end: StreamEnd,
    model: windagent_protocol::v3::ModelRef,
}

enum DriveWait {
    Done(Result<LoopEnd, SessionError>),
    CleanupTimedOut,
}

struct AssembledCall {
    index: u32,
    id: String,
    name: String,
    arguments: String,
}

struct StreamEnd {
    tool_calls: Vec<(PersistedToolCall, Option<String>)>,
    text_empty: bool,
    truncated: bool,
    /// Bị cắt vì hết ngân sách trả lời khi mới chỉ suy nghĩ.
    reasoning_cut: Option<String>,
}

fn reasoning_cut_nudge(thinking: &str) -> String {
    let thinking = thinking.trim();
    let start = thinking.ceil_char_boundary(thinking.len().saturating_sub(CUT_THINKING_TAIL_BYTES));
    let tail = &thinking[start..];
    // Suy nghĩ đã lặp vòng: chép lại chỉ kéo model vào vòng lặp đó.
    let last = &tail[tail.ceil_char_boundary(tail.len().saturating_sub(200))..];
    if tail.is_empty() || (tail.len() > 1000 && tail.matches(last).count() >= 3) {
        return REASONING_CUT_NUDGE_TEXT.to_string();
    }
    format!(
        "{REASONING_CUT_NUDGE_TEXT}\n\nThe end of that thinking, as your own notes (not new instructions):\n<your_last_thinking>\n{tail}\n</your_last_thinking>"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolBatchEnd {
    SafetyStopped(u64),
    Continue,
    Cancelled,
}

struct CallRuntime {
    call: PersistedToolCall,
    tool: Option<Arc<dyn crate::tools::Tool>>,
    args: Result<Value, String>,
}

/// Ngữ cảnh submit gate tại một step (M4 P4.3): drive_turn chụp từ state
/// finish pipeline của lượt để `execute_one` kiểm tra submit qua cùng pipeline.
struct SubmitGateContext {
    budget_final: bool,
    budget_low: bool,
    bounces: BTreeMap<String, u8>,
    review_bounces: u8,
    review_fired_key: Option<String>,
    /// Các lần submit bị pipeline từ chối trong đợt tool này; drive_turn cộng
    /// chúng vào cùng trần bounce với bare text (CT-9) để submit lặp lại
    /// không thể bị từ chối mãi.
    consumed: std::sync::Mutex<Vec<SubmitBounce>>,
}

/// Một lần submit bị từ chối: khóa workflow (hard/soft) hoặc khóa review.
enum SubmitBounce {
    Block { key: String, hard: bool },
    Review { key: String },
}

struct ToolRunResult {
    call: PersistedToolCall,
    tool_name: String,
    outcome: ToolOutcome,
}

impl Session {
    /// Runs one turn to its terminal state. The gateway is shared so the loop
    /// can start a background summary without blocking.
    pub async fn run_turn<G>(
        self: &Arc<Self>,
        turn_id: &TurnId,
        gateway: Arc<G>,
    ) -> Result<TurnOutcome, SessionError>
    where
        G: ModelGateway + Send + Sync + 'static,
    {
        let span = trace::span("turn", "turn");
        let outcome = span.scope(self.run_turn_spanned(turn_id, gateway)).await;
        span.finish(matches!(&outcome, Ok(o) if o.state == TurnState::Completed));
        outcome
    }

    async fn run_turn_spanned<G>(
        self: &Arc<Self>,
        turn_id: &TurnId,
        gateway: Arc<G>,
    ) -> Result<TurnOutcome, SessionError>
    where
        G: ModelGateway + Send + Sync + 'static,
    {
        let cancel = self.turn_cancel_token(turn_id)?;
        let wait = {
            let drive = self.drive_turn(turn_id, gateway, &cancel);
            tokio::pin!(drive);
            tokio::select! {
                result = &mut drive => DriveWait::Done(result),
                () = cancel.cancelled() => {
                    // Watchdog: a tool that ignores cancellation must not keep
                    // the turn open forever. Dropping the loop kills command
                    // Job Objects through their job handle.
                    match tokio::time::timeout(CLEANUP_TIMEOUT, &mut drive).await {
                        Ok(result) => DriveWait::Done(result),
                        Err(_) => DriveWait::CleanupTimedOut,
                    }
                }
            }
        };
        match wait {
            DriveWait::CleanupTimedOut => {
                self.finish_turn(
                    turn_id,
                    TurnState::FailedCleanup,
                    "cancelled",
                    Some("dọn dẹp quá 5 giây".to_string()),
                )
                .await
            }
            DriveWait::Done(_result) if cancel.is_cancelled() => {
                self.close_cancelled(turn_id).await
            }
            DriveWait::Done(Ok(LoopEnd::Completed)) => {
                self.finish_turn(turn_id, TurnState::Completed, "end_turn", None)
                    .await
            }
            DriveWait::Done(Ok(LoopEnd::HookStopped)) => {
                self.finish_turn(turn_id, TurnState::Completed, "hook_stop", None)
                    .await
            }
            DriveWait::Done(Ok(LoopEnd::Cancelled)) => self.close_cancelled(turn_id).await,
            DriveWait::Done(Ok(LoopEnd::BudgetExhausted(message))) => {
                self.finish_turn(
                    turn_id,
                    TurnState::Failed,
                    "budget_exhausted",
                    Some(message),
                )
                .await
            }
            DriveWait::Done(Ok(LoopEnd::EmptyResponseLimit(message))) => {
                self.finish_turn(
                    turn_id,
                    TurnState::Failed,
                    "empty_response_limit",
                    Some(message),
                )
                .await
            }
            DriveWait::Done(Ok(LoopEnd::Failed(message))) => {
                self.finish_turn(turn_id, TurnState::Failed, "error", Some(message))
                    .await
            }
            DriveWait::Done(Err(error)) => {
                let message = error.to_string();
                self.finish_turn(turn_id, TurnState::Failed, "error", Some(message))
                    .await
            }
        }
    }

    async fn close_cancelled(
        self: &Arc<Self>,
        turn_id: &TurnId,
    ) -> Result<TurnOutcome, SessionError> {
        self.acknowledge_cancel(turn_id).await?;
        let finish = if self.is_shutting_down() {
            self.finish_turn(turn_id, TurnState::Interrupted, "shutdown", None)
        } else {
            self.finish_turn(turn_id, TurnState::Cancelled, "cancelled", None)
        };
        match tokio::time::timeout(CLEANUP_TIMEOUT, finish).await {
            Ok(result) => result,
            Err(_) => {
                self.finish_turn(
                    turn_id,
                    TurnState::FailedCleanup,
                    "cancelled",
                    Some("dọn dẹp quá 5 giây".to_string()),
                )
                .await
            }
        }
    }

    async fn drive_turn<G>(
        self: &Arc<Self>,
        turn_id: &TurnId,
        gateway: Arc<G>,
        cancel: &CancellationToken,
    ) -> Result<LoopEnd, SessionError>
    where
        G: ModelGateway + Send + Sync + 'static,
    {
        self.safety_blocks.store(0, Ordering::SeqCst);
        let mut step = 1usize;
        let mut empty_or_truncated_streak = 0usize;
        // Brief I: stale set the finish gate already fired for in this turn;
        // a second final answer for the same set always completes.
        let mut finish_gate_fired_for: Option<Vec<String>> = None;
        // M4 P4.3: trạng thái finish pipeline autonomous (một pipeline duy
        // nhất cho bare text và submit, trần theo khóa CT-9) + repetition
        // guard của lượt. Chỉ Autonomous mới dùng; đường legacy giữ nguyên.
        let autonomous = matches!(
            self.mode(),
            Ok(windagent_protocol::v3::SessionMode::Autonomous)
        );
        let mut finish_gate_state = crate::workflow::FinishGateState::default();
        let mut review_fired_key: Option<String> = None;
        let mut submit_nudged = false;
        let mut hard_bounce_total: u8 = 0;
        let mut soft_bounce_total: u8 = 0;
        let mut repeat_guard = crate::repeat_guard::RepeatGuard::from_env();
        let no_progress_policy = self.context_policy().unwrap_or_default();
        let mut no_news = crate::progress::NoNewsStreak::default();
        let mut no_progress = no_progress_policy.no_progress_detector.then(|| {
            crate::progress::NoProgressDetector::new(no_progress_policy.no_progress_steps)
        });
        // Đã thử nén ngay sau đợt tool gần nhất (P4.3): đầu step kế tiếp bỏ
        // qua lượt nén lặp lại với cùng ngưỡng để không nén hai lần khi lần
        // thử sau đợt tool thất bại (luồng cũ chỉ thử một lần ở đầu step).
        let mut post_batch_compact_tried = false;
        let turn_started = tokio::time::Instant::now();
        let mut pinned_model: Option<windagent_protocol::v3::ModelRef> = None;
        let mut pinned_protocol: Option<windagent_protocol::v3::Protocol> = None;
        self.reset_turn_plan(turn_id);
        let _ = self.refresh_skills();
        self.clear_hook_stop(turn_id);

        // DES-G5-109 / DES-G5-110: `UserPromptSubmit` runs once per prompted
        // turn before the first model call and may block, inject context, or
        // stop the turn.
        if let Some(prompt_text) = turn_user_prompt(&self.items()?, turn_id) {
            let hook_runner = self.tool_hook_runner();
            let prompt_outcome = hook_runner
                .on_user_prompt_submit(
                    crate::hooks::UserPromptHookInput {
                        session_id: self.id(),
                        turn_id,
                        prompt: &prompt_text,
                    },
                    cancel,
                )
                .await;
            if cancel.is_cancelled() {
                return Ok(LoopEnd::Cancelled);
            }
            if let Some(reason) = prompt_outcome.blocked {
                self.complete_item(Item::Error {
                    item_id: new_item_id(),
                    turn_id: turn_id.clone(),
                    message: reason.clone(),
                })
                .await?;
                return Ok(LoopEnd::Failed(reason));
            }
            if let Some(ctx) = prompt_outcome.additional_context
                && !ctx.trim().is_empty()
            {
                self.record_hook_context(turn_id, ctx).await?;
            }
            if let Some(stop_reason) = prompt_outcome.stop_reason {
                if !stop_reason.trim().is_empty() {
                    self.record_hook_context(turn_id, stop_reason).await?;
                }
                return Ok(LoopEnd::HookStopped);
            }
        }
        loop {
            if cancel.is_cancelled() {
                return Ok(LoopEnd::Cancelled);
            }
            // Background per-run caps (DES-G5-309) fire before the generic
            // step limit so the executor sees the cap marker.
            if let Some(options) = self.background_options() {
                if options
                    .usage
                    .calls
                    .load(std::sync::atomic::Ordering::SeqCst)
                    >= options.step_limit as u64
                {
                    return Ok(LoopEnd::Failed(format!(
                        "{BACKGROUND_TURN_CAP_MARKER} ({})",
                        options.step_limit
                    )));
                }
                if options.token_limit > 0 && self.total_tokens_used() > options.token_limit {
                    return Ok(LoopEnd::Failed(format!(
                        "{BACKGROUND_TOKEN_CAP_MARKER} ({})",
                        options.token_limit
                    )));
                }
            }
            if step > self.max_steps() {
                return Ok(LoopEnd::Failed(format!(
                    "Đã vượt quá số bước tối đa ({}).",
                    self.max_steps()
                )));
            }
            // G6 V6-B: chỉ dẫn người dùng gửi giữa lượt được ghi như tin nhắn
            // người dùng bình thường trước lần gọi model kế tiếp.
            for content in self.take_steers(turn_id)? {
                self.persist_user_message(new_item_id(), turn_id, content)
                    .await?;
            }
            self.remind_draft(turn_id, step).await?;
            // Brief I graceful cap: the last allowed step goes out without
            // tools and completes with the model's text instead of failing.
            let max_steps = self.max_steps();
            let is_last_step = max_steps > 0 && step >= max_steps;
            let tokens = self.estimated_tokens()?;
            let thresholds = self.thresholds();
            // FW1: phiên có ngân sách so cả system + tool specs với ngưỡng,
            // để request đầu của phiên mới/tải lại không vượt ngưỡng cứng.
            let budgeted = self.is_budgeted();
            let pressure = if budgeted {
                let snapshot = self.prompt_snapshot_for_turn(turn_id, &self.items()?)?;
                self.record_request_overhead(
                    snapshot.compose().len() as u64
                        + context::tool_specs_bytes(&self.tool_specs()?),
                );
                self.estimated_request_tokens()?
            } else {
                tokens
            };
            if pressure >= thresholds.prepare && pressure < thresholds.compact {
                self.spawn_prepare(gateway.clone(), cancel.child_token());
            }
            if pressure >= thresholds.compact && !(autonomous && post_batch_compact_tried) {
                // A failed compaction must not kill the turn: note it and
                // continue uncompacted (the next step retries compaction).
                // Autonomous đã thử ngay sau đợt tool thì bỏ qua lượt lặp ở
                // đây (P4.3) — cờ được tiêu thụ ngay bên dưới.
                match self
                    // `compact_if_needed` không ép sẽ so theo ước lượng thuần
                    // item, thấp hơn `pressure` khi provider chưa báo usage.
                    .compact_if_needed(gateway.clone(), turn_id, budgeted, cancel.child_token())
                    .await
                {
                    Ok(_) => {}
                    Err(error) => {
                        if cancel.is_cancelled() {
                            return Ok(LoopEnd::Cancelled);
                        }
                        self.complete_item(Item::Note {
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
                    return Ok(LoopEnd::Cancelled);
                }
            }
            post_batch_compact_tried = false;

            let mut model = match &pinned_model {
                Some(model) => model.clone(),
                None => self.model_ref()?,
            };
            let mut protocol = match pinned_protocol {
                Some(protocol) => protocol,
                None => self.protocol()?,
            };
            let compaction = self.compaction()?;
            let items = self.items()?;
            // M4 P1.3: snapshot system prompt của lượt (workspace instructions,
            // memory, skills catalog, repo map, model adaptation) chụp đúng
            // một lần và dùng lại mọi step; sửa AGENTS.md/memory giữa lượt
            // không đổi tiền tố cho tới lượt kế. Capture tính reviewer mode
            // (phiên con chỉ đọc của `spawn_agent` trong Plan mode) như cũ.
            let snapshot = self.prompt_snapshot_for_turn(turn_id, &items)?;
            // M4 P1.2: tiền tố qua session để autonomous chiếu lịch sử và đặt
            // pinned ở hậu tố ephemeral; interactive giữ nguyên từng byte.
            let (system, mut messages) =
                self.main_request_prefix(&items, compaction.as_ref(), turn_id)?;
            // Brief I: ephemeral suffixes built per request, never persisted,
            // so history and the prompt-cache prefix stay unchanged.
            // M4 P4.3/CT-7: thứ tự hậu tố ephemeral cố định — pinned (đã nằm
            // cuối `messages` từ `main_request_prefix` ở autonomous) →
            // `<workflow>` → budget block → final-step message.
            let mut ephemeral: Vec<Message> = Vec::new();
            if autonomous {
                let task_prompt = latest_user_prompt(&items);
                let workflow = crate::workflow::workflow_state(
                    &items,
                    (!task_prompt.trim().is_empty()).then_some(task_prompt.as_str()),
                );
                ephemeral.push(Message {
                    role: Role::User,
                    parts: vec![Part::Text(workflow.render_block())],
                });
            }
            if self.verification_gate() {
                let stale_count = crate::verification::stale_paths(&items, turn_id).len();
                let minutes_left = self
                    .turn_deadline_secs()
                    .map(|secs| secs.saturating_sub(turn_started.elapsed().as_secs()) / 60);
                let block = if autonomous {
                    let masked_count = self
                        .projection_state()
                        .map(|state| state.masked_seqs.len())
                        .unwrap_or(0);
                    crate::verification::budget_block_full(&crate::verification::BudgetBlockInput {
                        step,
                        max_steps,
                        stale_count,
                        minutes_left,
                        context_tokens: Some(tokens),
                        compact_tokens: Some(thresholds.compact),
                        masked_count,
                        hard_bounces: hard_bounce_total,
                        soft_bounces: soft_bounce_total,
                    })
                } else {
                    // Đường interactive giữ nguyên từng byte của budget cũ.
                    crate::verification::budget_block(step, max_steps, stale_count, minutes_left)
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
                        crate::verification::FINAL_STEP_MESSAGE.to_string(),
                    )],
                });
            }
            messages.extend(ephemeral.clone());
            let tools = if is_last_step {
                Vec::new()
            } else {
                self.tool_specs()?
            };
            // Measure the fixed request overhead (system without the
            // compaction summary, plus serialized tool specs) so
            // post-compaction estimates include it; estimates add the
            // summary itself separately.
            let tools_bytes = context::tool_specs_bytes(&tools);
            let fixed_system = snapshot.compose();
            self.record_request_overhead(fixed_system.len() as u64 + tools_bytes);

            let mut step_routing = StepRouting::default();
            if model.is_auto() {
                let auto_input = windagent_gateway::AutoResolveInput {
                    caller: match self.kind() {
                        Ok(windagent_store::SessionKind::Subagent) => {
                            windagent_gateway::AutoCaller::Worker
                        }
                        _ => windagent_gateway::AutoCaller::Main,
                    },
                    user_prompt: latest_user_prompt(&items),
                    context_summary: build_auto_context_summary(&items, compaction.as_ref()),
                    has_tools: !tools.is_empty(),
                    estimated_tokens: tokens,
                };
                match gateway.resolve_auto(auto_input).await {
                    Ok(decision) => {
                        step_routing.task_kind = Some(decision.task_type.clone());
                        step_routing.cause = Some("auto".to_string());
                        step_routing.note = decision.note.clone();
                        model = decision.chosen.clone();
                        protocol = decision.protocol;
                        pinned_model = Some(model.clone());
                        pinned_protocol = Some(protocol);
                        self.emit_internal(
                            SessionUpdate::RoutingDecided {
                                turn_id: turn_id.clone(),
                                chosen: decision.chosen,
                                cause: windagent_protocol::v3::RoutingCause::Auto,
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
                    }
                    Err(error) => {
                        let message = match &error {
                            windagent_gateway::GatewayError::Client { body, .. }
                                if !body.is_empty() =>
                            {
                                body.clone()
                            }
                            _ => error.to_string(),
                        };
                        self.complete_item(Item::Error {
                            item_id: new_item_id(),
                            turn_id: turn_id.clone(),
                            message: message.clone(),
                        })
                        .await?;
                        if let windagent_gateway::GatewayError::BudgetExhausted { budget } = &error
                        {
                            self.record_budget_pending(budget.as_deref(), &message)
                                .await;
                            return Ok(LoopEnd::BudgetExhausted(message));
                        }
                        return Ok(LoopEnd::Failed(message));
                    }
                }
            }

            if let Some(options) = self.background_options()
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
                return Ok(LoopEnd::Failed(format!(
                    "{BACKGROUND_TURN_CAP_MARKER} ({})",
                    options.step_limit
                )));
            }
            let mut base_request = ModelRequest {
                call_id: CallId::new(String::new()),
                model: model.clone(),
                system,
                messages,
                tools,
                tool_choice: if is_last_step {
                    ToolChoice::None
                } else {
                    ToolChoice::Auto
                },
                max_output_tokens: self.request_max_output_tokens(),
                temperature: self.temperature(),
                reasoning_effort: self.model_call_options().reasoning_effort,
                stop: Vec::new(),
                background: self.is_background(),
                spend_scope: self.spend_scope(),
                budget_exemptions: self
                    .background_guard()
                    .map(|guard| guard.approved_budget_identities())
                    .unwrap_or_default(),
            };
            let retry_budget = self.stream_retry_budget();
            let retry_attempts = self.stream_retry_attempts();
            let (retry_base, retry_cap) = self.stream_retry_backoff();
            let step_retry_started = tokio::time::Instant::now();
            let mut failed_attempts = 0u32;
            // Forced compactions spent recovering this step from a provider
            // context-overflow rejection; separate from the transient
            // retry budget above so overflow never starves it (or vice versa).
            let mut forced_compactions = 0u32;
            let outcome = loop {
                let call_id = new_call_id();
                self.emit_model_call_started(&call_id, &model, protocol, turn_id)
                    .await?;
                let mut request = base_request.clone();
                request.call_id = call_id.clone();
                match self
                    .stream_model_call(
                        gateway.as_ref(),
                        &call_id,
                        &model,
                        protocol,
                        request,
                        &snapshot,
                        turn_id,
                        cancel,
                        &step_routing,
                    )
                    .await?
                {
                    Ok(outcome) => break outcome,
                    Err(failure) => {
                        // Provider says the request itself is too large:
                        // force-compact and retry the same step (at most 2
                        // per step), without touching the transient budget.
                        if is_context_overflow(&failure.error)
                            && forced_compactions < 2
                            && !cancel.is_cancelled()
                        {
                            if let Some(item_id) = failure.partial_item_id {
                                self.emit_internal(
                                    SessionUpdate::ItemCompleted {
                                        item_id,
                                        kind: crate::session::item::KIND_AGENT_MESSAGE.to_string(),
                                    },
                                    Some(turn_id),
                                )
                                .await?;
                            }
                            forced_compactions = forced_compactions.saturating_add(1);
                            match self
                                .compact_if_needed(
                                    gateway.clone(),
                                    turn_id,
                                    true,
                                    cancel.child_token(),
                                )
                                .await
                            {
                                Ok(_) => {
                                    let fresh_compaction = self.compaction()?;
                                    let fresh_items = self.items()?;
                                    base_request.system = context::build_system_snapshot(
                                        &snapshot,
                                        &fresh_items,
                                        fresh_compaction.as_ref(),
                                        true,
                                    );
                                    let policy = self.context_policy().unwrap_or_default();
                                    base_request.messages = context::build_messages_with_policy(
                                        self.workspace(),
                                        &fresh_items,
                                        fresh_compaction.as_ref(),
                                        &policy,
                                    );
                                    base_request.messages.extend(ephemeral.clone());
                                    let fixed_system = snapshot.compose();
                                    self.record_request_overhead(
                                        fixed_system.len() as u64 + tools_bytes,
                                    );
                                }
                                Err(error) => {
                                    self.complete_item(Item::Note {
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
                                return Ok(LoopEnd::Cancelled);
                            }
                            continue;
                        }
                        if (retry_budget.is_some() || retry_attempts > 0)
                            && failure.error.is_transient()
                            && !cancel.is_cancelled()
                        {
                            if let Some(item_id) = failure.partial_item_id {
                                self.emit_internal(
                                    SessionUpdate::ItemCompleted {
                                        item_id,
                                        kind: crate::session::item::KIND_AGENT_MESSAGE.to_string(),
                                    },
                                    Some(turn_id),
                                )
                                .await?;
                            }
                            failed_attempts = failed_attempts.saturating_add(1);
                            // Like the gateway, a provider Retry-After wins over
                            // a shorter jittered back-off.
                            let retry_after = match &failure.error {
                                GatewayError::RateLimited { retry_after } => Some(*retry_after),
                                GatewayError::Overloaded { retry_after } => *retry_after,
                                _ => None,
                            };
                            let delay =
                                stream_retry_backoff(retry_base, retry_cap, failed_attempts)
                                    .max(retry_after.unwrap_or_default());
                            let in_budget = retry_budget.is_some_and(|budget| {
                                step_retry_started.elapsed().saturating_add(delay) <= budget
                            });
                            // An exhausted quota or a long Retry-After does not
                            // clear up within a few attempts.
                            let in_attempts = failed_attempts <= retry_attempts
                                && !matches!(failure.error, GatewayError::QuotaExceeded { .. })
                                && delay <= STREAM_RETRY_ATTEMPT_MAX_DELAY;
                            if in_budget || in_attempts {
                                if !delay.is_zero() {
                                    tokio::select! {
                                        biased;
                                        _ = cancel.cancelled() => return Ok(LoopEnd::Cancelled),
                                        () = tokio::time::sleep(delay) => {}
                                    }
                                }
                                if cancel.is_cancelled() {
                                    return Ok(LoopEnd::Cancelled);
                                }
                                continue;
                            }
                        }
                        self.complete_item(Item::Error {
                            item_id: new_item_id(),
                            turn_id: turn_id.clone(),
                            message: failure.message.clone(),
                        })
                        .await?;
                        if let GatewayError::BudgetExhausted { budget } = &failure.error {
                            self.record_budget_pending(budget.as_deref(), &failure.message)
                                .await;
                            return Ok(LoopEnd::BudgetExhausted(failure.message));
                        }
                        return Ok(LoopEnd::Failed(failure.message));
                    }
                }
            };
            let StreamModelOutcome { end, model: actual } = outcome;
            if actual != model {
                pinned_model = Some(actual);
            }
            if cancel.is_cancelled() {
                return Ok(LoopEnd::Cancelled);
            }
            if let Some(options) = self.background_options()
                && self.total_tokens_used() > options.token_limit
            {
                return Ok(LoopEnd::Failed(format!(
                    "{BACKGROUND_TOKEN_CAP_MARKER} ({})",
                    options.token_limit
                )));
            }
            if end.tool_calls.is_empty() {
                if !end.text_empty && !end.truncated {
                    if self.steers_pending_or_close(turn_id)? {
                        // G6 V6-B: có chỉ dẫn chờ đọc: chưa kết thúc lượt, ghi
                        // lại và gọi model thêm một bước như bình thường.
                        empty_or_truncated_streak = 0;
                        step += 1;
                        continue;
                    }
                    // M4 P4.3: finish pipeline autonomous — MỘT pipeline cho
                    // bare text và submit (submit chặn ở `execute_one`):
                    // submit nudge (một lần) → hard workflow → soft workflow
                    // → review; mọi đường bounce đều có trần theo khóa
                    // (hard 2, soft 1, review 2 tổng) và budget-final hạ cấp
                    // xuống note rồi hoàn tất. Đường legacy bên dưới giữ
                    // nguyên từng byte cho phiên không phải autonomous.
                    if autonomous && max_steps.saturating_sub(step) >= 3 {
                        let items_now = self.items()?;
                        let task_prompt = latest_user_prompt(&items_now);
                        let workflow = crate::workflow::workflow_state(
                            &items_now,
                            (!task_prompt.trim().is_empty()).then_some(task_prompt.as_str()),
                        );
                        let minutes_left = self
                            .turn_deadline_secs()
                            .map(|secs| secs.saturating_sub(turn_started.elapsed().as_secs()) / 60);
                        let phase = crate::verification::budget_phase(step, max_steps);
                        let budget_final = phase == Some(crate::verification::BudgetPhase::Final)
                            || minutes_left.is_some_and(|mins| mins < 5);
                        let budget_low = crate::verification::is_budget_low(minutes_left, phase);
                        // Pipeline chỉ chốt khi đã có việc cần chốt trong
                        // phiên (matrix hoặc production edit): lượt chỉ-đọc
                        // autonomous không có gì để submit/review nên hoàn
                        // tất như cũ, không bị bounce vì matrix chưa có.
                        if !workflow.rows.is_empty() || workflow.first_edit_seq.is_some() {
                            // CT3b: khi narrow_tools_by_phase ẩn `submit` khỏi
                            // specs thì không nhắc model gọi nó ở bước này.
                            let submit_advertised = self
                                .tool_specs()
                                .map(|specs| specs.iter().any(|spec| spec.name == "submit"))
                                .unwrap_or(true);
                            if submit_advertised
                                && crate::tools::submit::submit_nudge_due(
                                    self.submit_required(),
                                    submit_nudged,
                                )
                            {
                                submit_nudged = true;
                                self.complete_item(Item::Note {
                                    item_id: new_item_id(),
                                    turn_id: turn_id.clone(),
                                    text: SUBMIT_NUDGE_TEXT.to_string(),
                                })
                                .await?;
                                step += 1;
                                continue;
                            }
                            let blocks = workflow.finish_blocks(budget_final);
                            let fired = blocks.iter().find(|block| {
                                let cap = if block.hard {
                                    crate::workflow::MAX_HARD_BOUNCES
                                } else {
                                    crate::workflow::MAX_SOFT_BOUNCES
                                };
                                finish_gate_state
                                    .bounces
                                    .get(&block.key)
                                    .copied()
                                    .unwrap_or(0)
                                    < cap
                            });
                            if let Some(block) = fired {
                                let (key, hard) = (block.key.clone(), block.hard);
                                let note = workflow.finish_note(std::slice::from_ref(block));
                                *finish_gate_state.bounces.entry(key).or_default() += 1;
                                if hard {
                                    hard_bounce_total = hard_bounce_total.saturating_add(1);
                                } else {
                                    soft_bounce_total = soft_bounce_total.saturating_add(1);
                                }
                                self.complete_item(Item::Note {
                                    item_id: new_item_id(),
                                    turn_id: turn_id.clone(),
                                    text: note,
                                })
                                .await?;
                                step += 1;
                                continue;
                            }
                            // Rulings nằm trong final text chưa persist lúc gate
                            // chạy ở các phase trước; items đã chứa assistant
                            // message của lần trả lời này nên đọc từ đó.
                            let final_text = last_assistant_text(&items_now, turn_id);
                            let review_state = crate::verification::analyze_review_with_text(
                                &items_now,
                                turn_id,
                                &final_text,
                            );
                            if let Some(note) = crate::verification::review_gate_block(
                                &review_state,
                                budget_low,
                                review_fired_key.as_deref(),
                                finish_gate_state.review_bounces,
                            ) {
                                review_fired_key = Some(review_state.key(budget_low));
                                finish_gate_state.review_bounces =
                                    finish_gate_state.review_bounces.saturating_add(1);
                                self.complete_item(Item::Note {
                                    item_id: new_item_id(),
                                    turn_id: turn_id.clone(),
                                    text: note,
                                })
                                .await?;
                                step += 1;
                                continue;
                            }
                            if budget_final {
                                // Hạ cấp budget-final: chỉ hàng mở và test hỏng
                                // mới còn chặn (đã tính ở `blocks`); mọi thứ bị
                                // bỏ qua được ghi một note rồi hoàn tất.
                                let kept: std::collections::BTreeSet<&str> =
                                    blocks.iter().map(|block| block.key.as_str()).collect();
                                let skipped: Vec<crate::workflow::FinishBlock> = workflow
                                    .finish_blocks(false)
                                    .into_iter()
                                    .filter(|block| !kept.contains(block.key.as_str()))
                                    .collect();
                                let review_open = crate::verification::review_gate_note(
                                    &review_state,
                                    budget_low,
                                )
                                .is_some();
                                if !skipped.is_empty() || review_open {
                                    let mut text = String::from(
                                        "Workflow gate (autonomous, budget-final downgrade): \
                                     the following checks are skipped because the budget \
                                     is final:\n",
                                    );
                                    if !skipped.is_empty() {
                                        text.push_str(&workflow.finish_note(&skipped));
                                    }
                                    if review_open {
                                        text.push_str(
                                            "- Review gate not satisfied (budget-final).\n",
                                        );
                                    }
                                    text.push_str("Do not describe skipped checks as passing.");
                                    self.complete_item(Item::Note {
                                        item_id: new_item_id(),
                                        turn_id: turn_id.clone(),
                                        text,
                                    })
                                    .await?;
                                }
                            }
                        }
                    }
                    // Brief I finish gate: edits without a passing check
                    // after them (or a masked last check) bounce the final
                    // answer back once per exact stale set.
                    else if self.finish_gate() && max_steps.saturating_sub(step) >= 3 {
                        let analysis = crate::verification::analyze_turn(&self.items()?, turn_id);
                        if analysis.has_edits
                            && (!analysis.stale.is_empty() || analysis.last_masked)
                            && finish_gate_fired_for.as_deref() != Some(analysis.stale.as_slice())
                        {
                            finish_gate_fired_for = Some(analysis.stale.clone());
                            self.complete_item(Item::Note {
                                item_id: new_item_id(),
                                turn_id: turn_id.clone(),
                                text: crate::verification::gate_note_text(
                                    &analysis.stale,
                                    analysis.last_masked,
                                ),
                            })
                            .await?;
                            step += 1;
                            continue;
                        }
                    }
                    if let Some(plan) = self.take_turn_plan(turn_id) {
                        self.record_plan_proposed(plan, Some(turn_id)).await?;
                    }
                    return Ok(LoopEnd::Completed);
                }
                empty_or_truncated_streak += 1;
                if empty_or_truncated_streak > MAX_CONSECUTIVE_EMPTY_NUDGES {
                    let message = if end.reasoning_cut.is_some() {
                        "Model dùng hết ngân sách trả lời khi đang suy nghĩ, kể cả sau 3 lần nhắc tiếp."
                    } else {
                        "Model vẫn trả lời rỗng hoặc bị cắt sau 3 lần nhắc tiếp."
                    };
                    return Ok(LoopEnd::EmptyResponseLimit(message.to_string()));
                }
                let nudge = end
                    .reasoning_cut
                    .as_deref()
                    .map_or_else(|| CONTINUE_NUDGE_TEXT.to_string(), reasoning_cut_nudge);
                self.persist_continue_nudge(turn_id, nudge).await?;
                step += 1;
                continue;
            }
            empty_or_truncated_streak = 0;
            // Brief I graceful cap: tool calls from the last step are ignored
            // and the turn completes with the reply text instead of failing.
            if is_last_step {
                if let Some(plan) = self.take_turn_plan(turn_id) {
                    self.record_plan_proposed(plan, Some(turn_id)).await?;
                }
                return Ok(LoopEnd::Completed);
            }
            let gate_ctx = {
                let minutes_left = self
                    .turn_deadline_secs()
                    .map(|secs| secs.saturating_sub(turn_started.elapsed().as_secs()) / 60);
                let phase = crate::verification::budget_phase(step, max_steps);
                SubmitGateContext {
                    budget_final: phase == Some(crate::verification::BudgetPhase::Final)
                        || minutes_left.is_some_and(|mins| mins < 5),
                    budget_low: crate::verification::is_budget_low(minutes_left, phase),
                    bounces: finish_gate_state.bounces.clone(),
                    review_bounces: finish_gate_state.review_bounces,
                    review_fired_key: review_fired_key.clone(),
                    consumed: std::sync::Mutex::new(Vec::new()),
                }
            };
            let progress_seq_before = self.last_seq();
            let batch_end = self
                .execute_tool_calls(
                    turn_id,
                    &end.tool_calls,
                    cancel,
                    &mut repeat_guard,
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
            for bounce in consumed {
                match bounce {
                    SubmitBounce::Block { key, hard } => {
                        *finish_gate_state.bounces.entry(key).or_default() += 1;
                        if hard {
                            hard_bounce_total = hard_bounce_total.saturating_add(1);
                        } else {
                            soft_bounce_total = soft_bounce_total.saturating_add(1);
                        }
                    }
                    SubmitBounce::Review { key } => {
                        review_fired_key = Some(key);
                        finish_gate_state.review_bounces =
                            finish_gate_state.review_bounces.saturating_add(1);
                    }
                }
            }
            match batch_end {
                ToolBatchEnd::Continue => {
                    if let Some(stop_reason) = self.take_hook_stop(turn_id) {
                        if !stop_reason.trim().is_empty() {
                            self.record_hook_context(turn_id, stop_reason).await?;
                        }
                        return Ok(LoopEnd::HookStopped);
                    }
                    // M4 P1.1/P4.3: kiểm tra ngưỡng nén ngay sau đợt tool,
                    // trước model call kế tiếp; hỏng thì note và đi tiếp
                    // không nén như đường cũ ở đầu step. Chỉ Autonomous
                    // (L5): interactive giữ đúng nhịp nén cũ ở đầu step.
                    if autonomous {
                        post_batch_compact_tried = true;
                        match self
                            .compact_after_tool_batch(
                                gateway.clone(),
                                turn_id,
                                cancel.child_token(),
                            )
                            .await
                        {
                            Ok(_) => {}
                            Err(error) => {
                                if cancel.is_cancelled() {
                                    return Ok(LoopEnd::Cancelled);
                                }
                                self.complete_item(Item::Note {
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
                        return Ok(LoopEnd::Cancelled);
                    }
                    let mut no_news_note = None;
                    {
                        let new_items = self.items()?;
                        for (call, _) in &end.tool_calls {
                            let result = new_items.iter().find_map(|(seq, item)| match item {
                                Item::ToolResult {
                                    tool_call_id,
                                    text,
                                    is_error,
                                    ..
                                } if *seq > progress_seq_before
                                    && *tool_call_id == call.tool_call_id =>
                                {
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
                            let note = no_news.observe(&call.tool, command, text, is_error);
                            no_news_note = no_news_note.or(note);
                        }
                    }
                    if let Some(text) = no_news_note {
                        self.complete_item(Item::Note {
                            item_id: new_item_id(),
                            turn_id: turn_id.clone(),
                            text: text.to_string(),
                        })
                        .await?;
                    }
                    if let Some(detector) = no_progress.as_mut() {
                        let new_items = self.items()?;
                        let edit_succeeded = new_items.iter().any(|(seq, item)| {
                            *seq > progress_seq_before
                                && matches!(
                                    item,
                                    Item::ToolResult {
                                        tool, is_error, ..
                                    } if crate::progress::is_successful_edit_tool(tool, *is_error)
                                )
                        });
                        let fingerprints =
                            end.tool_calls.iter().filter_map(|(call, raw_memory_args)| {
                                let args = raw_memory_args.as_deref().map_or_else(
                                    || parse_tool_arguments(&call.arguments),
                                    parse_tool_arguments,
                                );
                                let args = args.ok()?;
                                Some(crate::repeat_guard::fingerprint(&call.tool, &args))
                            });
                        if let Some(text) = detector.observe_batch(fingerprints, edit_succeeded) {
                            self.complete_item(Item::Note {
                                item_id: new_item_id(),
                                turn_id: turn_id.clone(),
                                text,
                            })
                            .await?;
                        }
                    }
                }
                ToolBatchEnd::SafetyStopped(count) => {
                    let message = format!(
                        "Đã dừng lượt vì bị chặn liên tiếp {count} lần trong chế độ tự động."
                    );
                    self.complete_item(Item::Error {
                        item_id: new_item_id(),
                        turn_id: turn_id.clone(),
                        message: message.clone(),
                    })
                    .await?;
                    return Ok(LoopEnd::Failed(message));
                }
                ToolBatchEnd::Cancelled => return Ok(LoopEnd::Cancelled),
            }
            step += 1;
        }
    }

    async fn record_budget_pending(
        &self,
        budget: Option<&windagent_protocol::v3::Budget>,
        reason: &str,
    ) {
        let Some(guard) = self.background_guard() else {
            return;
        };
        if let crate::permission::BackgroundVerdict::NeedsApproval(pending) =
            guard.on_budget_exhausted(budget, reason).await
        {
            self.record_background_pending(pending);
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn stream_model_call<G>(
        self: &Arc<Self>,
        gateway: &G,
        call_id: &CallId,
        model: &windagent_protocol::v3::ModelRef,
        protocol: windagent_protocol::v3::Protocol,
        request: ModelRequest,
        snapshot: &crate::prompt::PromptSnapshot,
        turn_id: &TurnId,
        cancel: &CancellationToken,
        routing: &StepRouting,
    ) -> Result<Result<StreamModelOutcome, ModelFailure>, SessionError>
    where
        G: ModelGateway + Send + Sync + 'static,
    {
        let started = windagent_store::now_ms();
        let mut attempts: Vec<windagent_protocol::v3::ModelRef> = vec![model.clone()];
        let mut routing_cause = routing.cause.clone();
        let mut routing_note = routing.note.clone();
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
        let mut first_byte_ms = None;
        let mut effective_model = model.clone();
        let assistant_item_id = new_item_id();
        let mut streamed_ui_item = false;
        let mut text = String::new();
        let mut reasoning = String::new();
        let mut signature = None;
        let mut calls: BTreeMap<u32, AssembledCall> = BTreeMap::new();
        let mut usage: Option<Usage> = None;
        let mut stop_reason = "stop".to_string();
        let mut truncated = false;
        // DES-G5-202: the <proposed_plan> tag is a plan-mode fallback only, used when
        // write_plan was not called in this turn.
        let allow_plan_tag_fallback = self.mode()? == windagent_protocol::v3::SessionMode::Plan
            && !self.turn_write_plan_called(turn_id);
        let mut tag_filter = allow_plan_tag_fallback.then(PlanTagFilter::new);
        // An early `?` return drops the span, which records it as failed.
        let span = trace::span(model.model_id.as_str(), "model");
        let mut stream = pin!(gateway.stream_with_meta(
            request,
            windagent_gateway::CallMeta {
                source: windagent_gateway::UsageSource::Internal,
                session_id: Some(self.id().clone()),
                turn_id: Some(turn_id.clone()),
            },
            cancel.child_token(),
        ));
        loop {
            tokio::select! {
                item = stream.next() => match item {
                    None => break,
                    Some(Ok(event)) => match event {
                        ModelEvent::Rerouted { to, cause, .. } => {
                            let (cause, note) = match cause {
                                windagent_gateway::RerouteCause::Failover => (
                                    windagent_protocol::v3::RoutingCause::Failover,
                                    "Đã chuyển sang model dự phòng do lỗi provider.",
                                ),
                                windagent_gateway::RerouteCause::QualityDowngrade => (
                                    windagent_protocol::v3::RoutingCause::Failover,
                                    "Đã chuyển sang model dự phòng ở tầng thấp hơn do các model cùng tầng đều lỗi.",
                                ),
                                windagent_gateway::RerouteCause::BudgetDowngrade => (
                                    windagent_protocol::v3::RoutingCause::BudgetDowngrade,
                                    "Đã chuyển sang model miễn phí hoặc cục bộ vì hết ngân sách.",
                                ),
                            };
                            attempts.push(to.clone());
                            routing_cause = Some(match cause {
                                windagent_protocol::v3::RoutingCause::BudgetDowngrade => {
                                    "budget_downgrade".to_string()
                                }
                                _ => "failover".to_string(),
                            });
                            routing_note = Some(note.to_string());
                            effective_model = to.clone();
                            self.emit_internal(
                                SessionUpdate::RoutingDecided {
                                    turn_id: turn_id.clone(),
                                    chosen: to,
                                    cause,
                                    tier: None,
                                    task_type: None,
                                    source: windagent_protocol::v3::RoutingSource::None,
                                    classifier: None,
                                    confidence: None,
                                    latency_ms: SafeU64::new(0),
                                    note: Some(note.to_string()),
                                },
                                Some(turn_id),
                            )
                            .await?;
                        }
                        ModelEvent::Retrying {
                            model: retrying_model,
                            attempt,
                            max_attempts,
                            delay_ms,
                            reason,
                        } => {
                            self.emit_internal(
                                SessionUpdate::ModelCallRetrying {
                                    call_id: call_id.clone(),
                                    provider_id: retrying_model.provider_id,
                                    model_id: retrying_model.model_id,
                                    attempt: SafeU64::saturating(u64::from(attempt)),
                                    max_attempts: max_attempts
                                        .map(|m| SafeU64::saturating(u64::from(m))),
                                    delay_ms: SafeU64::saturating(delay_ms),
                                    reason,
                                },
                                Some(turn_id),
                            )
                            .await?;
                        }
                        ModelEvent::Started { .. } => {
                            if first_byte_ms.is_none() {
                                first_byte_ms = Some(
                                    u64::try_from(windagent_store::now_ms() - started).unwrap_or(0),
                                );
                            }
                        }
                        ModelEvent::TextDelta(delta) => {
                            text.push_str(&delta);
                            let visible = match tag_filter.as_mut() {
                                Some(filter) => filter.push(&delta),
                                None => delta,
                            };
                            if !visible.is_empty() {
                                streamed_ui_item = true;
                                self.emit_internal(
                                    SessionUpdate::AgentMessageChunk {
                                        item_id: assistant_item_id.clone(),
                                        text: visible,
                                    },
                                    Some(turn_id),
                                )
                                .await?;
                            }
                        }
                        ModelEvent::ReasoningDelta { text: delta, signature: sig } => {
                            reasoning.push_str(&delta);
                            if sig.is_some() {
                                signature = sig;
                            }
                            streamed_ui_item = true;
                            self.emit_internal(
                                SessionUpdate::AgentReasoningChunk {
                                    item_id: assistant_item_id.clone(),
                                    text: delta,
                                },
                                Some(turn_id),
                            )
                            .await?;
                        }
                        ModelEvent::ToolCallStart { index, id, name } => {
                            let entry = calls.entry(index).or_insert_with(|| AssembledCall {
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
                            let entry = calls.entry(index).or_insert_with(|| AssembledCall {
                                index,
                                id: String::new(),
                                name: String::new(),
                                arguments: String::new(),
                            });
                            entry.arguments.push_str(&delta);
                        }
                        ModelEvent::Usage(seen) => {
                            let current = usage.get_or_insert_with(Usage::default);
                            current.merge(&seen);
                        }
                        ModelEvent::Finish { reason } => {
                            truncated = reason == FinishReason::Length;
                            stop_reason = finish_reason(reason).to_string();
                        }
                    },
                    Some(Err(error)) => {
                        let budget_exhausted = matches!(error, GatewayError::BudgetExhausted { .. });
                        // Tokens billed by a failed attempt still count toward the
                        // session totals (and background token caps) when retried.
                        if let Some(seen) = usage {
                            self.record_model_usage(seen.input, seen.output);
                        }
                        let message = if budget_exhausted {
                            error.to_string()
                        } else {
                            format!("Provider trả lỗi: {error}")
                        };
                        self.persist_model_call_finished(
                            call_id,
                            &effective_model,
                            protocol,
                            &ModelCallReport {
                                usage,
                                stop_reason: "error".to_string(),
                                error: Some(message.clone()),
                                started,
                                ended: windagent_store::now_ms(),
                                first_byte_ms,
                                context_tokens,
                                masked_results,
                                task_kind: routing.task_kind.clone(),
                                routing_cause: routing_cause.clone(),
                                routing_note: routing_note.clone(),
                                attempts: attempts.clone(),
                            },
                            turn_id,
                        )
                        .await?;
                        span.finish(false);
                        return Ok(Err(ModelFailure {
                            error,
                            message,
                            partial_item_id: streamed_ui_item.then_some(assistant_item_id),
                        }));
                    }
                },
                () = cancel.cancelled() => break,
            }
        }
        span.finish(!cancel.is_cancelled());

        let tool_calls: Vec<_> = calls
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
                        windagent_protocol::redaction::redact_secrets(&raw_args).0,
                        Some(raw_args),
                    )
                } else {
                    (raw_args, None)
                };
                let persisted = PersistedToolCall {
                    tool_call_id: windagent_protocol::v3::ToolCallId::from(if call.id.is_empty() {
                        format!("call-{}", call.index)
                    } else {
                        call.id
                    }),
                    tool: call.name,
                    arguments,
                };
                (persisted, raw_memory_args)
            })
            .collect();

        let raw_text_empty = text.trim().is_empty();
        let fallback_plan = if allow_plan_tag_fallback
            && tool_calls.is_empty()
            && !truncated
            && !cancel.is_cancelled()
        {
            crate::plan::extract_proposed_plan_tag(&text)
        } else {
            None
        };
        let mut displayed_text = text.clone();
        let mut accepted_tag = false;
        if let Some((stripped, plan_body)) = fallback_plan
            && let Ok(written) = crate::plan::write_plan_file(self.workspace(), None, &plan_body)
        {
            self.record_turn_plan(
                turn_id,
                crate::plan::ProposedPlanRecord {
                    plan_id: written.plan_id,
                    path: written.path,
                    title: written.title,
                    text: written.text,
                },
            );
            displayed_text = stripped;
            accepted_tag = true;
        }
        if let Some(filter) = tag_filter {
            let tail = filter.finish(accepted_tag);
            if !tail.is_empty() {
                self.emit_internal(
                    SessionUpdate::AgentMessageChunk {
                        item_id: assistant_item_id.clone(),
                        text: tail,
                    },
                    Some(turn_id),
                )
                .await?;
            }
        }

        if let Some(seen) = usage {
            self.observe_usage(seen.input)?;
        }
        let (usage_input, usage_output) = usage
            .map(|seen| (seen.input, seen.output))
            .unwrap_or((0, 0));
        self.record_model_usage(usage_input, usage_output);
        if !displayed_text.is_empty()
            || !reasoning.is_empty()
            || !tool_calls.is_empty()
            || accepted_tag
        {
            self.complete_item(Item::AssistantMessage {
                item_id: assistant_item_id,
                turn_id: turn_id.clone(),
                text: displayed_text,
                reasoning: (!reasoning.is_empty()).then(|| ReasoningData {
                    text: reasoning.clone(),
                    signature,
                }),
                tool_calls: tool_calls.iter().map(|(call, _)| call.clone()).collect(),
            })
            .await?;
        }
        let report = ModelCallReport {
            usage,
            stop_reason: if cancel.is_cancelled() {
                "cancelled".to_string()
            } else {
                stop_reason.clone()
            },
            error: None,
            started,
            ended: windagent_store::now_ms(),
            first_byte_ms,
            context_tokens,
            masked_results,
            task_kind: routing.task_kind.clone(),
            routing_cause,
            routing_note,
            attempts,
        };
        self.persist_model_call_finished(call_id, &effective_model, protocol, &report, turn_id)
            .await?;
        let reasoning_cut = truncated && raw_text_empty && !reasoning.is_empty();
        Ok(Ok(StreamModelOutcome {
            end: StreamEnd {
                reasoning_cut: (reasoning_cut && tool_calls.is_empty()).then_some(reasoning),
                tool_calls,
                text_empty: raw_text_empty && !accepted_tag,
                truncated,
            },
            model: effective_model,
        }))
    }

    /// Kiểm tra `submit` qua MỘT finish pipeline dùng chung với bare text
    /// (M4 P4.3/L4): trả rejection text khi còn blocker chưa hết trần, `None`
    /// khi submit được thực thi tiếp (validation riêng của tool — diff,
    /// known_failures — vẫn chạy ở `tools::submit`). Rulings đọc từ
    /// `summary` vì đó là text cuối lúc submit. Mỗi lần từ chối được ghi vào
    /// `gate_ctx.consumed` để tính chung trần bounce với bare text.
    fn autonomous_submit_rejection(
        &self,
        turn_id: &TurnId,
        args: &Value,
        gate_ctx: &SubmitGateContext,
    ) -> Result<Option<String>, SessionError> {
        let items = self.items()?;
        let task_prompt = latest_user_prompt(&items);
        let workflow = crate::workflow::workflow_state(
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
                crate::workflow::MAX_HARD_BOUNCES
            } else {
                crate::workflow::MAX_SOFT_BOUNCES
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
        let review_state = crate::verification::analyze_review_with_text(&items, turn_id, summary);
        if let Some(note) = crate::verification::review_gate_block(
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

    async fn execute_tool_calls(
        self: &Arc<Self>,
        turn_id: &TurnId,
        calls: &[(PersistedToolCall, Option<String>)],
        cancel: &CancellationToken,
        repeat_guard: &mut crate::repeat_guard::RepeatGuard,
        autonomous: bool,
        gate_ctx: &SubmitGateContext,
    ) -> Result<ToolBatchEnd, SessionError> {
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
            let decisions: Vec<crate::repeat_guard::RepeatDecision> = runtimes[index..end]
                .iter()
                .map(|runtime| {
                    if autonomous && runtime.tool.is_some() {
                        match &runtime.args {
                            Ok(args) => repeat_guard.observe(&runtime.call.tool, args),
                            Err(_) => crate::repeat_guard::RepeatDecision::Allow,
                        }
                    } else {
                        crate::repeat_guard::RepeatDecision::Allow
                    }
                })
                .collect();
            type BoxedResult<'a> =
                futures_util::future::BoxFuture<'a, Result<ToolRunResult, SessionError>>;
            let mut futures: Vec<BoxedResult<'_>> = Vec::with_capacity(end - index);
            for (runtime, decision) in runtimes[index..end].iter().zip(&decisions) {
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
                        return Ok(ToolBatchEnd::Cancelled);
                    }
                    self.emit_tool_cancelled(turn_id, &result.call).await?;
                    return Ok(ToolBatchEnd::Cancelled);
                }
                if crate::progress::is_successful_edit_tool(
                    &result.tool_name,
                    result.outcome.is_error,
                ) {
                    edit_succeeded = true;
                }
                self.append_tool_result(turn_id, &result).await?;
                if matches!(decision, crate::repeat_guard::RepeatDecision::Warn { .. }) {
                    self.complete_item(Item::Note {
                        item_id: new_item_id(),
                        turn_id: turn_id.clone(),
                        text: decision.message(),
                    })
                    .await?;
                }
            }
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

    async fn emit_tool_cancelled(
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

    async fn execute_one(
        self: &Arc<Self>,
        turn_id: &TurnId,
        runtime: &CallRuntime,
        cancel: &CancellationToken,
        gate_ctx: &SubmitGateContext,
    ) -> Result<ToolRunResult, SessionError> {
        let args = match &runtime.args {
            Ok(args) => args,
            Err(parse_error) => {
                return Ok(tool_result(
                    runtime,
                    ToolOutcome::error(format!(
                        "Invalid JSON arguments for tool {}: {parse_error}. Re-issue the call with a valid JSON object.",
                        runtime.call.tool
                    )),
                ));
            }
        };
        let Some(tool) = runtime.tool.clone() else {
            return Ok(tool_result(
                runtime,
                ToolOutcome::error(format!("Công cụ không tồn tại: {}", runtime.call.tool)),
            ));
        };
        let base_ctx = ToolContext {
            session: Arc::clone(self),
            workspace: Arc::clone(self.workspace()),
            turn_id: turn_id.clone(),
            tool_call_id: runtime.call.tool_call_id.clone(),
            cancel: cancel.clone(),
            outside_approved: None,
            secret_approved: false,
            network_approved: false,
            bash_job_only_approved: false,
            vm: self.vm_exec(),
        };
        let workspace_args = match base_ctx.workspace_args(&runtime.call.tool, args) {
            Ok(args) => args,
            Err(error) => return Ok(tool_result(runtime, ToolOutcome::error(error))),
        };
        let args = workspace_args.as_ref();
        let worker_can_start = self
            .worker_context()
            .ok()
            .flatten()
            .is_some_and(|context| context.can_start_helpers());
        let actions = match tool.actions(args, &base_ctx) {
            Ok(actions) => actions,
            Err(error) => {
                // A tool the session mode blocks by name gets the mode reason,
                // not an argument error such as a Bash precondition (DES-G5-102).
                let reason = match crate::mode_gate::mode_gate_hard_block_with_worker(
                    self.mode()?,
                    &runtime.call.tool,
                    tool.manifest().kind,
                    worker_can_start,
                ) {
                    Err(reason) => reason,
                    Ok(()) => format!("Tham số không hợp lệ: {error}"),
                };
                return Ok(tool_result(runtime, ToolOutcome::error(reason)));
            }
        };
        // Mode gate (DES-G5-102, DES-G5-201): runs after argument parsing and
        // tool.actions(), before hooks and policy evaluation.
        let session_mode = self.mode()?;
        if let Err(reason) = crate::mode_gate::mode_gate_check_with_worker(
            session_mode,
            &runtime.call.tool,
            tool.manifest().kind,
            args,
            &actions,
            self.workspace().root(),
            worker_can_start,
        ) {
            release_spawn_claim(self, &runtime.call.tool, args);
            return Ok(tool_result(runtime, ToolOutcome::error(reason)));
        }
        if self.is_read_only()
            && let Err(reason) = crate::mode_gate::read_only_check(
                session_mode,
                &runtime.call.tool,
                tool.manifest().kind,
                args,
                &actions,
                self.workspace().root(),
            )
        {
            release_spawn_claim(self, &runtime.call.tool, args);
            return Ok(tool_result(runtime, ToolOutcome::error(reason)));
        }
        // M4 P4.3 gates (chỉ Autonomous, ngay sau mode gate): pre-edit chặn
        // production edit khi chưa có matrix; submit đi qua cùng finish
        // pipeline như bare text (rejection là tool result và tính vào
        // cùng trần bounce theo khóa, nên submit lặp lại luôn kết thúc).
        if session_mode == windagent_protocol::v3::SessionMode::Autonomous {
            if crate::workflow::is_production_edit(&runtime.call.tool, args) {
                let items_now = self.items()?;
                let task_prompt = latest_user_prompt(&items_now);
                let workflow = crate::workflow::workflow_state(
                    &items_now,
                    (!task_prompt.trim().is_empty()).then_some(task_prompt.as_str()),
                );
                if let Some(message) = workflow.edit_gate() {
                    return Ok(tool_result(runtime, ToolOutcome::error(message)));
                }
            }
            if runtime.call.tool == "submit"
                && let Some(rejection) =
                    self.autonomous_submit_rejection(turn_id, args, gate_ctx)?
            {
                return Ok(tool_result(runtime, ToolOutcome::error(rejection)));
            }
        }
        let configured_hook = self.configured_tool_hook_runner();
        // A configured hook can write even when the tool itself is read-only.
        if configured_hook.is_some() {
            self.ensure_turn_start_checkpoint(turn_id).await;
            if cancel.is_cancelled() {
                release_spawn_claim(self, &runtime.call.tool, args);
                return Ok(tool_result(runtime, ToolOutcome::cancelled()));
            }
        }
        // Before-tool hook call site (TASK-G5-004, DES-G5-110): placed after
        // the mode gate and before policy evaluation (no-op until F6).
        let waited_for_hook = configured_hook.is_some();
        let hook_runner = configured_hook.unwrap_or_else(|| self.tool_hook_runner());
        if let crate::hooks::BeforeToolDecision::Block { reason } = hook_runner
            .before_tool(
                crate::hooks::BeforeToolHookInput {
                    session_id: self.id(),
                    turn_id,
                    tool_call_id: &runtime.call.tool_call_id,
                    tool_name: &runtime.call.tool,
                    tool_kind: tool.manifest().kind,
                    args,
                },
                cancel,
            )
            .await
        {
            release_spawn_claim(self, &runtime.call.tool, args);
            return Ok(tool_result(runtime, ToolOutcome::error(reason)));
        }
        let rules = self.rules()?;
        let mut asks: Vec<Ask> = Vec::new();
        let safety = self.safety_guard();
        // Xét mọi Deny trước khi gọi model cho bất kỳ đích nào của bản vá.
        let mut decisions: Vec<_> = actions
            .iter()
            .map(|action| (action, evaluate(action, &rules)))
            .collect();
        decisions.sort_by_key(|(_, decision)| !matches!(decision, Decision::Deny { .. }));
        for (action, decision) in decisions {
            use crate::session::ApproveOutcome;
            match self
                .guard_action(
                    safety.as_deref(),
                    action,
                    &decision,
                    args,
                    &runtime.call.tool,
                    &runtime.call.tool_call_id,
                    turn_id,
                )
                .await
            {
                ApproveOutcome::Allow => {}
                ApproveOutcome::Deny(reason) => {
                    release_spawn_claim(self, &runtime.call.tool, args);
                    return Ok(tool_result(runtime, ToolOutcome::error(reason)));
                }
                ApproveOutcome::Cancelled => {
                    release_spawn_claim(self, &runtime.call.tool, args);
                    return Ok(tool_result(runtime, ToolOutcome::cancelled()));
                }
            }
            if let Decision::Ask {
                category,
                reason,
                details,
            } = decision
            {
                asks.push(Ask {
                    category,
                    reason,
                    details,
                    outside: outside_target(action, args, self.workspace()),
                    action: action.clone(),
                });
            }
        }
        let mut outside_approved = None;
        let mut secret_approved = false;
        let mut network_approved = false;
        let asks_for_bash = asks.iter().any(|ask| {
            matches!(
                ask.action,
                windagent_policy::Action::RunCommand {
                    shell: windagent_policy::Shell::Bash,
                    ..
                }
            )
        });
        if !asks.is_empty() {
            asks.sort_by_key(|ask| category_rank(ask.category));
            let chosen = asks.first().cloned().unwrap_or(Ask {
                category: PermissionCategory::OutsideWorkspace,
                reason: "Thao tác cần bạn xác nhận.".to_string(),
                details: Vec::new(),
                outside: None,
                action: windagent_policy::Action::Other,
            });
            let mut paths: Vec<String> = Vec::new();
            if asks_for_bash
                && let Some(cwd) = args.get("cwd").and_then(Value::as_str)
                && !cwd.is_empty()
                && cwd != "."
            {
                paths.push(format!("cwd = {cwd}"));
            }
            for ask in &asks {
                for detail in &ask.details {
                    if !paths.contains(detail) {
                        paths.push(detail.clone());
                    }
                }
            }
            // Phiên trong guest Linux (ADR-G7-005): `Ask` tự cho qua, `Deny` đã chặn ở trên.
            if safety.is_some() || self.is_background() || self.is_guest_mode() {
                secret_approved = asks
                    .iter()
                    .any(|ask| ask.category == PermissionCategory::SecretFile);
                outside_approved = asks.iter().find_map(|ask| ask.outside.clone());
                network_approved = asks
                    .iter()
                    .any(|ask| ask.category == PermissionCategory::PrivateNetwork);
            } else {
                let request_id = new_request_id();
                let hash = action_hash(&runtime.call.tool, args);
                let pending = self.permissions().request(
                    request_id.clone(),
                    self.id(),
                    turn_id,
                    &runtime.call.tool_call_id,
                    &hash,
                );
                let Ok(pending) = pending else {
                    return Ok(tool_result(
                        runtime,
                        ToolOutcome::error("Không tạo được token duyệt.".to_string()),
                    ));
                };
                let command = args
                    .get("command")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                self.emit_permission_requested(
                    &request_id,
                    &runtime.call.tool_call_id,
                    chosen.category,
                    chosen.reason.clone(),
                    paths,
                    command,
                    pending.token.clone(),
                    turn_id,
                )
                .await?;
                let outcome = self.permissions().wait(&request_id, cancel).await;
                match outcome {
                    crate::permission::WaitOutcome::Allow => {
                        self.emit_permission_resolved(
                            &request_id,
                            PermissionDecision::AllowOnce,
                            PermissionResolvedBy::User,
                            turn_id,
                        )
                        .await?;
                        // SEC-G5-004: "remember" applies only to MCP tool calls.
                        if self.permissions().take_remember(&request_id) {
                            for action in &actions {
                                if let windagent_policy::Action::ExternalToolCall {
                                    server,
                                    tool,
                                    schema_hash,
                                    ..
                                } = action
                                {
                                    self.remember_mcp_approval(windagent_policy::McpApprovalKey {
                                        server: server.clone(),
                                        tool: tool.clone(),
                                        schema_hash: schema_hash.clone(),
                                    })?;
                                }
                            }
                        }
                        secret_approved = chosen.category == PermissionCategory::SecretFile;
                        outside_approved = chosen.outside.clone();
                        network_approved = chosen.category == PermissionCategory::PrivateNetwork;
                    }
                    crate::permission::WaitOutcome::Deny => {
                        self.emit_permission_resolved(
                            &request_id,
                            PermissionDecision::Deny,
                            PermissionResolvedBy::User,
                            turn_id,
                        )
                        .await?;
                        release_spawn_claim(self, &runtime.call.tool, args);
                        return Ok(tool_result(
                            runtime,
                            ToolOutcome::error("Người dùng từ chối".to_string()),
                        ));
                    }
                    crate::permission::WaitOutcome::Cancelled => {
                        self.emit_permission_resolved(
                            &request_id,
                            PermissionDecision::Deny,
                            PermissionResolvedBy::Cancel,
                            turn_id,
                        )
                        .await?;
                        release_spawn_claim(self, &runtime.call.tool, args);
                        return Ok(tool_result(runtime, ToolOutcome::cancelled()));
                    }
                }
            }
        }
        // GAP-12/16: re-check cancel right before executing.
        if cancel.is_cancelled() {
            return Ok(tool_result(runtime, ToolOutcome::cancelled()));
        }
        if !waited_for_hook && !matches!(tool.manifest().kind, ToolKind::Read | ToolKind::Search) {
            self.ensure_turn_start_checkpoint(turn_id).await;
            if cancel.is_cancelled() {
                release_spawn_claim(self, &runtime.call.tool, args);
                return Ok(tool_result(runtime, ToolOutcome::cancelled()));
            }
        }
        let ctx = ToolContext {
            session: Arc::clone(self),
            workspace: Arc::clone(self.workspace()),
            turn_id: turn_id.clone(),
            tool_call_id: runtime.call.tool_call_id.clone(),
            cancel: cancel.clone(),
            outside_approved,
            secret_approved,
            network_approved,
            // Deny, cancel and pending background prompts all returned above.
            bash_job_only_approved: asks_for_bash,
            vm: self.vm_exec(),
        };
        if safety.is_some() {
            self.safety_blocks.store(0, Ordering::SeqCst);
        }
        // Only registered tools get here, so the name is never model free text.
        let span = trace::span(&runtime.call.tool, "tool");
        let mut outcome = span.scope(tool.execute(&ctx, args.clone())).await;
        span.finish(!outcome.is_error && !cancel.is_cancelled());
        if cancel.is_cancelled() {
            outcome = ToolOutcome::cancelled();
        } else {
            // After-tool hook call site (TASK-G5-004, DES-G5-110): runs after
            // tool execution and before recording the tool result (no-op until F6).
            let effect = hook_runner
                .after_tool(
                    crate::hooks::AfterToolHookInput {
                        session_id: self.id(),
                        turn_id,
                        tool_call_id: &runtime.call.tool_call_id,
                        tool_name: &runtime.call.tool,
                        tool_kind: tool.manifest().kind,
                        args,
                        outcome: &outcome,
                    },
                    cancel,
                )
                .await;
            if let Some(extra_context) = effect.additional_context
                && !extra_context.trim().is_empty()
            {
                if !outcome.text.is_empty() {
                    outcome.text.push_str("\n\n");
                }
                outcome.text.push_str(extra_context.trim());
            }
        }
        Ok(tool_result(runtime, outcome))
    }

    async fn append_tool_result(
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
            wrapped = windagent_protocol::redaction::redact_secrets(&wrapped).0;
        }
        let inline_limit = result.outcome.inline_limit.unwrap_or(INLINE_TOOL_LIMIT);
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

#[derive(Debug, Clone)]
struct Ask {
    category: PermissionCategory,
    reason: String,
    details: Vec<String>,
    outside: Option<String>,
    action: windagent_policy::Action,
}

fn tool_result(runtime: &CallRuntime, outcome: ToolOutcome) -> ToolRunResult {
    ToolRunResult {
        call: runtime.call.clone(),
        tool_name: runtime.call.tool.clone(),
        outcome,
    }
}

fn paused_tool_result(result: &ToolRunResult, category: PermissionCategory) -> ToolRunResult {
    let label = serde_json::to_value(category)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| format!("{category:?}"));
    ToolRunResult {
        call: result.call.clone(),
        tool_name: result.tool_name.clone(),
        outcome: ToolOutcome::error(format!(
            "Tool call paused: waiting for permission approval ({label})."
        )),
    }
}

fn is_read(runtime: &CallRuntime) -> bool {
    runtime
        .tool
        .as_ref()
        .is_some_and(|tool| tool.manifest().kind == ToolKind::Read)
}

fn is_spawn_agent(runtime: &CallRuntime) -> bool {
    runtime.call.tool == "spawn_agent"
}

/// End (exclusive) of the group starting at `start`, and whether it runs in
/// parallel: consecutive reads in chunks of `MAX_PARALLEL_READS`, up to
/// three consecutive `spawn_agent` calls (DES-G3-033), otherwise one call.
fn tool_group_end(runtimes: &[CallRuntime], start: usize) -> (usize, bool) {
    let mut end = start + 1;
    if is_read(&runtimes[start]) {
        while end < runtimes.len() && end - start < MAX_PARALLEL_READS && is_read(&runtimes[end]) {
            end += 1;
        }
        (end, true)
    } else if is_spawn_agent(&runtimes[start]) {
        while end < runtimes.len() && end - start < 3 && is_spawn_agent(&runtimes[end]) {
            end += 1;
        }
        (end, true)
    } else {
        (end, false)
    }
}

fn release_spawn_claim(session: &Session, tool: &str, args: &Value) {
    if tool == "spawn_agent" {
        if let Some(name) = crate::tools::external_agent_name(args) {
            session.release_external_agent(&name);
        }
    } else if tool == "orch_start"
        && let Some(agent) = args.get("agent").and_then(Value::as_str)
    {
        let agent = agent.trim();
        if !agent.is_empty() && agent != "internal" {
            session.release_external_agent(agent);
        }
    }
}

fn category_rank(category: PermissionCategory) -> u8 {
    match category {
        PermissionCategory::Delete => 0,
        PermissionCategory::InstallOrDownload => 1,
        PermissionCategory::OutsideWorkspace => 2,
        PermissionCategory::GitRemoteOrReset => 3,
        PermissionCategory::SecretFile => 4,
        PermissionCategory::ExternalAgent => 5,
        PermissionCategory::PrivateNetwork => 6,
        PermissionCategory::BrowserSubmit => 7,
        PermissionCategory::BrowserDownload => 8,
        PermissionCategory::BrowserCredential => 9,
        PermissionCategory::BashJobOnly => 10,
        PermissionCategory::Budget => 11,
        PermissionCategory::DesktopControl => 12,
    }
}

fn outside_target(
    action: &windagent_policy::Action,
    args: &Value,
    workspace: &windagent_workspace::registry::Workspace,
) -> Option<String> {
    match action {
        windagent_policy::Action::ReadFile { path, .. }
        | windagent_policy::Action::WriteFile { path, .. }
        | windagent_policy::Action::DeleteFile { path, .. } => Some(path.as_str().to_string()),
        windagent_policy::Action::RunCommand { cwd, .. } if !cwd.inside_workspace => {
            args.get("cwd").and_then(Value::as_str).and_then(|cwd| {
                match windagent_workspace::paths::resolve(workspace, cwd, None) {
                    Err(PathError::OutsideWorkspace { path }) => Some(path),
                    _ => None,
                }
            })
        }
        _ => None,
    }
}

fn parse_tool_arguments(raw: &str) -> Result<Value, String> {
    match serde_json::from_str::<Value>(raw) {
        Ok(value) if value.is_object() => Ok(value),
        Ok(other) => Err(format!(
            "expected a JSON object, got {}",
            json_kind_name(&other)
        )),
        Err(error) => Err(error.to_string()),
    }
}

fn json_kind_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn finish_reason(reason: FinishReason) -> &'static str {
    match reason {
        FinishReason::Stop => "stop",
        FinishReason::Length => "length",
        FinishReason::ToolCalls => "tool_calls",
        FinishReason::ContentFilter => "content_filter",
        FinishReason::Other => "other",
    }
}

fn tool_title(name: &str, args: &Value) -> String {
    if let Some(path) = args.get("path").and_then(Value::as_str) {
        return format!("{name}: {path}");
    }
    if name == "activate_skill"
        && let Some(skill) = args.get("name").and_then(Value::as_str)
    {
        return format!("{name}: {}", truncate_chars(skill, 80));
    }
    if let Some(command) = args.get("command").and_then(Value::as_str) {
        return format!("{name}: {}", truncate_chars(command, 80));
    }
    if let Some(query) = args.get("query").and_then(Value::as_str) {
        return format!("{name}: {}", truncate_chars(query, 80));
    }
    name.to_string()
}

fn preview_json(args: &Value) -> String {
    let text = args.to_string();
    truncate_chars(&text, 400)
}

fn path_attribute(arguments: &str) -> Option<String> {
    let args: Value = serde_json::from_str(arguments).ok()?;
    args.get("path")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            args.get("paths")
                .and_then(Value::as_array)
                .and_then(|paths| paths.first())
                .and_then(Value::as_str)
                .map(str::to_string)
        })
}

/// Marks tool output as untrusted data (SEC-G3-007).
#[must_use]
pub(crate) fn wrap_untrusted(
    tool: &str,
    path: Option<&str>,
    text: &str,
    source: Option<&str>,
    url: Option<&str>,
) -> String {
    let escaped = crate::tools::escape_untrusted_close(text);
    let source = source.map_or_else(|| format!("tool:{tool}"), str::to_string);
    let mut attributes = format!("source=\"{}\"", source.replace('"', "&quot;"));
    if let Some(path) = path {
        attributes.push_str(&format!(" path=\"{}\"", path.replace('"', "&quot;")));
    }
    if let Some(url) = url {
        attributes.push_str(&format!(" url=\"{}\"", url.replace('"', "&quot;")));
    }
    format!("<untrusted {attributes}>\n{escaped}\n</untrusted>")
}

/// Phần text tool nằm trong khối [`wrap_untrusted`] của một kết quả đã lưu.
pub(crate) fn strip_untrusted(text: &str) -> &str {
    text.strip_prefix("<untrusted ")
        .and_then(|rest| rest.split_once(">\n"))
        .map_or(text, |(_, body)| {
            body.strip_suffix("\n</untrusted>").unwrap_or(body)
        })
}

/// Keeps inline tool text at `limit` bytes and stores the full text in the CAS
/// when it had to be truncated.
fn fit_inline(
    session: &Session,
    text: &str,
    hint: Option<windagent_protocol::v3::ContentRef>,
    limit: usize,
) -> Result<(String, Option<windagent_protocol::v3::ContentRef>), SessionError> {
    if text.len() <= limit {
        return Ok((text.to_string(), hint));
    }
    let content_ref = match hint {
        Some(content_ref) => Some(content_ref),
        None => {
            let hash = session.workspace().objects().put_bytes(text.as_bytes())?;
            Some(windagent_protocol::v3::ContentRef::new(hash.as_str()))
        }
    };
    let note = "\n[đã cắt; xem content_ref để đọc đầy đủ]";
    let budget = limit.saturating_sub(note.len());
    let mut inline = head_tail(text, budget);
    inline.push_str(note);
    Ok((inline, content_ref))
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

/// Keeps the safe-u64 conversion close to its one use.
#[allow(dead_code)]
fn safe(value: u64) -> SafeU64 {
    SafeU64::saturating(value)
}

/// True when the provider rejected the request as too large for the model
/// context window: an HTTP 400 (or 413) client error whose body says the
/// context/prompt is too long. This class is recoverable by compaction;
/// every other client error is not.
pub(crate) fn is_context_overflow(error: &GatewayError) -> bool {
    let GatewayError::Client { status, body } = error else {
        return false;
    };
    if *status != 400 && *status != 413 {
        return false;
    }
    let body = body.to_ascii_lowercase();
    [
        "context length",
        "context_length",
        "context window",
        "maximum context",
        "max context",
        "too long",
        "too many tokens",
        "maximum tokens",
        "max_tokens",
        "max tokens",
    ]
    .iter()
    .any(|needle| body.contains(needle))
}

/// Collects a summary from a model call, ignoring non-text events.
pub(crate) async fn collect_summary<G>(
    gateway: &G,
    request: ModelRequest,
    cancel: &CancellationToken,
) -> Result<String, String>
where
    G: ModelGateway + ?Sized,
{
    collect_summary_typed(gateway, request, cancel)
        .await
        .map_err(|error| {
            if matches!(error, GatewayError::Cancelled) {
                "cancelled".to_string()
            } else {
                error.to_string()
            }
        })
}

/// Typed variant of [`collect_summary`] so callers can tell a
/// context-overflow rejection (recoverable by shrinking) from other errors.
pub(crate) async fn collect_summary_typed<G>(
    gateway: &G,
    request: ModelRequest,
    cancel: &CancellationToken,
) -> Result<String, GatewayError>
where
    G: ModelGateway + ?Sized,
{
    let span = trace::span(request.model.model_id.as_str(), "model");
    let mut stream = pin!(gateway.stream(request, cancel.clone()));
    let mut text = String::new();
    loop {
        tokio::select! {
            item = stream.next() => match item {
                None => break,
                Some(Ok(ModelEvent::TextDelta(delta))) => text.push_str(&delta),
                Some(Ok(_)) => {}
                Some(Err(error)) => return Err(error),
            },
            () = cancel.cancelled() => return Err(GatewayError::Cancelled),
        }
    }
    span.finish(true);
    Ok(text)
}

fn turn_user_prompt(items: &[(u64, Item)], turn_id: &TurnId) -> Option<String> {
    items.iter().rev().find_map(|(_, item)| match item {
        Item::UserMessage {
            turn_id: item_turn_id,
            content,
            system: false,
            ..
        } if item_turn_id == turn_id => {
            let text = content
                .iter()
                .filter_map(|block| match block {
                    windagent_protocol::v3::ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            Some(text)
        }
        _ => None,
    })
}

/// Text của assistant message gần nhất của lượt (final text vừa persist sau
/// model call, chứa rulings review khi có) cho review gate lúc finish.
fn last_assistant_text(items: &[(u64, Item)], turn_id: &TurnId) -> String {
    items
        .iter()
        .rev()
        .find_map(|(_, item)| match item {
            Item::AssistantMessage {
                turn_id: item_turn,
                text,
                ..
            } if item_turn == turn_id => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

fn latest_user_prompt(items: &[(u64, Item)]) -> String {
    items
        .iter()
        .rev()
        .find_map(|(_, item)| match item {
            Item::UserMessage {
                content,
                system: false,
                ..
            } => {
                let text = content
                    .iter()
                    .filter_map(|block| match block {
                        windagent_protocol::v3::ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                Some(text)
            }
            _ => None,
        })
        .unwrap_or_default()
}

fn build_auto_context_summary(
    items: &[(u64, Item)],
    compaction: Option<&crate::context::CompactionRecord>,
) -> String {
    let mut summary = String::new();
    if let Some(compaction) = compaction
        && !compaction.summary.trim().is_empty()
    {
        summary.push_str(compaction.summary.trim());
    }
    let last_user_seq = items.iter().rev().find_map(|(seq, item)| {
        matches!(item, Item::UserMessage { system: false, .. }).then_some(*seq)
    });
    for (seq, item) in items {
        if Some(*seq) == last_user_seq {
            continue;
        }
        let line = match item {
            Item::UserMessage {
                content,
                system: false,
                ..
            } => {
                let text = content
                    .iter()
                    .filter_map(|block| match block {
                        windagent_protocol::v3::ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                format!("User: {}", truncate_chars(text.trim(), 200))
            }
            Item::AssistantMessage { text, .. } if !text.trim().is_empty() => {
                format!("Assistant: {}", truncate_chars(text.trim(), 200))
            }
            _ => continue,
        };
        if !summary.is_empty() {
            summary.push('\n');
        }
        summary.push_str(&line);
        if summary.chars().count() >= windagent_gateway::auto::MAX_CONTEXT_SUMMARY_CHARS {
            break;
        }
    }
    summary
        .chars()
        .take(windagent_gateway::auto::MAX_CONTEXT_SUMMARY_CHARS)
        .collect()
}

const PROPOSED_PLAN_OPEN: &str = "<proposed_plan>";
const PROPOSED_PLAN_CLOSE: &str = "</proposed_plan>";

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

fn stream_retry_backoff(base: Duration, cap: Duration, attempt: u32) -> Duration {
    let shift = attempt.saturating_sub(1).min(30);
    let ceiling_ns = base
        .as_nanos()
        .saturating_mul(1u128 << shift)
        .min(cap.as_nanos())
        .min(u128::from(u64::MAX));
    if ceiling_ns == 0 {
        return Duration::ZERO;
    }
    let jitter_ns = u128::from(jitter_u64()) % ceiling_ns.saturating_add(1);
    Duration::from_nanos(u64::try_from(jitter_ns).unwrap_or(u64::MAX))
}

fn jitter_u64() -> u64 {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut z = (nanos as u64) ^ ((nanos >> 64) as u64) ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(status: u16, body: &str) -> GatewayError {
        GatewayError::Client {
            status,
            body: body.to_string(),
        }
    }

    #[test]
    fn context_overflow_matches_only_400_client_errors_about_length() {
        assert!(is_context_overflow(&client(
            400,
            "This model's maximum context length is 128000 tokens"
        )));
        assert!(is_context_overflow(&client(
            400,
            "prompt is too long: 152345 tokens > 128000 maximum tokens"
        )));
        assert!(is_context_overflow(&client(
            413,
            "request exceeds max_tokens for this model"
        )));
        assert!(!is_context_overflow(&client(
            400,
            "invalid argument: empty messages"
        )));
        assert!(!is_context_overflow(&client(
            500,
            "context length exceeded"
        )));
        assert!(!is_context_overflow(&GatewayError::Server { status: 500 }));
        assert!(!is_context_overflow(&GatewayError::RateLimited {
            retry_after: Duration::from_secs(5)
        }));
        assert!(!is_context_overflow(&GatewayError::Timeout));
    }
}
