//! `spawn_agent` host service: child sessions, worktree isolation and external
//! agent runs (DES-G3-033/034, ADR-G3-008, SEC-G3-008).
//!
//! Child sessions are real `SessionActor`s: their `session/update`s stream to
//! the UI and their item rows index. Worktree runs use a temporary workspace and
//! merge back as one reviewable ChangeSet.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;
use windagent_agent::{
    AgentTarget, ExternalContext, ExternalLoopback, Isolation, RunSpec, RunStatus, Session, Shell,
    SpawnOutcome, SpawnRequest, SubagentService, ToolRegistry, TurnOutcome,
    external::{self, AgentVersion},
    run_command,
};
use windagent_gateway::LoopbackRun;
use windagent_protocol::v3::{
    AcpAgentConfig, ChangeSource, ItemId, ModelRef, TurnId, TurnState, WorkspaceId,
};
use windagent_store::{AuditKind, AuditRecord};
use windagent_workspace::{
    ChangeSetDraft, Edit, Snapshot, Workspace, WorkspaceError, diff, record_external_changes,
    snapshot, snapshot_with,
};

use crate::actors::SessionActor;
use crate::state::HostState;

/// Workspaces above these limits must use worktree isolation (DES-G3-034).
pub const MAX_SHARED_FILES: usize = 20_000;
pub const MAX_SHARED_BYTES: u64 = 500 * 1024 * 1024;
const MERGE_TITLE: &str = "Agent con";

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
        let state = self.state()?;
        let parent = Arc::clone(&request.parent);
        let parent_turn = request.parent_turn_id.clone();
        let depth = session_depth(&state, &parent);
        let (version_label, external_settings) = match &request.target {
            AgentTarget::Internal => (None, None),
            AgentTarget::External(name) => {
                ensure_enabled(&state, name)?;
                let settings = state.settings_snapshot();
                let config = external_config(&settings, name)?;
                (Some(config.1.raw.clone()), Some(config))
            }
        };
        if request.target == AgentTarget::Internal && depth >= 2 {
            return Err("Agent con đã ở độ sâu tối đa; không thể tạo thêm agent con.".to_string());
        }
        if let Some(reference) = &request.model_ref
            && crate::state::protocol_of(&state, reference).is_none()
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
            Some(create_worktree(&state, &base_workspace, &request.task).await?)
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
        state.register_session(Arc::clone(&actor));
        let mut registry = parent
            .tool_registry()
            .unwrap_or_else(|_| ToolRegistry::m1());
        if depth + 1 >= 2 {
            registry = registry.without("spawn_agent");
        }
        let _ = actor.session.set_tools(registry);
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

        let outcome = match &request.target {
            AgentTarget::Internal => {
                self.run_internal(&state, &actor, &request, &parent_turn)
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
            let merge = merge_worktree(
                &state,
                &base_workspace,
                &worktree,
                &actor,
                &request,
                &parent_turn,
            )
            .await;
            cleanup_worktree(&state, &worktree).await;
            match merge {
                Ok(report) => {
                    if !report.is_empty() {
                        text.push('\n');
                        text.push_str(&report);
                    }
                }
                Err(error) => {
                    status = "failed".to_string();
                    text.push_str(&format!("\nKhông gộp được worktree: {error}"));
                }
            }
        }
        let untrusted_source = untrusted_source(&request.target);
        if cancelled {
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

    async fn run_internal(
        &self,
        state: &Arc<HostState>,
        actor: &Arc<SessionActor>,
        request: &SpawnRequest,
        parent_turn: &TurnId,
    ) -> Result<ChildResult, String> {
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
        let session = Arc::clone(&actor.session);
        let gateway = Arc::clone(&state.gateway);
        let actor_for_task = Arc::clone(actor);
        let run_turn = turn.clone();
        let mut task = tokio::spawn(async move {
            let outcome = session.run_turn(&run_turn, gateway).await;
            let _ = session.flush().await;
            actor_for_task.index_now().await;
            outcome
        });
        let result = tokio::select! {
            result = &mut task => result,
            () = request.cancel.cancelled() => {
                let _ = actor.session.cancel(Some(&turn)).await;
                match tokio::time::timeout(Duration::from_secs(5), &mut task).await {
                    Ok(result) => result,
                    Err(_) => return Ok(ChildResult::cancelled()),
                }
            }
        };
        let outcome: TurnOutcome = result
            .map_err(|error| format!("task agent con lỗi: {error}"))?
            .map_err(|error| error.to_string())?;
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
        state: &Arc<HostState>,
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
                background: None,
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

fn ensure_enabled(state: &HostState, name: &str) -> Result<(), String> {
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
    state: &HostState,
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

struct Worktree {
    path: PathBuf,
    workspace: Arc<Workspace>,
    workspace_id: WorkspaceId,
    /// Clean HEAD state captured right after `git worktree add`.
    before: Snapshot,
}

async fn run_git(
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

async fn create_worktree(
    state: &Arc<HostState>,
    base: &Arc<Workspace>,
    task: &str,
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
    let id = uuid::Uuid::new_v4().to_string();
    let parent = state.profile_root.root().join("worktrees");
    std::fs::create_dir_all(&parent).map_err(|error| error.to_string())?;
    let path = parent.join(&id);
    let added = run_git(
        &root,
        &[
            "worktree",
            "add",
            path.to_string_lossy().as_ref(),
            "HEAD",
            "--detach",
        ],
        CancellationToken::new(),
    )
    .await?;
    if !matches!(added.status, RunStatus::Exited { code: 0 }) {
        return Err(format!(
            "git worktree add thất bại: {}{}",
            added.head.trim(),
            added.tail.trim()
        ));
    }
    let workspace = state
        .registry
        .open(&path)
        .map_err(|error| error.to_string())?;
    let _ = task;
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
    })
}

async fn cleanup_worktree(state: &Arc<HostState>, worktree: &Worktree) {
    // Stop the worktree's language servers and processes first (DES-G5-207):
    // their working directory is inside the worktree.
    state.lsp.close_workspace(&worktree.workspace_id).await;
    state
        .supervisor
        .stop_workspace(worktree.workspace_id.as_str());
    // `git worktree remove --force` from the main repository; the temp
    // workspace root is the worktree itself, so run git with `-C <main>`.
    let _ = run_git(
        worktree.workspace.display_root(),
        &[
            "worktree",
            "remove",
            "--force",
            worktree.path.to_string_lossy().as_ref(),
        ],
        CancellationToken::new(),
    )
    .await;
    if worktree.path.exists() {
        let _ = std::fs::remove_dir_all(&worktree.path);
    }
    let _ = state.registry.close(&worktree.workspace_id);
}

/// Merges the worktree diff into the main workspace as one ChangeSet, runs the
/// configured check command and rolls the ChangeSet back when it fails.
async fn merge_worktree(
    state: &Arc<HostState>,
    main: &Arc<Workspace>,
    worktree: &Worktree,
    child: &Arc<SessionActor>,
    request: &SpawnRequest,
    parent_turn: &TurnId,
) -> Result<String, String> {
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
    let changes = diff(&worktree.before, &after);
    if changes.is_empty() {
        return Ok(String::new());
    }
    let mut draft =
        ChangeSetDraft::new(Arc::clone(main)).meta(windagent_workspace::ChangeSetMeta {
            source: ChangeSource::Subagent,
            session_id: Some(child.session.id().clone()),
            turn_id: Some(parent_turn.clone()),
            tool_call_id: Some(request.tool_call_id.clone()),
        });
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
                let content = read_utf8(&work_path)?;
                draft = draft
                    .create(&change.path, content)
                    .map_err(|error| error.to_string())?;
            }
            windagent_workspace::FileChangeKind::Updated => {
                let content = read_utf8(&work_path)?;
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
                    .update(&change.path, &version, Edit::Text(content))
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
    let committed = main
        .commit(changeset.clone())
        .await
        .map_err(|error| format!("xung đột khi gộp: {error}"))?;
    // The merge is a parent-level action, so its `changeset_applied` event is
    // on the parent turn; the ChangeSet still carries the child session id.
    let _ = request.parent.record_changeset(&changeset).await;
    let settings = state.settings_snapshot();
    let mut report = format!(
        "Đã gộp worktree thành ChangeSet {} ({} tệp): {}",
        committed.id,
        paths.len(),
        paths.join(", ")
    );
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
            return Ok(report);
        }
        if check.exit_code != Some(0) {
            let tail = check.tail.trim();
            report.push_str(&format!(
                "\nLệnh kiểm tra thất bại (mã {:?}); đã hoàn tác ChangeSet.\n{}",
                check.exit_code, tail
            ));
            revert_changeset(state, main, &changeset_id).await?;
            return Ok(report);
        }
        report.push_str("\nLệnh kiểm tra đạt.");
    }
    Ok(report)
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

fn read_utf8(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    String::from_utf8(bytes)
        .map_err(|_| format!("Tệp nhị phân không gộp được tự động: {}", path.display()))
}
