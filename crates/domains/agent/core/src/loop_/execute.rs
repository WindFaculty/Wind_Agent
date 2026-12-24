//! Thực thi một tool call: kiểm tra mode/policy, hỏi quyền và chạy tool.

use std::borrow::Cow;
use std::sync::Arc;

use serde_json::Value;
use tokio_util::sync::CancellationToken;
use windagent_platform::trace;
use windagent_policy_api::{Action, Decision, action_hash};
use windagent_policy_api::{PermissionCategory, PermissionDecision, PermissionResolvedBy};
use windagent_session_api::{SessionMode, ToolKind};
use windagent_types::TurnId;
use windagent_workspace_api::PathError;

use crate::session::Session;
use crate::session::permission::SafetyGuard;
use windagent_agent_api::error::SessionError;
use windagent_agent_api::hooks::ToolHookRunner;
use windagent_agent_api::item::new_request_id;
use windagent_agent_api::tool::{ApproveOutcome, ToolServices as _};
use windagent_agent_api::tool::{Tool, ToolContext, ToolOutcome};

use super::MAX_PARALLEL_READS;
use super::types::{CallRuntime, SubmitGateContext, ToolRunResult};

/// Kết quả sớm của một công đoạn trong pipeline gọi tool.
enum ToolStop<T> {
    Ready(T),
    Stopped(Box<ToolRunResult>),
}

impl<T> ToolStop<T> {
    fn stopped(result: ToolRunResult) -> Self {
        Self::Stopped(Box::new(result))
    }
}

#[derive(Debug, Clone)]
struct Ask {
    category: PermissionCategory,
    reason: String,
    details: Vec<String>,
    outside: Option<String>,
}

struct PolicyState {
    safety: Option<Arc<dyn SafetyGuard>>,
    asks: Vec<Ask>,
    runs_bash: bool,
}

struct HookPrep {
    hook_runner: Arc<dyn ToolHookRunner>,
    waited_for_hook: bool,
}

#[derive(Default)]
struct PermissionGrant {
    outside_approved: Option<String>,
    secret_approved: bool,
    network_approved: bool,
}

pub(super) fn tool_result(runtime: &CallRuntime, outcome: ToolOutcome) -> ToolRunResult {
    ToolRunResult {
        call: runtime.call.clone(),
        tool_name: runtime.call.tool.clone(),
        outcome,
    }
}

