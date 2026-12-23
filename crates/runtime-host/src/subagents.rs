//! `spawn_agent` host service: child sessions, worktree isolation and external
//! agent runs (DES-G3-033/034, ADR-G3-008, SEC-G3-008).
//!
//! Child sessions are real `SessionActor`s: their `session/update`s stream to
//! the UI and their item rows index. Worktree runs use a temporary workspace and
//! merge back as one reviewable ChangeSet.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;
use windagent_agent::review::packet::{
    DiffData, FileDiff, collect_review_input, diff_cap_from_env, render_packet,
};
use windagent_agent::review::prompt::render_reviewer_task;
use windagent_agent::subagent::ReviewSpawn;
use windagent_agent::tools::ToolProfile;
use windagent_agent::{
    AgentTarget, ExternalContext, ExternalLoopback, Isolation, RunSpec, RunStatus, Session, Shell,
    SpawnLimits, SpawnOutcome, SpawnRequest, SubagentService, ToolRegistry, TurnOutcome,
    external::{self, AgentVersion},
    run_command,
};
use windagent_gateway::LoopbackRun;
use windagent_protocol::v3::{
    AcpAgentConfig, ChangeSource, ItemId, ModelRef, SessionMode, TurnId, TurnState, WorkspaceId,
};
use windagent_store::{AuditKind, AuditRecord};
use windagent_workspace::{
    ChangeSetDraft, FileChange, Snapshot, Workspace, WorkspaceError, diff, record_external_changes,
    snapshot, snapshot_with,
};

use crate::actors::SessionActor;
use crate::base::Base;
use crate::models::Models;
use crate::state::HostState;

/// Workspaces above these limits must use worktree isolation (DES-G3-034).
pub const MAX_SHARED_FILES: usize = 20_000;
pub const MAX_SHARED_BYTES: u64 = 500 * 1024 * 1024;
const MERGE_TITLE: &str = "Agent con";

/// Giới hạn của reviewer con chỉ đọc (Plan-mode child) từ limits được yêu
/// cầu: mặc định 25/600 (M4 CT-8/P2.5, thay hằng `REVIEWER_MAX_STEPS` cũ),
/// kẹp 1-50 bước / 30-1800 giây, hồ sơ ép `Review`. Con không phải plan
/// không nhận giới hạn reviewer.
fn plan_child_settings(mode: Option<SessionMode>, requested: SpawnLimits) -> Option<SpawnLimits> {
    (mode == Some(SessionMode::Plan)).then(|| requested.clamped_for_plan())
}

/// Limits của reviewer con `request_review` (M4 P5.1/L3): điền mặc định 20
/// bước/420 giây, kẹp trần 40/900, ép hồ sơ `Review` — host kẹp lại lần cuối
/// kể cả khi caller đưa giá trị thô.
fn review_limits(requested: SpawnLimits) -> SpawnLimits {
    requested.clamped_for_review()
}

/// Deadline tường của một lần chạy con nội bộ: review dùng trần L3, con
/// plan dùng khoảng CT-8 cho spawn tay, con thường chỉ dùng timeout tường
/// minh khi caller đặt. `None` = không giới hạn thời gian như cũ.
fn child_deadline(
    mode: Option<SessionMode>,
    review: bool,
    requested: SpawnLimits,
) -> Option<Duration> {
    let limits = if review {
        review_limits(requested)
    } else {
        plan_child_settings(mode, requested).unwrap_or(requested)
    };
    limits.timeout_s.map(Duration::from_secs)
}

/// Dựng registry cho phiên con từ registry của cha: ở độ sâu tối đa gỡ
/// `spawn_agent` (giữ nguyên như cũ); reviewer con (Plan mode) nhận hồ sơ
/// `Review` thay cho kiểu "cha trừ hai công cụ", và `lsp` chỉ được giữ khi
/// phiên cha có dịch vụ LSP gắn kèm.
fn child_registry(
    base: ToolRegistry,
    mode: Option<SessionMode>,
    parent_depth: usize,
    lsp_attached: bool,
) -> ToolRegistry {
    let mut registry = base;
    if parent_depth + 1 >= 2 {
        registry = registry.without("spawn_agent");
    }
    if mode == Some(SessionMode::Plan) {
        registry = registry.filtered(ToolProfile::Review);
        if !lsp_attached {
            registry = registry.without("lsp");
        }
    }
    registry
}

pub struct HostSubagents {
    state: Weak<HostState>,
}

impl HostSubagents {
    #[must_use]
    pub fn new(state: &Arc<HostState>) -> Arc<Self> {
        Arc::new(Self {
            state: Arc::downgrade(state),
        })
    }

    fn state(&self) -> Result<Arc<HostState>, String> {
        self.state
            .upgrade()
            .ok_or_else(|| "runtime host đã đóng".to_string())
    }
}

impl SubagentService for HostSubagents {
    fn spawn<'a>(&'a self, request: SpawnRequest) -> BoxFuture<'a, Result<SpawnOutcome, String>> {
        Box::pin(async move { self.spawn_inner(request).await })
    }
}