pub(super) fn paused_tool_result(
    result: &ToolRunResult,
    category: PermissionCategory,
) -> ToolRunResult {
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
pub(super) fn tool_group_end(runtimes: &[CallRuntime], start: usize) -> (usize, bool) {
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
        if let Some(name) = windagent_agent_api::tool::external_agent_name(args) {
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
    action: &windagent_policy_api::Action,
    args: &Value,
    workspace: &dyn windagent_workspace_api::Workspace,
) -> Option<String> {
    match action {
        windagent_policy_api::Action::ReadFile { path, .. }
        | windagent_policy_api::Action::WriteFile { path, .. }
        | windagent_policy_api::Action::DeleteFile { path, .. } => Some(path.as_str().to_string()),
        windagent_policy_api::Action::RunCommand { cwd, .. } if !cwd.inside_workspace => args
            .get("cwd")
            .and_then(Value::as_str)
            .and_then(|cwd| match workspace.resolve(cwd, None) {
                Err(PathError::OutsideWorkspace { path }) => Some(path),
                _ => None,
            }),
        _ => None,
    }
}

impl Session {
    pub(super) async fn execute_one(
        self: &Arc<Self>,
        turn_id: &TurnId,
        runtime: &CallRuntime,
        cancel: &CancellationToken,
        gate_ctx: &SubmitGateContext,
    ) -> Result<ToolRunResult, SessionError> {
        let (tool, base_ctx, workspace_args) =
            match self.prepare_tool_call(runtime, turn_id, cancel).await? {
                ToolStop::Ready(value) => value,
                ToolStop::Stopped(result) => return Ok(*result),
            };
        let args = workspace_args.as_ref();
        let actions = match self
            .check_tool_gates(turn_id, runtime, tool.as_ref(), &base_ctx, args, gate_ctx)
            .await?
        {
            ToolStop::Ready(value) => value,
            ToolStop::Stopped(result) => return Ok(*result),
        };
        let hook = match self
            .prepare_tool_hook(turn_id, runtime, tool.as_ref(), args, cancel)
            .await?
        {
            ToolStop::Ready(value) => value,
            ToolStop::Stopped(result) => return Ok(*result),
        };
        let policy = match self
            .evaluate_tool_policy(turn_id, runtime, args, &actions)
            .await?
        {
            ToolStop::Ready(value) => value,
            ToolStop::Stopped(result) => return Ok(*result),
        };
        let grant = match self
            .resolve_tool_permission(turn_id, runtime, args, &actions, &policy, cancel)
            .await?
        {
            ToolStop::Ready(value) => value,
            ToolStop::Stopped(result) => return Ok(*result),
        };
        self.run_tool_execution(
            turn_id,
            runtime,
            tool.as_ref(),
            args,
            cancel,
            hook,
            policy,
            grant,
        )
        .await
    }

    async fn prepare_tool_call<'a>(
        self: &Arc<Self>,
        runtime: &'a CallRuntime,
        turn_id: &TurnId,
        cancel: &CancellationToken,
    ) -> Result<ToolStop<(Arc<dyn Tool>, ToolContext, Cow<'a, Value>)>, SessionError> {
        let args = match &runtime.args {
            Ok(args) => args,
            Err(parse_error) => {
                return Ok(ToolStop::stopped(tool_result(
                    runtime,
                    ToolOutcome::error(format!(
                        "Invalid JSON arguments for tool {}: {parse_error}. Re-issue the call with a valid JSON object.",
                        runtime.call.tool
                    )),
                )));
            }
        };
        let Some(tool) = runtime.tool.clone() else {
            return Ok(ToolStop::stopped(tool_result(
                runtime,
                ToolOutcome::error(format!("Công cụ không tồn tại: {}", runtime.call.tool)),
            )));
        };
        let session: Arc<dyn windagent_agent_api::tool::ToolSession> = self.clone();
        let base_ctx = ToolContext {
            session,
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
            Err(error) => {
                return Ok(ToolStop::stopped(tool_result(
                    runtime,
                    ToolOutcome::error(error),
                )));
            }
        };
        Ok(ToolStop::Ready((tool, base_ctx, workspace_args)))
    }

    async fn check_tool_gates(
        self: &Arc<Self>,
        turn_id: &TurnId,
        runtime: &CallRuntime,
        tool: &dyn Tool,
        base_ctx: &ToolContext,
        args: &Value,
        gate_ctx: &SubmitGateContext,
    ) -> Result<ToolStop<Vec<Action>>, SessionError> {
        let worker_can_start = self
            .worker_context()
            .ok()
            .flatten()
            .is_some_and(|context| context.can_start_helpers());
        let actions = match tool.actions(args, base_ctx) {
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
                return Ok(ToolStop::stopped(tool_result(
                    runtime,
                    ToolOutcome::error(reason),
                )));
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
            return Ok(ToolStop::stopped(tool_result(
                runtime,
                ToolOutcome::error(reason),
            )));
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
            return Ok(ToolStop::stopped(tool_result(
                runtime,
                ToolOutcome::error(reason),
            )));
        }
        // M4 P4.3 gates (chỉ Autonomous, ngay sau mode gate): pre-edit chặn
        // production edit khi chưa có matrix; submit đi qua cùng finish
        // pipeline như bare text (rejection là tool result và tính vào
        // cùng trần bounce theo khóa, nên submit lặp lại luôn kết thúc).
        if session_mode == SessionMode::Autonomous {
            if windagent_agent_context::workflow::is_production_edit(&runtime.call.tool, args) {
                let items_now = self.items()?;
                let task_prompt = super::text::latest_user_prompt(&items_now);
                let workflow = windagent_agent_context::workflow::workflow_state(
                    &items_now,
                    (!task_prompt.trim().is_empty()).then_some(task_prompt.as_str()),
                );
                if let Some(message) = workflow.edit_gate() {
                    return Ok(ToolStop::stopped(tool_result(
                        runtime,
                        ToolOutcome::error(message),
                    )));
                }
            }
            if runtime.call.tool == "submit"
                && let Some(rejection) =
                    self.autonomous_submit_rejection(turn_id, args, gate_ctx)?
            {
                return Ok(ToolStop::stopped(tool_result(
                    runtime,
                    ToolOutcome::error(rejection),
                )));
            }
        }
        Ok(ToolStop::Ready(actions))
    }

    async fn prepare_tool_hook(
        self: &Arc<Self>,
        turn_id: &TurnId,
        runtime: &CallRuntime,
        tool: &dyn Tool,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result<ToolStop<HookPrep>, SessionError> {
        let configured_hook = self.configured_tool_hook_runner();
        // A configured hook can write even when the tool itself is read-only.
        if configured_hook.is_some() {
            self.ensure_turn_start_checkpoint(turn_id).await;
            if cancel.is_cancelled() {
                release_spawn_claim(self, &runtime.call.tool, args);
                return Ok(ToolStop::stopped(tool_result(
                    runtime,
                    ToolOutcome::cancelled(),
                )));
            }
        }
        // Before-tool hook call site (TASK-G5-004, DES-G5-110): placed after
        // the mode gate and before policy evaluation (no-op until F6).
        let waited_for_hook = configured_hook.is_some();
        let hook_runner = configured_hook.unwrap_or_else(|| self.tool_hook_runner());
        if let windagent_agent_api::hooks::BeforeToolDecision::Block { reason } = hook_runner
            .before_tool(
                windagent_agent_api::hooks::BeforeToolHookInput {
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
            return Ok(ToolStop::stopped(tool_result(
                runtime,
                ToolOutcome::error(reason),
            )));
        }
        Ok(ToolStop::Ready(HookPrep {
            hook_runner,
            waited_for_hook,
        }))
    }

    async fn evaluate_tool_policy(
        self: &Arc<Self>,
        turn_id: &TurnId,
        runtime: &CallRuntime,
        args: &Value,
        actions: &[Action],
    ) -> Result<ToolStop<PolicyState>, SessionError> {
        let rules = self.rules()?;
        let mut asks: Vec<Ask> = Vec::new();
        let safety = self.safety_guard();
        // Xét mọi Deny trước khi gọi model cho bất kỳ đích nào của bản vá.
        let mut decisions: Vec<_> = actions
            .iter()
            .map(|action| (action, self.policy().evaluate(action, &rules)))
            .collect();
        decisions.sort_by_key(|(_, decision)| !matches!(decision, Decision::Deny { .. }));
        for (action, decision) in decisions {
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
                    return Ok(ToolStop::stopped(tool_result(
                        runtime,
                        ToolOutcome::error(reason),
                    )));
                }
                ApproveOutcome::Cancelled => {
                    release_spawn_claim(self, &runtime.call.tool, args);
                    return Ok(ToolStop::stopped(tool_result(
                        runtime,
                        ToolOutcome::cancelled(),
                    )));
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
                    outside: outside_target(action, args, &**self.workspace()),
                });
            }
        }
        // Thao tác bị từ chối đã trả về ở trên; ở đây Git Bash hoặc được luật cho
        // chạy luôn (lệnh chỉ đọc), hoặc đang chờ hỏi.
        let runs_bash = actions.iter().any(|action| {
            matches!(
                action,
                windagent_policy_api::Action::RunCommand {
                    shell: windagent_policy_api::Shell::Bash,
                    ..
                }
            )
        });
        Ok(ToolStop::Ready(PolicyState {
            safety,
            asks,
            runs_bash,
        }))
    }

    async fn resolve_tool_permission(
        self: &Arc<Self>,
        turn_id: &TurnId,
        runtime: &CallRuntime,
        args: &Value,
        actions: &[Action],
        policy: &PolicyState,
        cancel: &CancellationToken,
    ) -> Result<ToolStop<PermissionGrant>, SessionError> {
        if policy.asks.is_empty() {
            return Ok(ToolStop::Ready(PermissionGrant::default()));
        }
        let mut asks = policy.asks.clone();
        asks.sort_by_key(|ask| category_rank(ask.category));
        let chosen = asks.first().cloned().unwrap_or(Ask {
            category: PermissionCategory::OutsideWorkspace,
            reason: "Thao tác cần bạn xác nhận.".to_string(),
            details: Vec::new(),
            outside: None,
        });
        let mut paths: Vec<String> = Vec::new();
        if policy.runs_bash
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
        if policy.safety.is_some() || self.is_background() || self.is_guest_mode() {
            return Ok(ToolStop::Ready(PermissionGrant {
                secret_approved: asks
                    .iter()
                    .any(|ask| ask.category == PermissionCategory::SecretFile),
                outside_approved: asks.iter().find_map(|ask| ask.outside.clone()),
                network_approved: asks
                    .iter()
                    .any(|ask| ask.category == PermissionCategory::PrivateNetwork),
            }));
        }
        self.wait_for_permission(turn_id, runtime, args, actions, &chosen, paths, cancel)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn wait_for_permission(
        self: &Arc<Self>,
        turn_id: &TurnId,
        runtime: &CallRuntime,
        args: &Value,
        actions: &[Action],
        chosen: &Ask,
        paths: Vec<String>,
        cancel: &CancellationToken,
    ) -> Result<ToolStop<PermissionGrant>, SessionError> {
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
            return Ok(ToolStop::stopped(tool_result(
                runtime,
                ToolOutcome::error("Không tạo được token duyệt.".to_string()),
            )));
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
            crate::session::permission::WaitOutcome::Allow => {
                self.emit_permission_resolved(
                    &request_id,
                    PermissionDecision::AllowOnce,
                    PermissionResolvedBy::User,
                    turn_id,
                )
                .await?;
                // SEC-G5-004: "remember" applies only to MCP tool calls.
                if self.permissions().take_remember(&request_id) {
                    for action in actions {
                        if let windagent_policy_api::Action::ExternalToolCall {
                            server,
                            tool,
                            schema_hash,
                            ..
                        } = action
                        {
                            self.remember_mcp_approval(windagent_extension_api::McpApprovalKey {
                                server: server.clone(),
                                tool: tool.clone(),
                                schema_hash: schema_hash.clone(),
                            })?;
                        }
                    }
                }
                Ok(ToolStop::Ready(PermissionGrant {
                    secret_approved: chosen.category == PermissionCategory::SecretFile,
                    outside_approved: chosen.outside.clone(),
                    network_approved: chosen.category == PermissionCategory::PrivateNetwork,
                }))
            }
            crate::session::permission::WaitOutcome::Deny => {
                self.emit_permission_resolved(
                    &request_id,
                    PermissionDecision::Deny,
                    PermissionResolvedBy::User,
                    turn_id,
                )
                .await?;
                release_spawn_claim(self, &runtime.call.tool, args);
                Ok(ToolStop::stopped(tool_result(
                    runtime,
                    ToolOutcome::error("Người dùng từ chối".to_string()),
                )))
            }
            crate::session::permission::WaitOutcome::Cancelled => {
                self.emit_permission_resolved(
                    &request_id,
                    PermissionDecision::Deny,
                    PermissionResolvedBy::Cancel,
                    turn_id,
                )
                .await?;
                release_spawn_claim(self, &runtime.call.tool, args);
                Ok(ToolStop::stopped(tool_result(
                    runtime,
                    ToolOutcome::cancelled(),
                )))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_tool_execution(
        self: &Arc<Self>,
        turn_id: &TurnId,
        runtime: &CallRuntime,
        tool: &dyn Tool,
        args: &Value,
        cancel: &CancellationToken,
        hook: HookPrep,
        policy: PolicyState,
        grant: PermissionGrant,
    ) -> Result<ToolRunResult, SessionError> {
        // GAP-12/16: re-check cancel right before executing.
        if cancel.is_cancelled() {
            return Ok(tool_result(runtime, ToolOutcome::cancelled()));
        }
        if !hook.waited_for_hook
            && !matches!(tool.manifest().kind, ToolKind::Read | ToolKind::Search)
        {
            self.ensure_turn_start_checkpoint(turn_id).await;
            if cancel.is_cancelled() {
                release_spawn_claim(self, &runtime.call.tool, args);
                return Ok(tool_result(runtime, ToolOutcome::cancelled()));
            }
        }
        let session: Arc<dyn windagent_agent_api::tool::ToolSession> = self.clone();
        let ctx = ToolContext {
            session,
            workspace: Arc::clone(self.workspace()),
            turn_id: turn_id.clone(),
            tool_call_id: runtime.call.tool_call_id.clone(),
            cancel: cancel.clone(),
            outside_approved: grant.outside_approved,
            secret_approved: grant.secret_approved,
            network_approved: grant.network_approved,
            // Deny, cancel and pending background prompts all returned above.
            bash_job_only_approved: policy.runs_bash,
            vm: self.vm_exec(),
        };
        if policy.safety.is_some() {
            self.safety_blocks
                .store(0, std::sync::atomic::Ordering::SeqCst);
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
            let effect = hook
                .hook_runner
                .after_tool(
                    windagent_agent_api::hooks::AfterToolHookInput {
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
}