impl HostSubagents {
    async fn spawn_inner(&self, request: SpawnRequest) -> Result<SpawnOutcome, String> {
        // The tool already rejects this; refuse here too so a direct
        // `SpawnRequest` cannot smuggle a session mode into an external run.
        if matches!(request.target, AgentTarget::External(_))
            && request.mode.is_some_and(|mode| mode != SessionMode::Normal)
        {
            return Err(
                "`mode: \"plan\"` chỉ dùng được với agent nội bộ `internal`, không dùng được với agent ngoài."
                    .to_string(),
            );
        }
        // Review luôn là child Internal/Plan/Shared do host dựng packet;
        // từ chối sớm thay vì âm thầm chạy task thô của caller.
        if request.review.is_some()
            && (request.target != AgentTarget::Internal
                || request.mode != Some(SessionMode::Plan)
                || request.isolation != Isolation::Shared)
        {
            return Err(
                "`request_review` chỉ chạy được với child nội bộ mode \"plan\" isolation \"shared\"."
                    .to_string(),
            );
        }
        let state = self.state()?;
        let parent = Arc::clone(&request.parent);
        let parent_turn = request.parent_turn_id.clone();
        let depth = session_depth(&state, &parent);
        let (version_label, external_settings) = match &request.target {
            AgentTarget::Internal => (None, None),
            AgentTarget::External(name) => {
                ensure_enabled(&state, name)?;
                ensure_company_acp_allowed(&parent, name)?;
                let settings = state.settings_snapshot();
                let config = external_config(&settings, name)?;
                (Some(config.1.raw.clone()), Some(config))
            }
        };
        if request.target == AgentTarget::Internal && depth >= 2 {
            return Err("Agent con đã ở độ sâu tối đa; không thể tạo thêm agent con.".to_string());
        }
        if let Some(reference) = &request.model_ref
            && crate::models::protocol_of(&state, reference).is_none()
        {
            return Err(format!(
                "Model {}/{} không có trong catalog.",
                reference.provider_id, reference.model_id
            ));
        }
        let base_workspace = Arc::clone(parent.workspace());
        let main_workspace_id = base_workspace.id().clone();

        // Worktree isolation: the child gets a temporary workspace.
        let mut worktree = if request.isolation == Isolation::Worktree {
            Some(create_worktree(&state, &base_workspace, &request.task, &request.cancel).await?)
        } else {
            None
        };
        let run_workspace = worktree
            .as_ref()
            .map(|worktree| Arc::clone(&worktree.workspace))
            .unwrap_or_else(|| Arc::clone(&base_workspace));
        let cwd = run_workspace.display_root().to_path_buf();
        // Worktree children keep their log in the main workspace's normal
        // session store: the worktree directory is removed after the merge.
        let log_dir = state
            .workspace(&main_workspace_id)
            .and_then(|actor| actor.session_log_dir().ok().flatten());
        let model = match request.model_ref.clone() {
            Some(model) => model,
            None => parent.model_ref().map_err(|error| error.to_string())?,
        };
        let title = format!("{MERGE_TITLE}: {}", truncate_chars(&request.task, 60));
        let actor = match SessionActor::create_child(
            Arc::clone(&state),
            Arc::clone(&run_workspace),
            model,
            Some(title),
            parent.id().clone(),
            log_dir,
            Some(main_workspace_id.clone()),
            request.mode,
            parent.company_context().map(|ctx| ctx.as_ref().clone()),
        )
        .await
        {
            Ok(actor) => actor,
            Err(error) => {
                if let Some(worktree) = &worktree {
                    cleanup_worktree(&state, worktree).await;
                }
                return Err(error.as_str().to_string());
            }
        };
        if let Some(options) = parent.background_options() {
            actor.session.set_background_options(options);
        }
        // Internal children of an orchestration worker share its target dir
        // (PH10): inherit the parent's command environment.
        let command_env = parent.command_env();
        if !command_env.is_empty() {
            actor.session.set_command_env(command_env);
        }
        // G6: sub-agent chạy trong cùng máy ảo với phiên cha (ADR-G6-001).
        // Lưu ý đợt V2: isolation Worktree chưa có bản guest riêng — con vẫn
        // dùng chung /tmp/work của cha (guest_cwd rơi về mặc định). Chế độ Plan
        // (reviewer) không đổi đường truyền workspace/vm_exec này: với
        // isolation shared, con đọc đúng các tệp workspace của cha.
        if let Some(vm_exec) = parent.vm_exec() {
            actor.session.set_vm_exec(vm_exec);
            // Con dùng chung máy ảo và lease màn hình với cha: chung cờ chặn gui_act.
            parent.share_gui_input_blocked(&actor.session);
        }
        let registry = child_registry(
            parent
                .tool_registry()
                .unwrap_or_else(|_| ToolRegistry::m1()),
            request.mode,
            depth,
            parent.lsp_service().is_some(),
        );
        let effective_limits = if request.review.is_some() {
            // Reviewer `request_review`: trần L3 (mặc định 20/420, tối đa
            // 40/900); registry Review qua nhánh Plan của child_registry.
            Some(review_limits(request.limits))
        } else {
            plan_child_settings(request.mode, request.limits)
        };
        if let Some(limits) = effective_limits {
            // Reviewer/plan con: trần bước theo limits (spawn tay plan mặc
            // định 25) và tắt finish gate (kể cả khi `WINDAGENT_FINISH_GATE`
            // bật cho phiên cha); phiên cha không đổi. `timeout_s` thành
            // deadline cạnh nhánh cancel trong run_internal.
            if let Some(steps) = limits.max_steps {
                actor.session.set_max_steps(steps);
            }
            actor.session.set_finish_gate(false);
        } else if let Some(steps) = request.limits.max_steps {
            // Con thường/with explicit cap: áp bước tường minh (tối thiểu 1).
            actor.session.set_max_steps(steps.max(1));
        }
        let _ = actor.session.set_tools(registry);
        if request.target == AgentTarget::Internal {
            parent
                .inherit_call_options_to(&actor.session)
                .map_err(|error| error.to_string())?;
        }
        if let Ok(parent_rules) = parent.rules() {
            let mut child_rules = actor.session.rules().unwrap_or_default();
            child_rules.deny_path_globs = parent_rules.deny_path_globs;
            child_rules.deny_command_prefixes = parent_rules.deny_command_prefixes;
            child_rules.git_guard = parent_rules.git_guard;
            child_rules.git_guard_paths = parent_rules.git_guard_paths.clone();
            let _ = actor.session.set_rules(child_rules);
        }
        state.register_session(Arc::clone(&actor));
        let child_id = actor.session.id().clone();
        let label = agent_label(&request.target);
        parent
            .emit_subagent_started(
                &child_id,
                &label,
                &request.task,
                version_label.as_deref(),
                &parent_turn,
            )
            .await
            .map_err(|error| error.to_string())?;

        // Review: host thu thập packet từ phiên cha + diff workspace và thay
        // task thô bằng văn bản reviewer; đường thường giữ task như cũ.
        let task_text = match &request.review {
            Some(review) => {
                collect_review_task(&parent, &run_workspace, parent.vm_exec().is_some(), review)
                    .await
            }
            None => request.task.clone(),
        };
        let deadline = child_deadline(request.mode, request.review.is_some(), request.limits);

        let outcome = match &request.target {
            AgentTarget::Internal => {
                self.run_internal(&state, &actor, &request, &task_text, deadline, &parent_turn)
                    .await
            }
            AgentTarget::External(name) => {
                self.run_external(
                    &state,
                    &actor,
                    &request,
                    name.as_str(),
                    &parent_turn,
                    &run_workspace,
                    &cwd,
                    external_settings
                        .clone()
                        .ok_or_else(|| "thiếu cấu hình agent ngoài".to_string())?,
                )
                .await
            }
        };
        let pending = actor.session.take_background_pending();
        let approval_stop = pending.is_some();
        if let Some(pending) = pending {
            parent.record_background_pending(pending);
        }
        let (mut text, mut status, cancelled) = match &outcome {
            Ok(result) => (
                result.final_text.clone(),
                result.status.clone(),
                result.cancelled,
            ),
            Err(error) => (
                format!("Agent con lỗi: {error}"),
                "failed".to_string(),
                false,
            ),
        };
        let summary_item = actor
            .session
            .final_assistant_message()
            .ok()
            .flatten()
            .map(|(item_id, _)| item_id)
            .unwrap_or_else(|| ItemId::from(format!("subagent-{}", child_id.as_str())));
        let _ = parent
            .emit_subagent_finished(&child_id, &status, summary_item, &parent_turn)
            .await;

        // Worktree merge runs even when the child failed but left changes.
        if let Some(worktree) = worktree.take() {
            let merge =
                if approval_stop || (parent.is_background() && request.cancel.is_cancelled()) {
                    Ok(String::new())
                } else {
                    merge_worktree(
                        &state,
                        &base_workspace,
                        &worktree,
                        &actor,
                        &request,
                        &parent_turn,
                    )
                    .await
                };
            match merge {
                Ok(report) => {
                    cleanup_worktree(&state, &worktree).await;
                    if !report.is_empty() {
                        text.push('\n');
                        text.push_str(&report);
                    }
                }
                Err(error) => {
                    status = "failed".to_string();
                    keep_unmerged_worktree(&state, &main_workspace_id, &worktree, &error).await;
                    text.push_str(&format!(
                        "\nKhông gộp được worktree: {error}\nThay đổi của agent con chưa vào workspace, còn nguyên tại {}",
                        worktree.path.display()
                    ));
                }
            }
        }
        if parent.is_background() {
            if cancelled || approval_stop || request.cancel.is_cancelled() {
                actor.close_aborted().await;
            } else {
                actor.close().await;
            }
            state.unregister_session(&child_id);
        }
        let untrusted_source = untrusted_source(&request.target);
        if cancelled || approval_stop {
            return Ok(SpawnOutcome {
                text,
                is_error: false,
                cancelled: true,
                untrusted_source,
                child_session_id: Some(child_id),
            });
        }
        Ok(SpawnOutcome {
            text,
            is_error: status == "failed",
            cancelled: false,
            untrusted_source,
            child_session_id: Some(child_id),
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_internal(
        &self,
        state: &Arc<HostState>,
        actor: &Arc<SessionActor>,
        request: &SpawnRequest,
        task_text: &str,
        deadline: Option<Duration>,
        parent_turn: &TurnId,
    ) -> Result<ChildResult, String> {
        let turn = actor
            .session
            .prompt_with_parent(
                vec![windagent_protocol::v3::ContentBlock::Text {
                    text: task_text.to_string(),
                }],
                request.model_ref.clone(),
                Some(parent_turn.clone()),
            )
            .await
            .map_err(|error| error.to_string())?;
        actor.index_now().await;
        let outcome: TurnOutcome = {
            let drive = actor.session.run_turn(&turn, Arc::clone(&state.gateway));
            tokio::pin!(drive);
            // Deadline tường cạnh nhánh cancel: hết hạn thì hủy lượt con,
            // chờ drive tối đa 5 giây như nhánh cancel, rồi trả lỗi kèm
            // partial text — timeout không bao giờ thành verdict ready.
            match wait_with_deadline(drive.as_mut(), &request.cancel, deadline).await {
                DeadlineWait::Done(result) => result.map_err(|error| error.to_string())?,
                DeadlineWait::Cancelled => {
                    let _ = actor.session.cancel(Some(&turn)).await;
                    if tokio::time::timeout(Duration::from_secs(5), &mut drive)
                        .await
                        .is_err()
                    {
                        state.supervisor.stop_session(actor.session.id().as_str());
                    }
                    return Ok(ChildResult::cancelled());
                }
                DeadlineWait::TimedOut => {
                    let _ = actor.session.cancel(Some(&turn)).await;
                    if tokio::time::timeout(Duration::from_secs(5), &mut drive)
                        .await
                        .is_err()
                    {
                        state.supervisor.stop_session(actor.session.id().as_str());
                    }
                    let _ = actor.session.flush().await;
                    actor.index_now().await;
                    let secs = deadline.map_or(0, |duration| duration.as_secs());
                    let partial = final_text(actor);
                    let text = if partial.trim().is_empty() || partial.starts_with("(agent con") {
                        format!("review timed out after {secs} s; no verdict")
                    } else {
                        format!("{partial}\nreview timed out after {secs} s; no verdict")
                    };
                    return Ok(ChildResult {
                        final_text: text,
                        status: "failed".to_string(),
                        cancelled: false,
                    });
                }
            }
        };
        let _ = actor.session.flush().await;
        actor.index_now().await;
        let (status, cancelled) = match outcome.state {
            TurnState::Completed => ("completed", false),
            TurnState::Cancelled | TurnState::CancelRequested | TurnState::CancelAcknowledged => {
                ("cancelled", true)
            }
            _ => ("failed", false),
        };
        let text = final_text(actor);
        Ok(ChildResult {
            final_text: text,
            status: status.to_string(),
            cancelled,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_external(
        &self,
        state: &Models,
        actor: &Arc<SessionActor>,
        request: &SpawnRequest,
        name: &str,
        parent_turn: &TurnId,
        workspace: &Arc<Workspace>,
        cwd: &Path,
        (acp, version, configured_model): (Option<AcpAgentConfig>, AgentVersion, Option<ModelRef>),
    ) -> Result<ChildResult, String> {
        let before = if request.isolation == Isolation::Shared {
            let workspace = Arc::clone(workspace);
            let snapshot_before = tokio::task::spawn_blocking(move || {
                let snapshot = snapshot(&workspace).map_err(|error| error.to_string())?;
                check_shared_limits(&snapshot)?;
                store_preimages(&workspace, &snapshot).map_err(|error| error.to_string())?;
                Ok::<_, String>(snapshot)
            })
            .await
            .map_err(|error| error.to_string())??;
            Some(snapshot_before)
        } else {
            None
        };
        let turn = actor
            .session
            .prompt_with_parent(
                vec![windagent_protocol::v3::ContentBlock::Text {
                    text: request.task.clone(),
                }],
                request.model_ref.clone(),
                Some(parent_turn.clone()),
            )
            .await
            .map_err(|error| error.to_string())?;
        actor.index_now().await;
        let started = std::time::Instant::now();
        // Cancel the external process when either the parent turn or this child
        // turn is cancelled.
        let cancel = CancellationToken::new();
        let combined = cancel.clone();
        let parent_cancel = request.cancel.clone();
        let child_cancel = actor.session.cancellation_token(&turn).ok();
        let watcher = tokio::spawn(async move {
            match child_cancel {
                Some(child_cancel) => {
                    tokio::select! {
                        () = parent_cancel.cancelled() => combined.cancel(),
                        () = child_cancel.cancelled() => combined.cancel(),
                    }
                }
                None => {
                    parent_cancel.cancelled().await;
                    combined.cancel();
                }
            }
        });
        // Start (or attach to) the loopback gateway only when
        // ExternalAgentSetting.model is set for codex / claude_code (DES-G4-022).
        let (loopback_lease, loopback_config) =
            match configured_model.filter(|_| matches!(name, "codex" | "claude_code")) {
                Some(model_ref) => {
                    let lease = state
                        .loopback
                        .acquire(LoopbackRun {
                            session_id: actor.session.id().clone(),
                            turn_id: turn.clone(),
                            model: model_ref.clone(),
                            cancel: cancel.clone(),
                        })
                        .await
                        .map_err(|error| format!("không khởi chạy được cổng loopback: {error}"))?;
                    let config = ExternalLoopback {
                        base_url: lease.base_url(),
                        token: lease.token().to_string(),
                        model_alias: model_ref.model_id.as_str().to_string(),
                    };
                    (Some(lease), Some(config))
                }
                None => (None, None),
            };
        let launch_args =
            external::launch_args_with_loopback(name, &request.task, cwd, loopback_config.as_ref());
        let mut context = ExternalContext {
            agent: name.to_string(),
            version: version.clone(),
            task: request.task.clone(),
            cwd: cwd.to_path_buf(),
            cancel: cancel.clone(),
            session: Arc::clone(&actor.session),
            turn_id: turn.clone(),
            workspace: Arc::clone(workspace),
            acp_options: windagent_agent::external::AcpRunOptions {
                model: match &acp {
                    Some(_) => request
                        .model_ref
                        .as_ref()
                        .map(|reference| reference.model_id.as_str().to_string()),
                    None => None,
                },
                background: actor.session.is_background().then(|| {
                    windagent_agent::external::AcpBackground {
                        agent_id: name.to_string(),
                        declared: actor.session.background_agent_declared(name),
                    }
                }),
                ..Default::default()
            },
            acp,
            loopback: loopback_config,
        };
        context.cwd = cwd.to_path_buf();
        let result = external::run(context).await;
        if let Some(lease) = loopback_lease {
            lease.release().await;
        }
        watcher.abort();
        let mut changed = Vec::new();
        if let Some(before) = before {
            let workspace = Arc::clone(workspace);
            let child_session_id = actor.session.id().clone();
            let record_turn = turn.clone();
            let tool_call_id = request.tool_call_id.clone();
            let recorded = tokio::task::spawn_blocking(move || {
                let after = snapshot_with(&workspace, Some(&before))?;
                let changes = diff(&before, &after);
                if changes.is_empty() {
                    return Ok::<_, WorkspaceError>((Vec::new(), None));
                }
                let paths: Vec<String> = changes.iter().map(|change| change.path.clone()).collect();
                let meta = windagent_workspace::ChangeSetMeta {
                    source: ChangeSource::ExternalAgent,
                    session_id: Some(child_session_id),
                    turn_id: Some(record_turn),
                    tool_call_id: Some(tool_call_id),
                };
                let changeset = record_external_changes(&workspace, &changes, meta)?;
                Ok((paths, Some(changeset)))
            })
            .await
            .map_err(|error| error.to_string())?;
            match recorded {
                Ok((paths, Some(changeset))) => {
                    changed = paths;
                    let _ = actor.session.record_changeset(&changeset).await;
                }
                Ok(_) => {}
                Err(error) => {
                    let message = format!("không ghi nhận được thay đổi: {error}");
                    finish_external_turn(actor, &turn, TurnState::Failed, &message).await;
                    audit_external(
                        state,
                        name,
                        &version,
                        &launch_args,
                        cwd,
                        None,
                        started,
                        &changed,
                    );
                    return Ok(ChildResult {
                        final_text: format!("{message}\n{}", final_text(actor)),
                        status: "failed".to_string(),
                        cancelled: false,
                    });
                }
            }
        }
        let (status, cancelled, text) = match &result {
            Ok(result) if result.cancelled => {
                ("cancelled".to_string(), true, result.final_text.clone())
            }
            Ok(result) if result.timed_out => (
                "failed".to_string(),
                false,
                format!(
                    "Agent ngoài vượt quá thời gian cho phép.\n{}",
                    result.final_text
                ),
            ),
            Ok(result) if result.exit_code != Some(0) => (
                "failed".to_string(),
                false,
                format!(
                    "Agent ngoài thoát với mã {:?}.\n{}",
                    result.exit_code, result.final_text
                ),
            ),
            Ok(result) => ("completed".to_string(), false, result.final_text.clone()),
            Err(error) => ("failed".to_string(), false, error.to_string()),
        };
        finish_external_turn(
            actor,
            &turn,
            if cancelled {
                TurnState::Cancelled
            } else if status == "failed" {
                TurnState::Failed
            } else {
                TurnState::Completed
            },
            &text,
        )
        .await;
        audit_external(
            state,
            name,
            &version,
            &launch_args,
            cwd,
            result.as_ref().ok().and_then(|result| result.exit_code),
            started,
            &changed,
        );
        Ok(ChildResult {
            final_text: format!(
                "[{name} {status}; {} tệp thay đổi]\n{}",
                changed.len(),
                text
            ),
            status,
            cancelled,
        })
    }
}

struct ChildResult {
    final_text: String,
    status: String,
    cancelled: bool,
}

impl ChildResult {
    fn cancelled() -> Self {
        Self {
            final_text: "Agent con đã bị hủy cùng lượt cha.".to_string(),
            status: "cancelled".to_string(),
            cancelled: true,
        }
    }
}

enum DeadlineWait<T> {
    Done(T),
    Cancelled,
    TimedOut,
}

/// Chờ drive của child với deadline tường cạnh nhánh cancel. Hết deadline
/// trả `TimedOut` nhưng không drop drive: caller vẫn hủy lượt con và chờ
/// drive thêm tối đa 5 giây như nhánh cancel cũ. `deadline: None` chờ vô
/// hạn như trước (chỉ còn nhánh cancel).
async fn wait_with_deadline<F: std::future::Future>(
    mut drive: std::pin::Pin<&mut F>,
    cancel: &CancellationToken,
    deadline: Option<Duration>,
) -> DeadlineWait<F::Output> {
    let mut sleep = Box::pin(async move {
        match deadline {
            Some(duration) => tokio::time::sleep(duration).await,
            None => std::future::pending::<()>().await,
        }
    });
    tokio::select! {
        result = &mut drive => DeadlineWait::Done(result),
        () = cancel.cancelled() => DeadlineWait::Cancelled,
        () = &mut sleep => DeadlineWait::TimedOut,
    }
}

/// Dựng văn bản reviewer cho một lần `request_review`: thu items của phiên
/// cha, lấy diff workspace bằng git (blocking ngắn, chạy ở spawn_blocking),
/// render packet rồi bọc khung reviewer. Mọi suy giảm đều ghi vào packet
/// thay vì làm hỏng review.
async fn collect_review_task(
    parent: &Arc<Session>,
    workspace: &Arc<Workspace>,
    vm_session: bool,
    review: &ReviewSpawn,
) -> String {
    let items = parent.items().unwrap_or_default();
    let root = workspace.display_root().to_path_buf();
    let diff = tokio::task::spawn_blocking(move || workspace_diff(&root))
        .await
        .unwrap_or_else(|_| DiffData {
            base: "HEAD".to_string(),
            note: Some(
                "git diff unavailable (host worker failed); the reviewer must read the \
                 changed files directly."
                    .to_string(),
            ),
            ..DiffData::default()
        });
    let mut input = collect_review_input(&items, diff, &review.focus, review.since.as_deref());
    if vm_session {
        let vm_note = "VM session: diff taken from the host mirror; guest-only edits \
                       may be missing - read files directly.";
        input.note = Some(match input.note {
            Some(note) => format!("{note} {vm_note}"),
            None => vm_note.to_string(),
        });
    }
    let packet = render_packet(&input, diff_cap_from_env());
    render_reviewer_task(&review.focus, review.since.as_deref(), &packet)
}

fn git_output(root: &Path, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Diff `BASE..HEAD` của workspace cho packet: base là `swe-base` khi ref
/// tồn tại (đường bench), không thì `HEAD`; `--stat` giữ nguyên, diff tách
/// theo tệp, untracked chỉ lấy tên. Không phải git repo/không có commit thì
/// suy giảm thành rỗng kèm note, không lỗi.
fn workspace_diff(root: &Path) -> DiffData {
    let base = if git_output(root, &["rev-parse", "--verify", "swe-base^{commit}"]).is_some() {
        "swe-base".to_string()
    } else if git_output(root, &["rev-parse", "--verify", "HEAD^{commit}"]).is_some() {
        "HEAD".to_string()
    } else {
        return DiffData {
            base: "HEAD".to_string(),
            note: Some(
                "git diff unavailable (not a git repository or no HEAD commit); the \
                 reviewer must read the changed files directly."
                    .to_string(),
            ),
            ..DiffData::default()
        };
    };
    // shortcut: output diff đầy đủ nằm trong bộ nhớ (patch bench chỉ vài MB);
    // nâng cấp khi repo/diff lớn xuất hiện, packet đã kẹp đầu+cuối ở tầng render.
    let stat = git_output(root, &["diff", "--stat", "--no-color", &base]).unwrap_or_default();
    let full = git_output(root, &["diff", "--no-color", &base]).unwrap_or_default();
    let files = split_diff_files(&full);
    let untracked = git_output(root, &["status", "--porcelain"])
        .map(|status| {
            status
                .lines()
                .filter_map(|line| line.strip_prefix("?? "))
                .map(|path| path.trim().trim_matches('"').to_string())
                .filter(|path| !path.is_empty())
                .collect()
        })
        .unwrap_or_default();
    DiffData {
        base,
        stat,
        files,
        untracked,
        note: None,
    }
}

/// Tách output `git diff` thành từng tệp theo header `diff --git a/x b/y`;
/// tên tệp lấy từ phía `b/` (đường dẫn đích), nội dung giữ nguyên từng dòng.
fn split_diff_files(diff: &str) -> Vec<FileDiff> {
    let mut files: Vec<FileDiff> = Vec::new();
    for line in diff.lines() {
        if let Some(header) = line.strip_prefix("diff --git ") {
            let path = header
                .rsplit_once(" b/")
                .map(|(_, path)| path.trim().to_string())
                .or_else(|| {
                    header
                        .split_whitespace()
                        .nth(1)
                        .map(|path| path.trim_start_matches("a/").trim().to_string())
                })
                .unwrap_or_default();
            files.push(FileDiff {
                path,
                text: String::new(),
            });
        }
        if let Some(current) = files.last_mut() {
            current.text.push_str(line);
            current.text.push('\n');
        }
    }
    files
}

fn agent_label(target: &AgentTarget) -> String {
    match target {
        AgentTarget::Internal => "internal".to_string(),
        AgentTarget::External(name) => name.clone(),
    }
}

fn untrusted_source(target: &AgentTarget) -> String {
    match target {
        AgentTarget::Internal => "agent:internal".to_string(),
        AgentTarget::External(name) if name == "claude_code" => "agent:claude_code".to_string(),
        AgentTarget::External(name) => format!("agent:{}", name.replace(':', "-")),
    }
}

fn final_text(actor: &Arc<SessionActor>) -> String {
    actor
        .session
        .final_assistant_message()
        .ok()
        .flatten()
        .map(|(_, text)| text)
        .unwrap_or_else(|| "(agent con không trả về tin nhắn)".to_string())
}

async fn finish_external_turn(
    actor: &Arc<SessionActor>,
    turn: &TurnId,
    state: TurnState,
    text: &str,
) {
    let _ = actor
        .session
        .finish_turn(
            turn,
            state,
            if state == TurnState::Completed {
                "end_turn"
            } else {
                "error"
            },
            (state == TurnState::Failed).then(|| text.to_string()),
        )
        .await;
    let _ = actor.session.flush().await;
    actor.index_now().await;
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

/// Company-profile ACP gate (Phase 2): when the parent session
/// carries a `CompanyContext`, external agents must be in the
/// employee's `acp_agents` allowlist (compared bare or `acp:`-prefixed,
/// mirroring the background guard's delegate check).
fn ensure_company_acp_allowed(parent: &Arc<Session>, name: &str) -> Result<(), String> {
    let Some(ctx) = parent.company_context() else {
        return Ok(());
    };
    let bare = name.strip_prefix("acp:").unwrap_or(name);
    let allowed = ctx.acp_agents.iter().any(|entry| {
        entry == name || entry == bare || entry.strip_prefix("acp:").unwrap_or(entry) == bare
    });
    if allowed {
        Ok(())
    } else {
        Err(format!(
            "ACP agent `{name}` nằm ngoài danh sách acp_agents của nhân viên công ty này."
        ))
    }
}

fn ensure_enabled(state: &Base, name: &str) -> Result<(), String> {
    let settings = state.settings_snapshot();
    if let Some(entry) = settings.external_agents.iter().find(|entry| {
        entry.agent == name || name.strip_prefix("acp:") == Some(entry.agent.as_str())
    }) && !entry.enabled
    {
        return Err(format!("Agent `{name}` đang bị tắt trong cài đặt."));
    }
    if let Some(acp_name) = name.strip_prefix("acp:")
        && !settings
            .acp_agents
            .iter()
            .any(|agent| agent.name == acp_name)
    {
        return Err(format!("ACP agent `{acp_name}` chưa được cấu hình."));
    }
    Ok(())
}

fn external_config(
    settings: &windagent_protocol::v3::HostSettings,
    name: &str,
) -> Result<(Option<AcpAgentConfig>, AgentVersion, Option<ModelRef>), String> {
    let acp = if let Some(acp_name) = name.strip_prefix("acp:") {
        Some(
            settings
                .acp_agents
                .iter()
                .find(|agent| agent.name == acp_name)
                .cloned()
                .ok_or_else(|| format!("ACP agent `{acp_name}` chưa được cấu hình."))?,
        )
    } else {
        None
    };
    let configured_model = settings
        .external_agents
        .iter()
        .find(|entry| entry.agent == name)
        .and_then(|entry| entry.model.clone());
    let binary = match name {
        "codex" => "codex",
        "claude_code" => "claude",
        _ if acp.is_some() => "",
        other => return Err(format!("Agent ngoài không hỗ trợ: {other}")),
    };
    let version = if binary.is_empty() {
        AgentVersion {
            major: external::ACP_PROTOCOL_VERSION,
            minor: 0,
            patch: 0,
            raw: format!("acp-{}", external::ACP_PROTOCOL_VERSION),
        }
    } else {
        external::detect(binary)
            .map(|(_, version)| version)
            .ok_or_else(|| format!("Không tìm thấy {binary} trên PATH."))?
    };
    Ok((acp, version, configured_model))
}

fn session_depth(state: &HostState, session: &Arc<Session>) -> usize {
    let mut depth = 0usize;
    let mut current = Arc::clone(session);
    loop {
        let Ok(Some(parent)) = current.parent_session_id() else {
            break;
        };
        depth += 1;
        if depth > 8 {
            break;
        }
        match state.session(&parent) {
            Some(actor) => current = Arc::clone(&actor.session),
            None => break,
        }
    }
    depth
}

/// Copies the pre-images of text files up to 1 MiB into the CAS so
/// `record_external_changes` can build reverts (DES-G3-034).
fn store_preimages(workspace: &Workspace, snapshot: &Snapshot) -> Result<(), WorkspaceError> {
    for (relative, fingerprint) in &snapshot.files {
        if fingerprint.size > 1024 * 1024 {
            continue;
        }
        let path = workspace
            .root()
            .join(relative.replace('/', std::path::MAIN_SEPARATOR_STR));
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if std::str::from_utf8(&bytes).is_err() {
            continue;
        }
        let hash = workspace.objects().put_bytes(&bytes)?;
        if hash.as_str() != fingerprint.sha256 {
            // The file changed between the snapshot and this read; the diff
            // will report it, but this pre-image cannot be trusted.
            continue;
        }
    }
    Ok(())
}

fn check_shared_limits(before: &Snapshot) -> Result<(), String> {
    if before.files.len() > MAX_SHARED_FILES {
        return Err(format!(
            "Workspace có {} tệp (giới hạn {MAX_SHARED_FILES}); hãy dùng isolation=\"worktree\".",
            before.files.len()
        ));
    }
    let bytes: u64 = before.files.values().map(|file| file.size).sum();
    if bytes > MAX_SHARED_BYTES {
        return Err(format!(
            "Workspace có {bytes} byte (giới hạn {MAX_SHARED_BYTES}); hãy dùng isolation=\"worktree\"."
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn audit_external(
    state: &Base,
    agent: &str,
    version: &AgentVersion,
    args: &[String],
    cwd: &Path,
    exit_code: Option<i32>,
    started: std::time::Instant,
    changed: &[String],
) {
    let record = AuditRecord::new(
        AuditKind::ExternalAgent,
        serde_json::json!({
            "agent": agent,
            "version": version.raw,
            "args": args,
            "cwd": cwd.to_string_lossy(),
            "exit_code": exit_code,
            "duration_ms": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "changed_files": changed,
        }),
    );
    let _ = state.audit.append(record);
}

// ---------------------------------------------------------------------------
// Worktrees
// ---------------------------------------------------------------------------

pub(crate) struct Worktree {
    pub(crate) path: PathBuf,
    pub(crate) workspace: Arc<Workspace>,
    pub(crate) workspace_id: WorkspaceId,
    /// Clean HEAD state captured right after `git worktree add`.
    pub(crate) before: Snapshot,
    /// HEAD commit the worktree was created from.
    pub(crate) base_head_sha: String,
    /// Trạng thái script setup (PH16): `not_applicable` khi không cấu hình.
    pub(crate) setup_state: crate::worktree::SetupState,
    /// Đuôi log của script setup (nếu có chạy).
    pub(crate) setup_log_tail: Option<String>,
    /// Cảnh báo cấu hình worktree có cấu trúc (PH16).
    pub(crate) config_warnings: Vec<crate::worktree::WorktreeConfigWarning>,
}

pub(crate) async fn run_git(
    root: &Path,
    args: &[&str],
    cancel: CancellationToken,
) -> Result<windagent_agent::CommandResult, String> {
    let quoted: Vec<String> = args
        .iter()
        .map(|arg| format!("'{}'", arg.replace('\'', "''")))
        .collect();
    let command = format!("git {}", quoted.join(" "));
    let mut spec = RunSpec::new(command, Shell::Pwsh, root.to_path_buf());
    spec.timeout = Duration::from_secs(120);
    run_command(spec, None, cancel, |_| {})
        .await
        .map_err(|error| error.to_string())
}

/// Resolves the common git directory from the filesystem without spawning a
/// shell: `.git` (directory or `gitdir:` file) + optional `commondir`.
fn common_dir_from_fs(path: &Path) -> Option<PathBuf> {
    let dotgit = path.join(".git");
    let git_dir = if dotgit.is_dir() {
        dotgit
    } else if dotgit.is_file() {
        let raw = std::fs::read_to_string(&dotgit).ok()?;
        let line = raw.lines().next()?.trim();
        let rest = line.strip_prefix("gitdir:")?.trim();
        if rest.is_empty() {
            return None;
        }
        let candidate = PathBuf::from(rest);
        if candidate.is_absolute() {
            candidate
        } else {
            path.join(candidate)
        }
    } else {
        return None;
    };
    let commondir = git_dir.join("commondir");
    let common_dir = if commondir.is_file() {
        let raw = std::fs::read_to_string(&commondir).ok()?;
        let rest = raw.trim();
        if rest.is_empty() {
            return None;
        }
        let candidate = PathBuf::from(rest);
        if candidate.is_absolute() {
            candidate
        } else {
            git_dir.join(candidate)
        }
    } else {
        git_dir
    };
    common_dir.canonicalize().ok()
}

/// Canonical key of the repository that owns a checkout/worktree: the
/// canonicalized `--git-common-dir` (the same path from the main checkout and
/// from any linked worktree of it). Used to serialize git worktree admin
/// mutations per repository.
pub(crate) async fn worktree_repo_key(path: &Path) -> PathBuf {
    // Fast path avoids two extra PowerShell + git start-ups on every worktree
    // create/remove (and keeps the per-repo lock key stable under load).
    if let Some(key) = common_dir_from_fs(path) {
        return key;
    }
    let output = run_git(
        path,
        &["rev-parse", "--git-common-dir"],
        CancellationToken::new(),
    )
    .await;
    if let Ok(output) = output
        && output.exit_code == Some(0)
    {
        let raw = output.head.trim();
        if !raw.is_empty() {
            let candidate = PathBuf::from(raw);
            let candidate = if candidate.is_absolute() {
                candidate
            } else {
                path.join(candidate)
            };
            if let Ok(canonical) = candidate.canonicalize() {
                return canonical;
            }
        }
    }
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Serializes git worktree admin commands (`add`/`remove`/`prune`/`list`)
/// per repository. Git itself is not safe when several `git worktree add`
/// run concurrently on one repository: one add can read another in-progress
/// `.git/worktrees/<id>/commondir` and fail with `failed to read ... commondir`.
pub(crate) async fn lock_worktree_repo(
    state: &HostState,
    path: &Path,
) -> tokio::sync::OwnedMutexGuard<()> {
    let key = worktree_repo_key(path).await;
    state.git.lock_root(&key).await
}

async fn create_worktree(
    state: &Arc<HostState>,
    base: &Arc<Workspace>,
    task: &str,
    cancel: &CancellationToken,
) -> Result<Worktree, String> {
    let root = base.display_root().to_path_buf();
    let in_repo = run_git(
        &root,
        &["rev-parse", "--is-inside-work-tree"],
        CancellationToken::new(),
    )
    .await?;
    if !matches!(in_repo.status, RunStatus::Exited { code: 0 }) {
        return Err(
            "Workspace không phải git repository; isolation=\"worktree\" cần git.".to_string(),
        );
    }
    let status = run_git(&root, &["status", "--porcelain"], CancellationToken::new()).await?;
    if !status.head.trim().is_empty() || !status.tail.trim().is_empty() {
        return Err(
            "Workspace có thay đổi chưa commit; hãy commit hoặc dọn trước khi dùng worktree."
                .to_string(),
        );
    }
    let _ = task;
    create_worktree_from_head(state, base, &uuid::Uuid::new_v4().to_string(), cancel).await
}

/// Creates a detached worktree from HEAD under `<profile>/worktrees/<id>`
/// without requiring a clean tree (background runs, DES-G5-307): uncommitted
/// user changes stay unseen by the run. The caller owns the registry row
/// lifecycle around this helper.
pub(crate) async fn create_worktree_from_head(
    state: &Arc<HostState>,
    base: &Arc<Workspace>,
    worktree_id: &str,
    cancel: &CancellationToken,
) -> Result<Worktree, String> {
    let root = base.display_root().to_path_buf();
    let in_repo = run_git(
        &root,
        &["rev-parse", "--is-inside-work-tree"],
        cancel.child_token(),
    )
    .await?;
    if !matches!(in_repo.status, RunStatus::Exited { code: 0 }) {
        return Err(
            "Workspace không phải git repository; isolation=\"worktree\" cần git.".to_string(),
        );
    }
    let parent = state.profile_root.root().join("worktrees");
    std::fs::create_dir_all(&parent).map_err(|error| error.to_string())?;
    let path = parent.join(worktree_id);
    // Serialize `git worktree add` per repository: concurrent adds on one
    // repo race inside git on `.git/worktrees/<id>/commondir`.
    let worktree_lock = lock_worktree_repo(state, &root).await;
    let added = run_git(
        &root,
        &[
            "worktree",
            "add",
            path.to_string_lossy().as_ref(),
            "HEAD",
            "--detach",
        ],
        cancel.child_token(),
    )
    .await?;
    drop(worktree_lock);
    if !matches!(added.status, RunStatus::Exited { code: 0 }) {
        return Err(format!(
            "git worktree add thất bại: {}{}",
            added.head.trim(),
            added.tail.trim()
        ));
    }
    // PH16: áp dụng `.windagent/worktree.toml` ngay sau `git worktree add`
    // (shared → junction, copy → bản sao, scripts.setup) để mọi đường tạo
    // worktree đều có cùng hành vi.
    let applied =
        crate::worktree::apply_on_create(state, &root, &path, worktree_id, &cancel.child_token())
            .await;
    if applied.setup_state == crate::worktree::SetupState::Failed {
        let tail = applied.setup_log_tail.unwrap_or_default();
        let cleanup = crate::worktree::cleanup_failed_create(state, &root, &path).await;
        return Err(match cleanup {
            Ok(()) => format!("Worktree setup thất bại:\n{tail}"),
            Err(error) => {
                format!("Worktree setup thất bại:\n{tail}\nKhông dọn được worktree: {error}")
            }
        });
    }
    let workspace = state
        .registry
        .open(&path)
        .map_err(|error| error.to_string())?;
    let head = run_git(&path, &["rev-parse", "HEAD"], cancel.child_token()).await?;
    let base_head_sha = head.head.trim().to_string();
    let before = {
        let workspace = Arc::clone(&workspace);
        tokio::task::spawn_blocking(move || snapshot(&workspace))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?
    };
    Ok(Worktree {
        path,
        workspace_id: workspace.id().clone(),
        workspace,
        before,
        base_head_sha,
        setup_state: applied.setup_state,
        setup_log_tail: applied.setup_log_tail,
        config_warnings: applied.warnings,
    })
}

/// Keeps a worktree whose changes did not reach the main workspace: it holds
/// the only copy of the child's work. The `leftover` row makes it visible (and
/// removable) in the worktree list without waiting for a host restart.
async fn keep_unmerged_worktree(
    state: &Arc<HostState>,
    main_workspace_id: &WorkspaceId,
    worktree: &Worktree,
    error: &str,
) {
    state.lsp.close_workspace(&worktree.workspace_id).await;
    state
        .supervisor
        .stop_workspace(worktree.workspace_id.as_str());
    let _ = state.registry.close(&worktree.workspace_id);
    let worktree_id = worktree
        .path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let now = windagent_store::eventlog::now_ms();
    let registered = state
        .scheduler
        .insert_worktree(&crate::scheduler::store::WorktreeRow {
            worktree_id: worktree_id.clone(),
            run_id: None,
            workspace_id: Some(main_workspace_id.clone()),
            path: worktree.path.to_string_lossy().into_owned(),
            base_head_sha: worktree.base_head_sha.clone(),
            state: windagent_protocol::v3::WorktreeState::Leftover,
            changeset_id: None,
            created_at_ms: now,
            finished_at_ms: Some(now),
        });
    state.log.log(
        "subagent_worktree_kept",
        serde_json::json!({
            "worktree_id": worktree_id,
            "error": error,
            "registry_error": registered.err().map(|error| error.to_string()),
        }),
    );
}

async fn cleanup_worktree(state: &Arc<HostState>, worktree: &Worktree) {
    let _ = remove_worktree(state, &worktree.path, &worktree.workspace_id).await;
}

/// Removes one worktree directory: stops its servers/processes, runs the
/// configured archive script and unlinks recorded junctions/symlinks (PH16)
/// BEFORE deleting anything, unregisters it with git (`worktree remove
/// --force` from inside the worktree, which git resolves to the main
/// repository) and deletes any leftovers.
pub(crate) async fn remove_worktree(
    state: &Arc<HostState>,
    path: &Path,
    workspace_id: &WorkspaceId,
) -> Result<(), String> {
    state.lsp.close_workspace(workspace_id).await;
    state.supervisor.stop_workspace(workspace_id.as_str());
    let result = async {
        let exists = !matches!(path.try_exists(), Ok(false));
        if exists {
            if windagent_platform::fs::is_reparse_point(path)
                || std::fs::symlink_metadata(path)
                    .is_ok_and(|metadata| metadata.file_type().is_symlink())
            {
                return Err("Từ chối xóa worktree qua reparse point.".to_string());
            }
            // PH16: archive + gỡ junction trước khi xóa cây. Lỗi gỡ liên kết
            // dừng ở đây để không bao giờ xóa xuyên qua junction vào checkout
            // chính.
            crate::worktree::prepare_removal(state, path).await?;
            {
                // Hold the per-repo worktree lock only around the git admin
                // command; leftover directory deletion stays outside it.
                let _worktree_lock = lock_worktree_repo(state, path).await;
                let _ = run_git(
                    path,
                    &[
                        "worktree",
                        "remove",
                        "--force",
                        path.to_string_lossy().as_ref(),
                    ],
                    CancellationToken::new(),
                )
                .await;
            }
            match std::fs::remove_dir_all(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.to_string()),
            }
        }
        Ok(())
    }
    .await;
    let _ = state.registry.close(workspace_id);
    if result.is_ok() {
        crate::worktree::finish_removal(path);
    }
    result
}

/// Outcome of [`merge_worktree_changes`]: the committed ChangeSet (when the
/// diff was non-empty), its paths, and the check-command suffix lines.
pub(crate) struct MergedWorktree {
    pub(crate) changeset: Option<windagent_workspace::ChangeSet>,
    pub(crate) paths: Vec<String>,
    pub(crate) report_suffix: String,
    pub(crate) reverted: bool,
}

/// Merges the worktree diff into the main workspace as one ChangeSet, runs the
/// configured check command and rolls the ChangeSet back when it fails.
/// Shared by sub-agent worktrees and background runs (DES-G5-307); conflict
/// detection against the main workspace lives here unchanged.
pub(crate) async fn merge_worktree_changes(
    state: &Arc<HostState>,
    main: &Arc<Workspace>,
    worktree: &Worktree,
    meta: windagent_workspace::ChangeSetMeta,
) -> Result<MergedWorktree, String> {
    let work_workspace = Arc::clone(&worktree.workspace);
    let _merge_guard = state.subagent_lock.lock().await;
    let after = {
        let workspace = Arc::clone(&work_workspace);
        let before = worktree.before.clone();
        tokio::task::spawn_blocking(move || snapshot_with(&workspace, Some(&before)))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?
    };
    let changes = drop_untracked_caches(main.display_root(), diff(&worktree.before, &after)).await;
    if changes.is_empty() {
        return Ok(MergedWorktree {
            changeset: None,
            paths: Vec::new(),
            report_suffix: String::new(),
            reverted: false,
        });
    }
    let mut draft = ChangeSetDraft::new(Arc::clone(main)).meta(meta);
    let mut paths = Vec::new();
    for change in changes {
        let relative = change.path.replace('/', std::path::MAIN_SEPARATOR_STR);
        let work_path = worktree.path.join(&relative);
        let main_resolve = windagent_workspace::paths::resolve(main, &change.path, None);
        match change.kind {
            windagent_workspace::FileChangeKind::Created => {
                if main_resolve
                    .as_ref()
                    .is_ok_and(|resolved| resolved.absolute.exists())
                {
                    return Err(format!(
                        "Xung đột: {} đã tồn tại trong workspace chính.",
                        change.path
                    ));
                }
                let content = read_bytes(&work_path)?;
                draft = draft
                    .create_bytes(&change.path, content)
                    .map_err(|error| error.to_string())?;
            }
            windagent_workspace::FileChangeKind::Updated => {
                let content = read_bytes(&work_path)?;
                let resolved = main_resolve.map_err(|error| error.to_string())?;
                let read = windagent_workspace::read::read_text(main, &resolved)
                    .map_err(|error| error.to_string())?;
                let version = match read {
                    windagent_workspace::read::ReadResult::Text(text) => text.version,
                    windagent_workspace::read::ReadResult::Binary(binary) => binary.version,
                };
                let base = change
                    .before
                    .as_ref()
                    .ok_or_else(|| "thiếu ảnh gốc".to_string())?;
                if version.sha256 != base.sha256 {
                    return Err(format!(
                        "Xung đột: {} đã thay đổi trong workspace chính trong lúc agent con chạy.",
                        change.path
                    ));
                }
                draft = draft
                    .replace(&change.path, &version, content)
                    .map_err(|error| error.to_string())?;
            }
            windagent_workspace::FileChangeKind::Deleted => {
                let resolved = main_resolve.map_err(|error| error.to_string())?;
                let read = windagent_workspace::read::read_text(main, &resolved)
                    .map_err(|error| error.to_string())?;
                let version = match read {
                    windagent_workspace::read::ReadResult::Text(text) => text.version,
                    windagent_workspace::read::ReadResult::Binary(binary) => binary.version,
                };
                let base = change
                    .before
                    .as_ref()
                    .ok_or_else(|| "thiếu ảnh gốc".to_string())?;
                if version.sha256 != base.sha256 {
                    return Err(format!(
                        "Xung đột: {} đã thay đổi trong workspace chính trong lúc agent con chạy.",
                        change.path
                    ));
                }
                draft = draft
                    .delete(&change.path, &version)
                    .map_err(|error| error.to_string())?;
            }
        }
        paths.push(change.path);
    }
    let changeset = draft.build().map_err(|error| error.to_string())?;
    let changeset_id = changeset.id.clone();
    let _committed = main
        .commit(changeset.clone())
        .await
        .map_err(|error| format!("xung đột khi gộp: {error}"))?;
    let settings = state.settings_snapshot();
    let mut report = String::new();
    if let Some(command) = settings
        .worktree_check_command
        .as_deref()
        .filter(|command| !command.trim().is_empty())
    {
        let mut spec = RunSpec::new(
            command.to_string(),
            Shell::Pwsh,
            main.display_root().to_path_buf(),
        );
        spec.timeout = Duration::from_secs(settings.command_timeout_s.get().clamp(1, 1800));
        let check = run_command(spec, None, CancellationToken::new(), |_| {})
            .await
            .map_err(|error| error.to_string())?;
        if !matches!(check.status, RunStatus::Exited { .. }) {
            report.push_str("\nLệnh kiểm tra bị hủy hoặc quá thời gian; đã hoàn tác ChangeSet.");
            revert_changeset(state, main, &changeset_id).await?;
            return Ok(MergedWorktree {
                changeset: Some(changeset.clone()),
                paths,
                report_suffix: report,
                reverted: true,
            });
        }
        if check.exit_code != Some(0) {
            let tail = check.tail.trim();
            report.push_str(&format!(
                "\nLệnh kiểm tra thất bại (mã {:?}); đã hoàn tác ChangeSet.\n{}",
                check.exit_code, tail
            ));
            revert_changeset(state, main, &changeset_id).await?;
            return Ok(MergedWorktree {
                changeset: Some(changeset.clone()),
                paths,
                report_suffix: report,
                reverted: true,
            });
        }
        report.push_str("\nLệnh kiểm tra đạt.");
    }
    Ok(MergedWorktree {
        changeset: Some(changeset.clone()),
        paths,
        report_suffix: report,
        reverted: false,
    })
}

/// Sub-agent wrapper: merges, records the ChangeSet on the parent session
/// (parent-level `changeset_applied`), and formats the legacy report text.
async fn merge_worktree(
    state: &Arc<HostState>,
    main: &Arc<Workspace>,
    worktree: &Worktree,
    child: &Arc<SessionActor>,
    request: &SpawnRequest,
    parent_turn: &TurnId,
) -> Result<String, String> {
    let merged = merge_worktree_changes(
        state,
        main,
        worktree,
        windagent_workspace::ChangeSetMeta {
            source: ChangeSource::Subagent,
            session_id: Some(child.session.id().clone()),
            turn_id: Some(parent_turn.clone()),
            tool_call_id: Some(request.tool_call_id.clone()),
        },
    )
    .await?;
    let Some(changeset) = merged.changeset else {
        return Ok(String::new());
    };
    // The merge is a parent-level action, so its `changeset_applied` event is
    // on the parent turn; the ChangeSet still carries the child session id.
    let _ = request.parent.record_changeset(&changeset).await;
    Ok(format!(
        "Đã gộp worktree thành ChangeSet {} ({} tệp): {}{}",
        changeset.id,
        merged.paths.len(),
        merged.paths.join(", "),
        merged.report_suffix
    ))
}

async fn revert_changeset(
    state: &Arc<HostState>,
    main: &Arc<Workspace>,
    changeset_id: &windagent_protocol::v3::ChangeSetId,
) -> Result<(), String> {
    use windagent_protocol::v3::{ReviewAction, ReviewScope};
    use windagent_workspace::ReviewRequest;
    main.review(&ReviewRequest {
        changeset_id: Some(changeset_id.clone()),
        turn_id: None,
        scope: ReviewScope::All,
        targets: Vec::new(),
        action: ReviewAction::Revert,
    })
    .await
    .map_err(|error| error.to_string())?;
    if let Some(actor) = state.workspace(main.id()) {
        actor
            .emit(windagent_protocol::v3::WorkspaceUpdate::ReviewChanged {
                changeset_id: changeset_id.clone(),
            })
            .await;
    }
    Ok(())
}

fn read_bytes(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))
}

/// Cache directories that interpreters and linters fill while a worker runs.
/// Build output folders (`dist`, `build`, `target`) are left out on purpose:
/// they can be the product.
const CACHE_DIRS: [&str; 4] = ["__pycache__", ".pytest_cache", ".mypy_cache", ".ruff_cache"];

fn is_generated_cache(path: &str) -> bool {
    let path = path.to_lowercase();
    path.ends_with(".pyc")
        || path
            .rsplit('/')
            .skip(1)
            .any(|directory| CACHE_DIRS.contains(&directory))
}

/// Removes generated caches that git does not track in the main checkout from
/// a worktree diff, so they never reach the ChangeSet. When git cannot say
/// what is tracked, every change is kept.
async fn drop_untracked_caches(root: &Path, mut changes: Vec<FileChange>) -> Vec<FileChange> {
    if !changes
        .iter()
        .any(|change| is_generated_cache(&change.path))
    {
        return changes;
    }
    let root = root.to_path_buf();
    let tracked = tokio::task::spawn_blocking(move || tracked_caches(&root))
        .await
        .ok()
        .flatten();
    if let Some(tracked) = tracked {
        changes.retain(|change| {
            !is_generated_cache(&change.path) || tracked.contains(&change.path.to_lowercase())
        });
    }
    changes
}

/// Lower-cased paths of the cache files in git's index, relative to `root`.
fn tracked_caches(root: &Path) -> Option<HashSet<String>> {
    let mut command = std::process::Command::new("git");
    command
        .args(["ls-files", "-z", "--", ":(icase,glob)**/*.pyc"])
        .args(CACHE_DIRS.map(|directory| format!(":(icase,glob)**/{directory}/**")))
        .current_dir(root);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&output.stdout)
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_lowercase)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_child_limits_and_profile() {
        // Mặc định CT-8 cho spawn tay plan: 25 bước / 600 giây, hồ sơ Review.
        assert_eq!(
            plan_child_settings(Some(SessionMode::Plan), SpawnLimits::default()),
            Some(SpawnLimits {
                max_steps: Some(25),
                timeout_s: Some(600),
                profile: Some(ToolProfile::Review),
            })
        );
        // Ngoài khoảng 1-50 / 30-1800 bị kẹp; hồ sơ khác bị ép về Review.
        assert_eq!(
            plan_child_settings(
                Some(SessionMode::Plan),
                SpawnLimits {
                    max_steps: Some(999),
                    timeout_s: Some(99_999),
                    profile: Some(ToolProfile::Interactive),
                },
            ),
            Some(SpawnLimits {
                max_steps: Some(50),
                timeout_s: Some(1800),
                profile: Some(ToolProfile::Review),
            })
        );
        assert_eq!(
            plan_child_settings(
                Some(SessionMode::Plan),
                SpawnLimits {
                    max_steps: Some(0),
                    timeout_s: Some(1),
                    profile: None,
                },
            ),
            Some(SpawnLimits {
                max_steps: Some(1),
                timeout_s: Some(30),
                profile: Some(ToolProfile::Review),
            })
        );
    }

    #[test]
    fn non_plan_children_keep_the_default_limit() {
        assert_eq!(plan_child_settings(None, SpawnLimits::default()), None);
        assert_eq!(
            plan_child_settings(Some(SessionMode::Normal), SpawnLimits::default()),
            None
        );
        assert_eq!(
            plan_child_settings(Some(SessionMode::Spec), SpawnLimits::default()),
            None
        );
        assert_eq!(
            plan_child_settings(Some(SessionMode::Autonomous), SpawnLimits::default()),
            None
        );
    }

    #[test]
    fn plan_child_gets_review_profile() {
        // Reviewer con (Plan mode) nhận đúng hồ sơ Review, không còn kiểu
        // "cha trừ write_plan/memory": mọi công cụ ghi/thực thi/web đều vắng.
        let with_lsp = child_registry(ToolRegistry::m1(), Some(SessionMode::Plan), 0, true);
        assert_eq!(with_lsp.profile(), ToolProfile::Review);
        for name in ["read_file", "read_many", "list_dir", "glob", "grep", "lsp"] {
            assert!(with_lsp.get(name).is_some(), "reviewer thiếu {name}");
        }
        for name in [
            "edit",
            "apply_patch",
            "write_file",
            "run_command",
            "write_plan",
            "memory",
            "spawn_agent",
            "todo_write",
            "activate_skill",
            "web_fetch",
            "web_search",
            "lsp_rename",
        ] {
            assert!(
                with_lsp.get(name).is_none(),
                "reviewer không được có {name}"
            );
        }

        // Không có LSP gắn kèm thì `lsp` cũng bị gỡ (tối đa 7, tối thiểu 6).
        let without_lsp = child_registry(ToolRegistry::m1(), Some(SessionMode::Plan), 0, false);
        assert!(without_lsp.get("lsp").is_none());
        assert!(without_lsp.get("read_file").is_some());

        // Quy tắc độ sâu giữ nguyên: con thường ở độ sâu 1 mất `spawn_agent`
        // nhưng giữ phần còn lại của registry cha.
        let deep_child = child_registry(ToolRegistry::m1(), None, 1, true);
        assert!(deep_child.get("spawn_agent").is_none());
        assert!(deep_child.get("edit").is_some());
        let shallow_child = child_registry(ToolRegistry::m1(), None, 0, true);
        assert!(shallow_child.get("spawn_agent").is_some());
    }

    #[test]
    fn review_registry_is_exactly_read_only_tools() {
        use windagent_agent::tools::REVIEW_TOOL_NAMES;

        let mut expected: Vec<String> = REVIEW_TOOL_NAMES
            .iter()
            .map(|name| name.to_string())
            .collect();
        expected.sort();

        // Không LSP gắn kèm: đúng 6 công cụ lõi của hồ sơ Review.
        let without_lsp = child_registry(ToolRegistry::m1(), Some(SessionMode::Plan), 0, false);
        let mut names = without_lsp.names();
        names.sort();
        assert_eq!(names, expected, "reviewer thuần phải đúng tập Review");

        // Có LSP gắn kèm: thêm đúng `lsp`, không thêm gì khác (tối đa 7).
        let mut expected_lsp = expected.clone();
        expected_lsp.push("lsp".to_string());
        expected_lsp.sort();
        let with_lsp = child_registry(ToolRegistry::m1(), Some(SessionMode::Plan), 0, true);
        let mut names = with_lsp.names();
        names.sort();
        assert_eq!(names, expected_lsp);
        assert_eq!(with_lsp.profile(), ToolProfile::Review);
        assert!(with_lsp.get("request_review").is_none());
    }

    #[test]
    fn review_limits_default_and_override() {
        // Mặc định L3: 20 bước / 420 giây, hồ sơ Review.
        assert_eq!(
            review_limits(SpawnLimits::default()),
            SpawnLimits {
                max_steps: Some(20),
                timeout_s: Some(420),
                profile: Some(ToolProfile::Review),
            }
        );
        // Giá trị tường minh trong trần được giữ; hồ sơ luôn bị ép Review.
        let kept = review_limits(SpawnLimits {
            max_steps: Some(7),
            timeout_s: Some(61),
            profile: None,
        });
        assert_eq!(kept.max_steps, Some(7));
        assert_eq!(kept.timeout_s, Some(61));
        assert_eq!(kept.profile, Some(ToolProfile::Review));
        // Ngoài trần 40/900 bị kẹp.
        let clamped = review_limits(SpawnLimits {
            max_steps: Some(999),
            timeout_s: Some(99_999),
            profile: Some(ToolProfile::Interactive),
        });
        assert_eq!(clamped.max_steps, Some(40));
        assert_eq!(clamped.timeout_s, Some(900));

        // Deadline suy ra cùng limits: review 420 giây mặc định; con thường
        // không đặt timeout thì không deadline.
        assert_eq!(
            child_deadline(Some(SessionMode::Plan), true, SpawnLimits::default()),
            Some(Duration::from_secs(420))
        );
        assert_eq!(child_deadline(None, false, SpawnLimits::default()), None);
        // Con thường mang timeout tường minh thì deadline theo đúng giá trị đó.
        assert_eq!(
            child_deadline(
                None,
                false,
                SpawnLimits {
                    max_steps: None,
                    timeout_s: Some(90),
                    profile: None,
                }
            ),
            Some(Duration::from_secs(90))
        );
    }

    #[tokio::test]
    async fn run_with_deadline_cancels_a_stuck_future() {
        // Future không bao giờ xong bị dừng đúng ở deadline.
        let never = std::future::pending::<i32>();
        tokio::pin!(never);
        let wait = wait_with_deadline(
            never.as_mut(),
            &CancellationToken::new(),
            Some(Duration::from_millis(20)),
        )
        .await;
        assert!(
            matches!(wait, DeadlineWait::TimedOut),
            "future treo phải hết hạn ở deadline"
        );

        // Future xong trước deadline trả giá trị của nó.
        let ready = std::future::ready(7);
        tokio::pin!(ready);
        let wait = wait_with_deadline(
            ready.as_mut(),
            &CancellationToken::new(),
            Some(Duration::from_secs(5)),
        )
        .await;
        assert!(
            matches!(wait, DeadlineWait::Done(7)),
            "future đã xong phải trả Done"
        );

        // Token hủy (không deadline) vẫn thắng future treo.
        let never = std::future::pending::<i32>();
        tokio::pin!(never);
        let token = CancellationToken::new();
        token.cancel();
        let wait = wait_with_deadline(never.as_mut(), &token, None).await;
        assert!(
            matches!(wait, DeadlineWait::Cancelled),
            "cancel phải thắng khi chưa có kết quả"
        );
    }

    #[test]
    fn workspace_diff_degrades_without_git_repo_and_splits_files() {
        // Thư mục tạm không phải git repo: suy giảm thành rỗng kèm note.
        let dir = tempfile::tempdir().expect("temp dir");
        let diff = workspace_diff(dir.path());
        assert!(diff.files.is_empty(), "{diff:?}");
        assert!(
            diff.note
                .as_deref()
                .is_some_and(|note| note.contains("git diff unavailable")),
            "{:?}",
            diff.note
        );

        // Tách theo header `diff --git a/<path> b/<path>`.
        let text = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1 @@\n-old\n+new\ndiff --git a/src/b.rs b/src/b.rs\nnew file\n";
        let files = split_diff_files(text);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].path, "src/a.rs");
        assert!(files[0].text.contains("+new"), "{}", files[0].text);
        assert_eq!(files[1].path, "src/b.rs");
    }
}

#[cfg(all(test, windows))]
mod merge_tests {
    use super::*;
    use std::os::windows::process::CommandExt;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x01binary-one\xff";
    const PNG_TWO: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x02binary-two\xfe";
    const PYC: &[u8] = b"\xcb\x0d\x0d\x0a\x00\x00\x00\x00\xe3\x01";

    struct Fixture {
        _temp: tempfile::TempDir,
        root: PathBuf,
        state: Arc<HostState>,
        main: Arc<Workspace>,
        worktree: Worktree,
    }

    fn git(root: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .creation_flags(0x0800_0000)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "-c",
                "core.autocrlf=false",
            ])
            .args(args)
            .current_dir(root)
            .output()
            .expect("git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn write(root: &Path, relative: &str, bytes: &[u8]) {
        let target = root.join(relative);
        std::fs::create_dir_all(target.parent().expect("parent")).expect("mkdir");
        std::fs::write(target, bytes).expect("write");
    }

    async fn fixture(files: &[(&str, &[u8])]) -> Fixture {
        let temp = tempfile::tempdir().expect("temp");
        let root = temp.path().join("repo");
        for (relative, bytes) in files {
            write(&root, relative, bytes);
        }
        git(&root, &["init", "--quiet", "-b", "main"]);
        git(&root, &["config", "core.autocrlf", "false"]);
        git(&root, &["add", "-f", "."]);
        git(&root, &["commit", "--quiet", "-m", "init"]);
        let paths = crate::memory::HostPaths::from_root(
            windagent_protocol::Profile::Dev,
            &temp.path().join("profile"),
        )
        .expect("host paths");
        let state = HostState::new(paths).expect("HostState");
        let main = state.registry.open(&root).expect("open workspace");
        let worktree = create_worktree_from_head(
            &state,
            &main,
            &uuid::Uuid::new_v4().to_string(),
            &CancellationToken::new(),
        )
        .await
        .expect("worktree");
        Fixture {
            _temp: temp,
            root,
            state,
            main,
            worktree,
        }
    }

    async fn merge(fixture: &Fixture) -> Result<MergedWorktree, String> {
        merge_worktree_changes(
            &fixture.state,
            &fixture.main,
            &fixture.worktree,
            windagent_workspace::ChangeSetMeta::default(),
        )
        .await
    }

    #[tokio::test]
    async fn merge_keeps_new_binary_files_and_leaves_python_caches_behind() {
        let fixture = fixture(&[("readme.txt", b"hello\n")]).await;
        let work = &fixture.worktree.path;
        write(work, "solution.py", b"print('ok')\n");
        write(work, "__pycache__/solution.cpython-312.pyc", PYC);
        write(work, "pkg/__pycache__/mod.cpython-312.pyc", PYC);
        write(work, "stray.pyc", PYC);
        write(work, "chart.png", PNG);
        let merged = merge(&fixture).await.expect("merge");
        assert_eq!(merged.paths, ["chart.png", "solution.py"]);
        assert_eq!(std::fs::read(fixture.root.join("chart.png")).unwrap(), PNG);
        assert!(fixture.root.join("solution.py").exists());
        assert!(!fixture.root.join("__pycache__").exists());
        assert!(!fixture.root.join("pkg").exists());
        assert!(!fixture.root.join("stray.pyc").exists());
    }

    #[tokio::test]
    async fn merge_with_only_caches_records_no_changeset() {
        let fixture = fixture(&[("readme.txt", b"hello\n")]).await;
        write(&fixture.worktree.path, "__pycache__/a.cpython-312.pyc", PYC);
        let merged = merge(&fixture).await.expect("merge");
        assert!(merged.changeset.is_none());
    }

    #[tokio::test]
    async fn binary_update_and_delete_merge_and_revert_restores_bytes() {
        let fixture = fixture(&[
            ("logo.png", PNG),
            ("old.bin", PYC),
            ("readme.txt", b"a\r\n"),
        ])
        .await;
        let work = &fixture.worktree.path;
        write(work, "logo.png", PNG_TWO);
        std::fs::remove_file(work.join("old.bin")).unwrap();
        write(work, "report.docx", PNG);
        write(work, "readme.txt", b"b\n");
        let merged = merge(&fixture).await.expect("merge");
        assert_eq!(
            merged.paths,
            ["logo.png", "old.bin", "readme.txt", "report.docx"]
        );
        // Tệp văn bản vẫn giữ kiểu xuống dòng của workspace chính.
        assert_eq!(
            std::fs::read(fixture.root.join("readme.txt")).unwrap(),
            b"b\r\n"
        );
        assert_eq!(
            std::fs::read(fixture.root.join("logo.png")).unwrap(),
            PNG_TWO
        );
        assert!(!fixture.root.join("old.bin").exists());

        let id = merged.changeset.expect("changeset").id;
        revert_changeset(&fixture.state, &fixture.main, &id)
            .await
            .expect("revert");
        assert_eq!(std::fs::read(fixture.root.join("logo.png")).unwrap(), PNG);
        assert_eq!(std::fs::read(fixture.root.join("old.bin")).unwrap(), PYC);
        assert!(!fixture.root.join("report.docx").exists());
        assert_eq!(
            std::fs::read(fixture.root.join("readme.txt")).unwrap(),
            b"a\r\n"
        );
    }

    #[tokio::test]
    async fn tracked_cache_files_are_merged_like_any_other_file() {
        let fixture = fixture(&[("__pycache__/kept.cpython-312.pyc", PYC)]).await;
        let work = &fixture.worktree.path;
        write(work, "__pycache__/kept.cpython-312.pyc", PNG);
        write(work, "__pycache__/fresh.cpython-312.pyc", PYC);
        let merged = merge(&fixture).await.expect("merge");
        assert_eq!(merged.paths, ["__pycache__/kept.cpython-312.pyc"]);
        assert_eq!(
            std::fs::read(fixture.root.join("__pycache__/kept.cpython-312.pyc")).unwrap(),
            PNG
        );
    }

    #[tokio::test]
    async fn binary_changed_on_both_sides_is_a_conflict_and_nothing_is_merged() {
        let fixture = fixture(&[("logo.png", PNG), ("readme.txt", b"a\n")]).await;
        let work = &fixture.worktree.path;
        write(work, "logo.png", PNG_TWO);
        write(work, "solution.py", b"print('ok')\n");
        write(&fixture.root, "logo.png", PYC);
        let Err(error) = merge(&fixture).await else {
            panic!("expected a conflict");
        };
        assert!(error.contains("Xung đột: logo.png"), "{error}");
        assert_eq!(std::fs::read(fixture.root.join("logo.png")).unwrap(), PYC);
        assert!(!fixture.root.join("solution.py").exists());
        assert!(work.join("solution.py").exists());
    }
}
