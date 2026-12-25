//! Real background-run executor behind the H1 [`RunExecutor`] trait
//! (TASK-G5-016, DES-G5-306..309, SEC-G5-101..104, ADR-G5-010/012 D3).
//!
//! One claimed attempt becomes a real session: optional worktree from HEAD
//! (registry `creating -> ready -> merging -> discarded`), a fresh session
//! stamped with the background guard, the snapshot prompt as first turn,
//! turn-start checkpoint as rollback point, per-run caps, ChangeSet merge
//! on completion, and `needs_approval` when the guard stops an action.

use std::{
    collections::{HashMap, HashSet},
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex, RwLock, Weak},
    time::Duration,
};

use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_agent::session::permission::{BackgroundOptions, BackgroundVerdict};
use windagent_agent::summary::{BACKGROUND_TOKEN_CAP_MARKER, BACKGROUND_TURN_CAP_MARKER};
use windagent_audit::{AuditKind, AuditRecord};
use windagent_clock::now_ms;
use windagent_gateway_api::Budget;
use windagent_net::{IpClass, classify_ip};
use windagent_policy::ask::{normalize_detail, pending_for_action, redact_detail};
use windagent_policy::{
    Action, AgentKind, CanonicalPath, CommandContext, Decision, Shell, classify, is_protected_path,
    is_secret_path,
};
use windagent_policy_api::PermissionCategory;
use windagent_redaction::redact_secrets;
use windagent_run::{ClaimedRun, RunError, RunExecutor, RunRow, SettleFields, WorktreeRow};
use windagent_run_api::{MergeState, PendingApproval, RunIsolation};
use windagent_schedule::ScheduleRow;
use windagent_scm_api::WorktreeState;
use windagent_session_api::{ContentBlock, TurnState};
use windagent_text::sha256_hex;
use windagent_types::{EmployeeId, ModelRef, RunId, RunState, ScheduleId, SessionId, WorkspaceId};
use windagent_workspace::Workspace;
use windagent_workspace_api::ChangeSource;

use crate::scheduler::Schedules;
use crate::scheduler::company_orch::{self, HeartbeatOutcome};
use windagent_host_orchestration::runs::approvals::emit_approvals_changed;
use windagent_host_orchestration::runs::worktrees::{discard_worktree_by_id, is_reparse_point};
use windagent_host_sessions::sessions::SessionActor;
use windagent_host_sessions::subagents::{
    Worktree, create_worktree_from_head, merge_worktree_changes,
};

const STOP_TIMEOUT: &str = "timeout";
const STOP_TOKEN_CAP: &str = "token cap";
const STOP_TURN_CAP: &str = "turn cap";
const STOP_CHECKPOINTS_DISABLED: &str = "checkpoints_disabled";

// ---------------------------------------------------------------------------
// Background permission evaluator (DES-G5-308 / SEC-G5-101)
// ---------------------------------------------------------------------------

/// Inputs the background table reads besides the action itself.
#[derive(Debug, Clone)]
pub struct GuardContext {
    pub delegate_agents: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub preapproved_keys: Vec<String>,
    pub workspace_root: CanonicalPath,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InternalVerdict {
    Allow,
    Deny(String),
    AutoAllow {
        pending: PendingApproval,
        audit_details: Option<Vec<String>>,
    },
    NeedsApproval(PendingApproval),
}

fn budget_period_key(period: windagent_gateway_api::BudgetPeriod) -> String {
    windagent_gateway_api::budget_period_key(period, windagent_platform::time::local_today())
}

fn budget_identity(budget: &windagent_gateway_api::Budget) -> String {
    windagent_gateway_api::budget_identity_at(budget, &budget_period_key(budget.period))
}

/// SHA-256 of the budget identity (budget id, scope,
/// provider, and concrete period bucket).
pub fn budget_action_key(budget: &Budget) -> String {
    sha256_hex(budget_identity(budget).as_bytes())
}

pub fn budget_pending(budget: &Budget, reason: &str) -> PendingApproval {
    PendingApproval {
        category: PermissionCategory::Budget,
        reason: redact_secrets(reason).0,
        details: format!(
            "budget_id={}\nscope={:?}\nscope_id={}\nperiod={:?}\nlimit_usd={}",
            budget.id,
            budget.scope,
            budget.scope_id.as_deref().unwrap_or(""),
            budget.period,
            budget.limit_usd
        ),
        action_key: budget_action_key(budget),
    }
}

pub fn delegate_contains(list: &[String], name: &str) -> bool {
    let bare = name.strip_prefix("acp:").unwrap_or(name);
    list.iter().any(|entry| {
        entry == name || entry == bare || entry.strip_prefix("acp:").unwrap_or(entry) == bare
    })
}

fn is_private_browser_url(input: &str) -> bool {
    // DNS names resolving to private addresses are a known limit: Chromium
    // resolves names at navigation time, independently of this URL check.
    let Ok(url) = url::Url::parse(input) else {
        return true;
    };
    match url.host() {
        Some(url::Host::Ipv4(ip)) => classify_ip(ip.into()) != IpClass::Public,
        Some(url::Host::Ipv6(ip)) => {
            ip.to_ipv4_mapped().is_some() || classify_ip(ip.into()) != IpClass::Public
        }
        Some(url::Host::Domain(host)) => {
            let host = host.trim_end_matches('.');
            !host.contains('.')
                || [".localhost", ".local", ".internal"]
                    .iter()
                    .any(|suffix| host.ends_with(suffix))
        }
        None => true,
    }
}

/// Only plain words and standalone quoted paths are accepted. The restrictive
/// character set excludes interpolation, expansions, redirection, shell
/// operators, wildcards and PowerShell provider/stream syntax.
fn delete_words(shell: Shell, line: &str) -> Option<Vec<(&str, bool)>> {
    if line
        .chars()
        .any(|c| !c.is_ascii() || (c.is_ascii_control() && c != '\t'))
    {
        return None;
    }
    let mut words = Vec::new();
    let mut rest = line.trim_start();
    while !rest.is_empty() {
        let quoted = rest.starts_with('"') || (shell == Shell::Pwsh && rest.starts_with('\''));
        let (word, tail) = if quoted {
            let quote = rest.as_bytes()[0] as char;
            let (word, tail) = rest[1..].split_once(quote)?;
            if !tail.is_empty() && !tail.starts_with([' ', '\t']) {
                return None;
            }
            (word, tail)
        } else {
            rest.split_at(rest.find([' ', '\t']).unwrap_or(rest.len()))
        };
        if word.is_empty()
            || !word
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || " _.-:/\\~".contains(c))
            || (words.is_empty() && quoted)
        {
            return None;
        }
        words.push((word, quoted));
        rest = tail.trim_start();
    }
    Some(words)
}

fn controlled_path(base: &Path, value: &str) -> Option<PathBuf> {
    use std::path::{Component, Prefix};
    let path = Path::new(value);
    if path.components().any(|part| match part {
        Component::Prefix(prefix) => !matches!(prefix.kind(), Prefix::Disk(_)),
        Component::ParentDir => true,
        Component::Normal(name) => name
            .to_str()
            .is_none_or(|name| name.ends_with(['.', ' ']) || name.contains(':')),
        _ => false,
    }) || (path.has_root() && !path.is_absolute())
        || (matches!(path.components().next(), Some(Component::Prefix(_))) && !path.is_absolute())
    {
        return None;
    }
    let candidate = base.join(path);
    // Refuse reparse points along the path as well as out-of-tree final
    // destinations. Windows canonicalize expands short (8.3) path names.
    for ancestor in candidate.ancestors().take_while(|path| *path != base) {
        let metadata = std::fs::symlink_metadata(ancestor).ok()?;
        if is_reparse_point(&metadata) {
            return None;
        }
    }
    candidate.canonicalize().ok()
}

fn simple_delete_targets(
    line: &str,
    shell: Shell,
    root: &Path,
    cwd: &Path,
    secret_dirs: &[CanonicalPath],
    profile: &Path,
) -> Option<Vec<String>> {
    let display_root = root.to_string_lossy();
    let root = root.canonicalize().ok()?;
    let cwd = cwd.canonicalize().ok()?;
    if !cwd.starts_with(&root) {
        return None;
    }
    let words = delete_words(shell, line)?;
    let ((command, _), args) = words.split_first()?;
    let command = command.to_ascii_lowercase();
    let file_only = match (shell, command.as_str()) {
        (Shell::Pwsh, "remove-item" | "rm" | "ri" | "del" | "erase" | "rmdir" | "rd") => false,
        (Shell::Cmd, "del" | "erase") => true,
        (Shell::Cmd, "rd" | "rmdir") => false,
        _ => return None,
    };
    let mut targets = Vec::new();
    for &(arg, quoted) in args {
        let lower = arg.to_ascii_lowercase();
        match (shell, lower.as_str()) {
            (Shell::Pwsh, "-literalpath" | "-path" | "-force") | (Shell::Cmd, "/q" | "/f")
                if !quoted && targets.is_empty() =>
            {
                continue;
            }
            _ if arg.starts_with(['-', '/', '~']) => return None,
            _ => {}
        }
        // PowerShell's grammar for lists requires commas. An additional bare
        // word could bind to a different parameter such as -Filter.
        if shell == Shell::Pwsh && !targets.is_empty() {
            return None;
        }
        let path = controlled_path(&cwd, arg)?;
        let relative = path.strip_prefix(&root).ok()?;
        let metadata = path.metadata().ok()?;
        let display = windagent_platform::fs::final_path_display(&path).ok()?;
        let display = display.to_string_lossy();
        if relative.as_os_str().is_empty()
            || is_secret_path(&display, secret_dirs)
            || is_protected_path(&display, &profile.to_string_lossy(), &display_root)
            || (!metadata.is_file()
                && (file_only || !metadata.is_dir() || path.read_dir().ok()?.next().is_some()))
        {
            return None;
        }
        targets.push(redact_detail(
            &relative.to_string_lossy().replace('\\', "/"),
        ));
    }
    (!targets.is_empty()).then_some(targets)
}

pub fn evaluate_background(
    action: &Action,
    decision: &Decision,
    ctx: &GuardContext,
    session: Option<&windagent_agent::session::Session>,
    args: &serde_json::Value,
    tool: &str,
) -> InternalVerdict {
    let (category, reason, details) = match (decision, action) {
        (Decision::Deny { reason }, _) => return InternalVerdict::Deny(reason.clone()),
        (Decision::Allow, Action::BrowserOpen { url, .. }) if is_private_browser_url(url) => (
            PermissionCategory::PrivateNetwork,
            "Địa chỉ mạng nội bộ hoặc không công khai.",
            vec![url.clone()],
        ),
        (Decision::Allow, Action::ExternalToolCall { server, tool, .. })
            if !ctx.mcp_servers.contains(server) =>
        {
            (
                PermissionCategory::ExternalAgent,
                "Máy chủ MCP nằm ngoài danh sách cho phép của lịch chạy nền.",
                vec![format!("{server}/{tool}")],
            )
        }
        (
            Decision::Allow,
            Action::SpawnAgent {
                kind: AgentKind::External(name),
                ..
            },
        ) if !delegate_contains(&ctx.delegate_agents, name) => (
            PermissionCategory::ExternalAgent,
            "Agent ngoài chưa được khai báo cho lịch chạy nền này.",
            vec![name.clone()],
        ),
        (Decision::Allow, _) => return InternalVerdict::Allow,
        (
            Decision::Ask {
                category,
                reason,
                details,
            },
            _,
        ) => (*category, reason.as_str(), details.clone()),
    };
    let root = session.map_or_else(
        || ctx.workspace_root.clone(),
        |session| CanonicalPath::new(&session.workspace().display_root().to_string_lossy()),
    );
    let mut normalized: Vec<String> = details
        .iter()
        .map(|detail| normalize_detail(detail, &root))
        .collect();
    if let Action::RunCommand {
        shell: Shell::Bash,
        command_line,
        ..
    } = action
    {
        let cwd = args
            .get("cwd")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(".");
        normalized.push(format!("Git Bash (job_only) · cwd = {cwd}\n{command_line}"));
    }
    let pending = pending_for_action(category, reason, &details, action, &root, args, tool);
    if ctx.preapproved_keys.contains(&pending.action_key) {
        return InternalVerdict::AutoAllow {
            pending,
            audit_details: None,
        };
    }
    let audit_details = match action {
        Action::DeleteFile { facts, .. }
            if category == PermissionCategory::Delete
                && facts.inside_workspace
                && !facts.is_secret =>
        {
            Some(
                normalized
                    .iter()
                    .map(|detail| redact_detail(detail))
                    .collect(),
            )
        }
        Action::RunCommand {
            command_line,
            shell,
            cwd,
            workspace_root,
            secret_dirs,
            network,
            checked_read,
        } if category == PermissionCategory::Delete && cwd.inside_workspace && !network => {
            let classified = classify(
                command_line,
                *shell,
                &CommandContext {
                    workspace_root,
                    secret_dirs,
                },
            );
            if !classified.dynamic
                && !classified.matches.is_empty()
                && classified
                    .matches
                    .iter()
                    .all(|item| item.category == PermissionCategory::Delete)
            {
                session.and_then(|session| {
                    let workspace = session.workspace();
                    let root = workspace.display_root();
                    let requested = args
                        .get("cwd")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or(".");
                    let cwd = workspace.resolve(requested, None).ok()?;
                    simple_delete_targets(
                        command_line,
                        *shell,
                        root,
                        &cwd.absolute,
                        secret_dirs,
                        workspace.profile().root(),
                    )
                })
            } else {
                None
            }
        }
        Action::SpawnAgent {
            kind: AgentKind::External(name),
            ..
        } if tool != "acp_permission" && delegate_contains(&ctx.delegate_agents, name) => {
            return InternalVerdict::Allow;
        }
        _ => None,
    };
    match audit_details {
        Some(details) => InternalVerdict::AutoAllow {
            pending,
            audit_details: Some(details),
        },
        None => InternalVerdict::NeedsApproval(pending),
    }
}

/// Host guard installed on background sessions.
pub struct HostBackgroundGuard {
    state: Weak<Schedules>,
    run_id: RunId,
    schedule_id: ScheduleId,
    ctx: GuardContext,
    approved_budget_identities: Vec<String>,
}

impl windagent_agent::session::permission::BackgroundGuard for HostBackgroundGuard {
    fn on_decision<'a>(
        &'a self,
        session: &'a windagent_agent::session::Session,
        action: &'a Action,
        decision: &'a Decision,
        args: &'a serde_json::Value,
        tool: &'a str,
    ) -> futures_util::future::BoxFuture<'a, BackgroundVerdict> {
        Box::pin(async move {
            match evaluate_background(action, decision, &self.ctx, Some(session), args, tool) {
                InternalVerdict::Allow => BackgroundVerdict::Allow,
                InternalVerdict::Deny(reason) => BackgroundVerdict::Deny(reason),
                InternalVerdict::NeedsApproval(pending) => {
                    BackgroundVerdict::NeedsApproval(pending)
                }
                InternalVerdict::AutoAllow {
                    mut pending,
                    audit_details,
                } => {
                    if let Some(details) = audit_details {
                        let saved = if let Some(state) = self.state.upgrade() {
                            state
                                .audit
                                .append(AuditRecord::new(
                                    AuditKind::BackgroundAutoAllow,
                                    json!({
                                        "run_id": self.run_id.as_str(),
                                        "schedule_id": self.schedule_id.as_str(),
                                        "session_id": session.id().as_str(),
                                        "category": pending.category,
                                        "reason": pending.reason,
                                        "details": details,
                                    }),
                                ))
                                .is_ok()
                                && state.audit.flush().await.is_ok()
                        } else {
                            false
                        };
                        if !saved {
                            pending
                                .reason
                                .push_str(" Không ghi được bản kiểm toán tự duyệt.");
                            return BackgroundVerdict::NeedsApproval(pending);
                        }
                    }
                    BackgroundVerdict::AutoAllow
                }
            }
        })
    }

    fn approved_budget_identities(&self) -> Vec<String> {
        self.approved_budget_identities.clone()
    }

    fn delegate_declared(&self, agent: &str) -> bool {
        delegate_contains(&self.ctx.delegate_agents, agent)
    }

    fn on_budget_exhausted<'a>(
        &'a self,
        budget: Option<&'a Budget>,
        reason: &'a str,
    ) -> futures_util::future::BoxFuture<'a, BackgroundVerdict> {
        Box::pin(async move {
            let Some(budget) = budget else {
                return BackgroundVerdict::Allow;
            };
            let pending = budget_pending(budget, reason);
            if self.ctx.preapproved_keys.contains(&pending.action_key) {
                return BackgroundVerdict::AutoAllow;
            }
            BackgroundVerdict::NeedsApproval(pending)
        })
    }
}

// ---------------------------------------------------------------------------
// Executor
// ---------------------------------------------------------------------------

struct ExecutorInner {
    state: RwLock<Option<Weak<Schedules>>>,
    active: Mutex<HashMap<String, CancellationToken>>,
}

#[derive(Clone)]
pub struct BackgroundExecutor {
    inner: Arc<ExecutorInner>,
}

impl Default for BackgroundExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl BackgroundExecutor {
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(ExecutorInner {
                state: RwLock::new(None),
                active: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Binds the executor to the host state once the `Arc<Schedules>`
    /// exists (the executor itself is stored inside the state).
    pub fn attach(&self, state: &Arc<Schedules>) {
        if let Ok(mut slot) = self.inner.state.write() {
            *slot = Some(Arc::downgrade(state));
        }
    }

    fn state(&self) -> Option<Arc<Schedules>> {
        self.inner
            .state
            .read()
            .ok()
            .and_then(|slot| slot.as_ref().and_then(Weak::upgrade))
    }
}

struct AttemptRegistration {
    inner: Arc<ExecutorInner>,
    token: String,
}

impl Drop for AttemptRegistration {
    fn drop(&mut self) {
        if let Ok(mut active) = self.inner.active.lock() {
            active.remove(&self.token);
        }
    }
}

fn owns_claim(state: &Schedules, run: &RunRow, token: &str) -> bool {
    state.scheduler.run_row(&run.id).is_ok_and(|current| {
        current.state == RunState::Running && current.claim_token.as_deref() == Some(token)
    })
}

async fn abort_attempt(state: &Arc<Schedules>, actor: &SessionActor, worktree_id: Option<&str>) {
    actor.cancel_running().await;
    actor.close_aborted().await;
    state.unregister_session(actor.session.id());
    if let Some(id) = worktree_id {
        let _ = discard_worktree_by_id(state, id).await;
    }
    state.drive_scheduler_tick();
}

impl RunExecutor for BackgroundExecutor {
    fn execute(
        &self,
        claimed: ClaimedRun,
    ) -> Pin<Box<dyn Future<Output = Option<SettleFields>> + Send + 'static>> {
        let executor = self.clone();
        Box::pin(async move { executor.run_attempt(claimed).await })
    }

    fn abandon(
        &self,
        _run_id: &RunId,
        claim_token: &str,
        session_id: Option<&SessionId>,
        worktree_id: Option<&str>,
    ) {
        if let Some(cancel) = self
            .inner
            .active
            .lock()
            .ok()
            .and_then(|map| map.get(claim_token).cloned())
        {
            cancel.cancel();
            return;
        }
        let Some(state) = self.state() else { return };
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let session_id = session_id.cloned();
        let worktree_id = worktree_id.map(str::to_string);
        tokio::spawn(async move {
            if let Some(session_id) = session_id
                && let Some(actor) = state.session(&session_id)
            {
                actor.cancel_running().await;
            }
            if let Some(worktree_id) = worktree_id {
                let _ = discard_worktree_by_id(&state, &worktree_id).await;
            }
        });
    }
}

fn failed_fields(error: String, stop_reason: &str) -> SettleFields {
    SettleFields {
        state: RunState::Failed,
        stop_reason: Some(stop_reason.to_string()),
        error: Some(error),
        ..Default::default()
    }
}

/// Hands one ready company task of the employee to a worker.
async fn company_heartbeat(
    state: &Arc<Schedules>,
    run: &RunRow,
    token: &str,
    schedule: &ScheduleRow,
    employee_id: &EmployeeId,
) -> SettleFields {
    let employee = state.scheduler.company.employee(employee_id).ok().flatten();
    let outcome = match employee {
        Some(employee) => {
            company_orch::dispatch_from_heartbeat(
                state,
                run,
                &employee,
                Some(&schedule.task_kinds),
                token,
            )
            .await
        }
        None => Ok(HeartbeatOutcome::NoWork),
    };
    let stop_reason = match outcome {
        Ok(HeartbeatOutcome::Dispatched) => "dispatched",
        Ok(HeartbeatOutcome::NoWork) => "no_work",
        Ok(HeartbeatOutcome::MakerCheckerViolation) => "maker_checker_violation",
        Err(error) => return failed_fields(error, "company_dispatch_failed"),
    };
    SettleFields {
        state: RunState::Done,
        stop_reason: Some(stop_reason.to_string()),
        ..Default::default()
    }
}

impl BackgroundExecutor {
    async fn run_attempt(&self, claimed: ClaimedRun) -> Option<SettleFields> {
        let run = claimed.run.clone();
        let token = claimed.claim_token.clone();
        let Some(state) = self.state() else {
            return Some(failed_fields(
                "runtime host đã đóng".to_string(),
                "host_gone",
            ));
        };
        let cancel = CancellationToken::new();
        self.inner
            .active
            .lock()
            .ok()?
            .insert(token.clone(), cancel.clone());
        let _registration = AttemptRegistration {
            inner: Arc::clone(&self.inner),
            token: token.clone(),
        };
        if !owns_claim(&state, &run, &token) {
            return None;
        }
        let settings = state.settings_snapshot();
        // One approval exempts exactly one retried attempt: keep the keys for
        // this attempt's guard, then consume them from the stored run so a
        // later attempt parks again for a fresh approval.
        let mut approved_budget_identities = Vec::new();
        let mut consumed_budget_keys = Vec::new();
        for budget in &settings.budgets {
            let action_key = budget_action_key(budget);
            if run.preapproved_keys.contains(&action_key) {
                approved_budget_identities.push(budget_identity(budget));
                consumed_budget_keys.push(action_key);
            }
        }
        if !consumed_budget_keys.is_empty()
            && let Err(error) =
                state
                    .work
                    .runs()
                    .consume_preapproved_keys(&run.id, &token, &consumed_budget_keys)
        {
            state.log.log(
                "budget_approval_consume_failed",
                json!({ "run_id": run.id.as_str(), "error": error.to_string() }),
            );
        }
        // A company schedule's run only hands one ready task to a worker: no
        // workspace, session or model call of its own.
        if let Ok(schedule) = state.scheduler.schedules.row(&run.schedule_id)
            && let Some(employee_id) = &schedule.employee_id
        {
            return Some(company_heartbeat(&state, &run, &token, &schedule, employee_id).await);
        }
        let background = settings.background.clone().unwrap_or_default();
        let cap_turns = run
            .per_run_max_turns
            .unwrap_or_else(|| background.per_run_max_turns.get());
        let cap_tokens = run
            .per_run_max_tokens
            .unwrap_or_else(|| background.per_run_max_tokens.get());
        let cap_timeout_secs = run
            .per_run_timeout_secs
            .unwrap_or_else(|| background.per_run_timeout_secs.get());
        let checkpoints_enabled = settings.checkpoints.clone().unwrap_or_default().enabled;
        if run.isolation == RunIsolation::Shared && !checkpoints_enabled {
            return Some(failed_fields(
                    "Checkpoint đã tắt trong cài đặt; run dùng chung không có điểm khôi phục nên từ chối khởi động. Hãy dùng isolation=worktree."
                        .to_string(),
                    STOP_CHECKPOINTS_DISABLED,
                ));
        }
        let main_actor = match state.ensure_workspace(&run.workspace_id).await {
            Ok(actor) => actor,
            Err(error) => {
                return Some(failed_fields(
                    format!("workspace không mở được: {}", error.as_str()),
                    "workspace_unavailable",
                ));
            }
        };
        let execution = &main_actor.execution_lock;
        let execution_guard = if run.isolation == RunIsolation::Shared {
            (
                None,
                Some(tokio::select! {
                    () = cancel.cancelled() => return None,
                    guard = execution.write() => guard,
                }),
            )
        } else {
            (
                Some(tokio::select! {
                    () = cancel.cancelled() => return None,
                    guard = execution.read() => guard,
                }),
                None,
            )
        };
        // Declared after `execution_guard` so it clears before the lock is
        // released; shared runs block orchestration shared workers (PH10).
        let _exclusive_holder = (run.isolation == RunIsolation::Shared)
            .then(|| main_actor.acquire_exclusive_holder(format!("run:{}", run.id)));
        if !owns_claim(&state, &run, &token) {
            return None;
        }
        let main_workspace = Arc::clone(&main_actor.workspace);
        let main_workspace_id = run.workspace_id.clone();

        // (1) Worktree via the registry when isolation=worktree.
        let mut worktree: Option<Worktree> = None;
        let mut worktree_id: Option<String> = None;
        let (exec_workspace, exec_workspace_id): (Arc<Workspace>, WorkspaceId) =
            if run.isolation == RunIsolation::Worktree {
                let wt_id = uuid::Uuid::new_v4().to_string();
                let wt_path = state.profile_root.root().join("worktrees").join(&wt_id);
                let now = now_ms();
                if let Err(error) = state
                    .scheduler
                    .store()
                    .runs()
                    .insert_worktree(&WorktreeRow {
                        worktree_id: wt_id.clone(),
                        run_id: Some(run.id.clone()),
                        workspace_id: Some(main_workspace_id.clone()),
                        path: wt_path.to_string_lossy().into_owned(),
                        base_head_sha: String::new(),
                        state: WorktreeState::Creating,
                        changeset_id: None,
                        created_at_ms: now,
                        finished_at_ms: None,
                    })
                {
                    return Some(failed_fields(error.to_string(), "worktree_registry_failed"));
                }
                if !state
                    .scheduler
                    .record_attempt_session(&run.id, &token, None, Some(&wt_id))
                {
                    let _ = state.scheduler.store().runs().delete_worktree(&wt_id);
                    return None;
                }
                match create_worktree_from_head(&state, &main_workspace, &wt_id, &cancel).await {
                    Ok(created) => {
                        let _ = state
                            .scheduler
                            .store()
                            .runs()
                            .set_worktree_base_sha(&wt_id, &created.base_head_sha);
                        let _ = state.scheduler.store().runs().update_worktree_state(
                            &wt_id,
                            WorktreeState::Ready,
                            None,
                            None,
                        );
                        // PH16: trạng thái setup + cảnh báo cấu hình trả về
                        // cho bên gọi qua `Worktree` và ghi log host.
                        state.log.log(
                            "worktree_ready",
                            json!({
                                "worktree_id": wt_id,
                                "setup_state": created.setup_state,
                                "setup_log_tail": created.setup_log_tail,
                                "warnings": created.config_warnings.len(),
                            }),
                        );
                        worktree_id = Some(wt_id);
                        let pair = (Arc::clone(&created.workspace), created.workspace_id.clone());
                        worktree = Some(created);
                        pair
                    }
                    Err(error) => {
                        if matches!(wt_path.try_exists(), Ok(false)) {
                            let _ = state.scheduler.store().runs().delete_worktree(&wt_id);
                        } else {
                            let _ = discard_worktree_by_id(&state, &wt_id).await;
                        }
                        return owns_claim(&state, &run, &token)
                            .then(|| failed_fields(error, "worktree_create_failed"));
                    }
                }
            } else {
                (Arc::clone(&main_workspace), main_workspace_id.clone())
            };

        if !owns_claim(&state, &run, &token) {
            if let Some(id) = &worktree_id {
                let _ = discard_worktree_by_id(&state, id).await;
            }
            return None;
        }

        // (2) Fresh session from the snapshot (model empty => auto preset).
        // SessionReuse is stored but not honoured yet: the schedules
        // table persists no per-schedule session id (sessions live on
        // run rows only), so Pinned/Thread behave exactly as Fresh
        // until a later phase adds that persistence.
        let model = run
            .model_ref
            .clone()
            .filter(|model| !model.is_auto())
            .unwrap_or_else(ModelRef::auto);
        let title = Some(format!("Run nền {}", run.id.as_str()));
        let actor_result = if worktree.is_some() {
            SessionActor::create_background(
                Arc::clone(&state),
                Arc::clone(&exec_workspace),
                model.clone(),
                title,
                Some(run.mode),
                main_actor.session_log_dir().ok().flatten(),
                Some(main_workspace_id.clone()),
            )
            .await
        } else {
            SessionActor::create_with_optional_context(
                Arc::clone(&state),
                Arc::clone(&main_actor),
                model.clone(),
                title,
                Some(run.mode),
                None,
            )
            .await
        };
        let actor = match actor_result {
            Ok(actor) => actor,
            Err(error) => {
                if let Some(id) = &worktree_id {
                    let _ = discard_worktree_by_id(&state, id).await;
                }
                return Some(failed_fields(
                    format!("không mở được phiên run: {}", error.as_str()),
                    "session_create_failed",
                ));
            }
        };
        state.register_session(Arc::clone(&actor));
        let session_id = actor.session.id().clone();
        if !state.scheduler.record_attempt_session(
            &run.id,
            &token,
            Some(&session_id),
            worktree_id.as_deref(),
        ) {
            abort_attempt(&state, &actor, worktree_id.as_deref()).await;
            return None;
        }
        let guard = Arc::new(HostBackgroundGuard {
            state: Arc::downgrade(&state),
            run_id: run.id.clone(),
            schedule_id: run.schedule_id.clone(),
            ctx: GuardContext {
                delegate_agents: run.delegate_agents.clone(),
                mcp_servers: run.mcp_servers.clone(),
                preapproved_keys: run.preapproved_keys.clone(),
                workspace_root: CanonicalPath::new(
                    &exec_workspace.display_root().to_string_lossy(),
                ),
            },
            approved_budget_identities,
        });
        actor.session.set_background_options(BackgroundOptions {
            guard,
            step_limit: usize::try_from(cap_turns).unwrap_or(usize::MAX),
            token_limit: cap_tokens,
            usage: Arc::default(),
        });

        // (3) Snapshot prompt as the first (only) turn.
        let mutation = state.run_mutation_lock.lock().await;
        if !owns_claim(&state, &run, &token) {
            drop(mutation);
            abort_attempt(&state, &actor, worktree_id.as_deref()).await;
            return None;
        }
        let turn = match actor
            .session
            .prompt(
                vec![ContentBlock::Text {
                    text: run.prompt.clone(),
                }],
                Some(model.clone()),
            )
            .await
        {
            Ok(turn) => turn,
            Err(error) => {
                drop(mutation);
                abort_attempt(&state, &actor, worktree_id.as_deref()).await;
                return Some(SettleFields {
                    session_id: Some(session_id),
                    worktree_id,
                    ..failed_fields(format!("không gửi được prompt: {error}"), "prompt_failed")
                });
            }
        };
        drop(mutation);

        // (4) Save the rollback point before any tool can run.
        actor.session.ensure_turn_start_checkpoint(&turn).await;
        let checkpoint_id = checkpoint_id_of(&state, &exec_workspace_id, &session_id, &turn).await;
        if !state.scheduler.record_attempt_details(
            &run.id,
            &token,
            Some(&session_id),
            worktree_id.as_deref(),
            checkpoint_id.as_deref(),
        ) {
            abort_attempt(&state, &actor, worktree_id.as_deref()).await;
            return None;
        }
        if run.isolation == RunIsolation::Shared && checkpoint_id.is_none() {
            abort_attempt(&state, &actor, None).await;
            return Some(failed_fields(
                "Không tạo được checkpoint đầu attempt.".to_string(),
                "checkpoint_failed",
            ));
        }

        // The timeout and claim-revocation paths both join the turn before cleanup.
        let timeout_dur = Duration::from_secs(cap_timeout_secs.max(1));
        let mut timed_out = false;
        let mut run_error = None;
        let turn_outcome = {
            use futures_util::FutureExt as _;
            let drive = std::panic::AssertUnwindSafe(
                actor.session.run_turn(&turn, Arc::clone(&state.gateway)),
            )
            .catch_unwind();
            tokio::pin!(drive);
            let turn_result = tokio::select! {
                biased;
                () = cancel.cancelled() => None,
                result = tokio::time::timeout(timeout_dur, &mut drive) => Some(result),
            };
            match turn_result {
                Some(Ok(Ok(Ok(outcome)))) => Some(outcome),
                Some(Ok(Ok(Err(error)))) => {
                    run_error = Some(error.to_string());
                    None
                }
                Some(Ok(Err(_))) => {
                    run_error = Some("Task lượt chạy bị panic.".to_string());
                    None
                }
                Some(Err(_)) | None => {
                    timed_out = turn_result.is_some();
                    let session = &actor.session;
                    let ended = session.cancel_driven(&turn, drive, Duration::from_secs(6));
                    if ended.await.is_none() {
                        state.supervisor.stop_session(session_id.as_str());
                    }
                    // Leaving this block drops the drive future before any
                    // checkpoint, merge or settlement can run.
                    None
                }
            }
        };
        let mutation = state.run_mutation_lock.lock().await;
        if !owns_claim(&state, &run, &token) {
            drop(mutation);
            abort_attempt(&state, &actor, worktree_id.as_deref()).await;
            return None;
        }
        let _ = actor.session.flush().await;
        actor.index_now().await;

        let turns_used = actor.session.model_call_count();
        let tokens_used = actor.session.total_tokens_used();
        let pending = actor.session.take_background_pending();
        let final_text = actor
            .session
            .final_assistant_message()
            .ok()
            .flatten()
            .map(|(_, text)| text)
            .unwrap_or_default();

        let mut fields = SettleFields {
            session_id: Some(session_id.clone()),
            checkpoint_id: checkpoint_id.clone(),
            worktree_id: worktree_id.clone(),
            turns_used: Some(turns_used),
            tokens_used: Some(tokens_used),
            ..Default::default()
        };

        // Background approval stop: persist pending, end the attempt here.
        if let Some(pending) = pending {
            fields.state = RunState::Failed;
            fields.stop_reason = Some("needs_approval".to_string());
            fields.error = Some(format!("Cần duyệt: {}", pending.reason));
            let summary = format!(
                "Run nền dừng ở needs_approval ({:?}): {}\n{}",
                pending.category,
                pending.reason,
                truncate(&final_text, 500)
            );
            if let Ok(item_id) = actor.session.record_run_summary(summary, &turn).await {
                fields.summary_item_id = Some(item_id);
            }
            let _ = actor.session.flush().await;
            actor.index_now().await;
            actor.close_aborted().await;
            state.unregister_session(&session_id);
            drop(execution_guard);
            match state
                .scheduler
                .request_approval(&run.id, &token, &pending, &fields)
            {
                Ok(_) => emit_approvals_changed(&state).await,
                Err(RunError::ClaimLost { .. }) => {
                    if let Some(id) = &worktree_id {
                        let _ = discard_worktree_by_id(&state, id).await;
                    }
                }
                Err(error) => {
                    state.log.log(
                        "background_request_approval_failed",
                        json!({ "run_id": run.id.as_str(), "error": error.to_string() }),
                    );
                    return Some(fields);
                }
            }
            state.drive_scheduler_tick();
            return None;
        }

        // Classify the turn outcome against the caps (DES-G5-309).
        let (mut state_marker, mut stop_reason, mut error_text): (
            RunState,
            Option<String>,
            Option<String>,
        ) = match (&turn_outcome, timed_out) {
            (_, true) => (
                RunState::Failed,
                Some(format!(
                    "{STOP_TIMEOUT}: per-run timeout {}s exceeded",
                    cap_timeout_secs
                )),
                Some("Run vượt quá thời hạn mỗi lượt.".to_string()),
            ),
            (Some(outcome), false) => match outcome.state {
                TurnState::Completed => {
                    if cap_tokens > 0 && tokens_used > cap_tokens {
                        (
                            RunState::Failed,
                            Some(format!(
                                "{STOP_TOKEN_CAP}: per-run token cap {cap_tokens} exceeded"
                            )),
                            Some("Run vượt quá trần token mỗi lượt.".to_string()),
                        )
                    } else {
                        (RunState::Done, Some("end_turn".to_string()), None)
                    }
                }
                TurnState::Cancelled
                | TurnState::CancelRequested
                | TurnState::CancelAcknowledged => {
                    (RunState::Cancelled, Some("cancelled".to_string()), None)
                }
                TurnState::Interrupted => (
                    RunState::Failed,
                    Some("interrupted".to_string()),
                    Some("Lượt bị gián đoạn khi host tắt.".to_string()),
                ),
                _ => {
                    let message = outcome.error.clone().unwrap_or_default();
                    if message.contains(BACKGROUND_TURN_CAP_MARKER) {
                        (
                            RunState::Failed,
                            Some(format!(
                                "{STOP_TURN_CAP}: per-run turn cap {cap_turns} exceeded"
                            )),
                            Some(message),
                        )
                    } else if message.contains(BACKGROUND_TOKEN_CAP_MARKER) {
                        (
                            RunState::Failed,
                            Some(format!(
                                "{STOP_TOKEN_CAP}: per-run token cap {cap_tokens} exceeded"
                            )),
                            Some(message),
                        )
                    } else {
                        (
                            RunState::Failed,
                            Some(outcome.stop_reason.clone()),
                            Some(message).filter(|text| !text.is_empty()),
                        )
                    }
                }
            },
            (None, false) => (RunState::Failed, Some("error".to_string()), run_error),
        };

        // Worktree merge / discard.
        let mut merge_note = String::new();
        if let Some(created) = &worktree {
            let wt_id = worktree_id.clone().unwrap_or_default();
            if state_marker == RunState::Cancelled {
                let _ = discard_worktree_by_id(&state, &wt_id).await;
            } else if state_marker != RunState::Done {
                let _ = state.scheduler.store().runs().update_worktree_state(
                    &wt_id,
                    WorktreeState::Leftover,
                    None,
                    Some(now_ms()),
                );
            } else {
                let _ = state.scheduler.store().runs().update_worktree_state(
                    &wt_id,
                    WorktreeState::Merging,
                    None,
                    None,
                );
                let meta = windagent_workspace::ChangeSetMeta {
                    source: ChangeSource::Agent,
                    session_id: Some(session_id.clone()),
                    turn_id: Some(turn.clone()),
                    tool_call_id: None,
                };
                match merge_worktree_changes(&state, &main_workspace, created, meta).await {
                    Ok(merged) => {
                        fields.merge_state = Some(MergeState::Merged);
                        merge_note = format!("ChangeSet hợp nhất: {} tệp.", merged.paths.len());
                        if let Some(changeset) = &merged.changeset {
                            fields.changeset_id = Some(changeset.id.clone());
                            merge_note = format!(
                                "Đã hợp nhất ChangeSet {} ({} tệp).{}",
                                changeset.id,
                                merged.paths.len(),
                                if merged.reverted {
                                    " ChangeSet đã bị hoàn tác do lệnh kiểm tra thất bại."
                                } else {
                                    ""
                                }
                            );
                        }
                        let _ = state.scheduler.store().runs().update_worktree_state(
                            &wt_id,
                            WorktreeState::Merging,
                            fields.changeset_id.as_ref(),
                            None,
                        );
                        let _ = discard_worktree_by_id(&state, &wt_id).await;
                        if let Some(changeset_id) = &fields.changeset_id
                            && let Some(main_actor_now) = state.workspace(&main_workspace_id)
                        {
                            main_actor_now
                                .emit(windagent_workspace_api::WorkspaceUpdate::ReviewChanged {
                                    changeset_id: changeset_id.clone(),
                                })
                                .await;
                        }
                    }
                    Err(error) => {
                        fields.merge_state = Some(MergeState::Conflict);
                        merge_note = format!("Gộp worktree xung đột: {error}");
                        state_marker = RunState::Failed;
                        stop_reason = Some("merge_conflict".to_string());
                        error_text = Some(merge_note.clone());
                        let _ = state.scheduler.store().runs().update_worktree_state(
                            &wt_id,
                            WorktreeState::Ready,
                            None,
                            None,
                        );
                    }
                }
            }
        }

        fields.state = state_marker;
        fields.stop_reason = stop_reason.take();
        fields.error = error_text.take();

        let summary = format!(
            "Run nền kết thúc ({:?}): {}\n{}{}",
            fields.state,
            truncate(&final_text, 800),
            if merge_note.is_empty() {
                String::new()
            } else {
                format!("\n{merge_note}")
            },
            if timed_out {
                "\nĐã dừng do chạm trần thời gian mỗi lượt."
            } else {
                ""
            }
        );
        if let Ok(item_id) = actor.session.record_run_summary(summary, &turn).await {
            fields.summary_item_id = Some(item_id);
        }
        let _ = actor.session.flush().await;
        actor.index_now().await;
        if timed_out || state_marker == RunState::Cancelled {
            actor.close_aborted().await;
        } else {
            actor.close().await;
        }
        state.unregister_session(&session_id);
        drop(execution_guard);
        let result = state.scheduler.settle(&run.id, &token, fields);
        drop(mutation);
        if matches!(result, Err(RunError::ClaimLost { .. }))
            && let Some(id) = &worktree_id
        {
            let _ = discard_worktree_by_id(&state, id).await;
        }
        state.drive_scheduler_tick();
        None
    }
}

async fn checkpoint_id_of(
    state: &windagent_host_sessions::sessions::Sessions,
    workspace_id: &WorkspaceId,
    session_id: &SessionId,
    turn_id: &windagent_types::TurnId,
) -> Option<String> {
    let metas = state.checkpoints.list(workspace_id, None).await.ok()?;
    metas
        .iter()
        .filter(|meta| {
            meta.session_id == *session_id
                && meta.turn_id == *turn_id
                && meta.kind == windagent_session_api::CheckpointKind::TurnStart
        })
        .max_by_key(|meta| meta.created_ms)
        .map(|meta| meta.checkpoint_id.clone())
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Restores the shared workspace to the attempt's start checkpoint before a
/// fresh attempt re-runs the prompt (DES-G5-306).
pub async fn restore_shared_checkpoint(
    state: &windagent_host_machines::vm::Machines,
    run: &RunRow,
) -> Result<(), String> {
    let checkpoint_id = run
        .checkpoint_id
        .as_deref()
        .ok_or_else(|| "Thiếu checkpoint đầu attempt của run dùng chung.".to_string())?;
    let actor = state
        .ensure_workspace(&run.workspace_id)
        .await
        .map_err(|error| error.as_str().to_string())?;
    let settings = state.settings_snapshot();
    let checkpoint_settings = settings.checkpoints.clone().unwrap_or_default();
    let rescue_session = run
        .session_id
        .clone()
        .unwrap_or_else(|| SessionId::new(format!("run-{}", run.id.as_str())));
    state
        .checkpoints
        .restore_files(
            &actor.workspace,
            checkpoint_id,
            &rescue_session,
            0,
            None,
            true,
            checkpoint_settings.max_untracked_bytes.get(),
        )
        .await
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// Git's inventory is advisory when listing fails or its bounded output is
/// truncated. A directory that remains on disk is always recoverable.
async fn git_worktree_inventory(
    state: &windagent_host_sessions::sessions::Sessions,
    rows: &[WorktreeRow],
) -> HashMap<WorkspaceId, HashSet<CanonicalPath>> {
    let workspace_ids: HashSet<_> = rows
        .iter()
        .filter_map(|row| row.workspace_id.clone())
        .collect();
    let mut inventory = HashMap::new();
    for id in workspace_ids {
        let Some(record) = state.record(&id) else {
            continue;
        };
        let _worktree_lock =
            windagent_scm::repo::lock_worktree_repo(&state.git, Path::new(&record.root)).await;
        let Ok(list) = windagent_scm::repo::run_git(
            Path::new(&record.root),
            &["worktree", "list", "--porcelain", "-z"],
            state.shutdown.child_token(),
        )
        .await
        else {
            continue;
        };
        if list.truncated || list.exit_code != Some(0) {
            continue;
        }
        let entries = format!("{}{}", list.head, list.tail);
        let paths: HashSet<_> = entries
            .split(['\0', '\n', '\r'])
            .filter_map(|field| field.strip_prefix("worktree ").map(CanonicalPath::new))
            .collect();
        if !paths.is_empty() {
            inventory.insert(id, paths);
        }
    }
    inventory
}

/// Two-way startup reconciliation of the worktree registry against the
/// filesystem and run states (DES-G5-307, NFR-M3B-003): rows whose run is
/// no longer live become `leftover`. Dangling `creating` rows without a directory are dropped,
/// and unregistered directories are listed as leftovers.
pub async fn reconcile_worktrees(state: &Arc<Schedules>) {
    let rows = state
        .scheduler
        .store()
        .runs()
        .list_worktrees()
        .unwrap_or_default();
    let inventory = git_worktree_inventory(state, &rows).await;
    let mut known_paths = HashSet::new();
    for row in &rows {
        let canonical = CanonicalPath::new(&row.path);
        known_paths.insert(canonical.clone());
        let registered = row
            .workspace_id
            .as_ref()
            .and_then(|id| inventory.get(id))
            .is_none_or(|paths| paths.contains(&canonical));
        let path = PathBuf::from(&row.path);
        if matches!(path.try_exists(), Ok(false)) {
            if row.state == WorktreeState::Discarded {
                continue;
            }
            if row.state == WorktreeState::Creating {
                let _ = state
                    .scheduler
                    .store()
                    .runs()
                    .delete_worktree(&row.worktree_id);
            } else {
                let _ = state.scheduler.store().runs().update_worktree_state(
                    &row.worktree_id,
                    WorktreeState::Discarded,
                    None,
                    Some(now_ms()),
                );
            }
            continue;
        }
        let run_state = row
            .run_id
            .as_ref()
            .and_then(|run_id| state.scheduler.run_row(run_id).ok())
            .map(|run| run.state);
        match run_state {
            // A run still waiting on a human decision keeps its worktree
            // until decide discards it.
            Some(RunState::Running) => {}
            Some(RunState::NeedsApproval) if row.state == WorktreeState::Ready && registered => {}
            _ => {
                let _ = state.scheduler.store().runs().update_worktree_state(
                    &row.worktree_id,
                    WorktreeState::Leftover,
                    None,
                    None,
                );
            }
        }
    }
    let root = state.profile_root.root().join("worktrees");
    if let Ok(entries) = std::fs::read_dir(&root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if known_paths.contains(&CanonicalPath::new(&path.to_string_lossy())) {
                continue;
            }
            let id = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            if id.is_empty()
                || state
                    .scheduler
                    .store()
                    .runs()
                    .get_worktree(&id)
                    .ok()
                    .flatten()
                    .is_some()
            {
                continue;
            }
            let _ = state
                .scheduler
                .store()
                .runs()
                .insert_worktree(&WorktreeRow {
                    worktree_id: id,
                    run_id: None,
                    workspace_id: None,
                    path: path.to_string_lossy().into_owned(),
                    base_head_sha: String::new(),
                    state: WorktreeState::Leftover,
                    changeset_id: None,
                    created_at_ms: now_ms(),
                    finished_at_ms: None,
                });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_policy::PathFacts;
    use windagent_policy::ask::action_key;

    fn ctx() -> GuardContext {
        GuardContext {
            delegate_agents: vec!["codex".to_string()],
            mcp_servers: vec!["allowed-srv".to_string()],
            preapproved_keys: Vec::new(),
            workspace_root: CanonicalPath::new(r"C:\ws"),
        }
    }

    fn facts(inside: bool, secret: bool) -> PathFacts {
        PathFacts {
            inside_workspace: inside,
            is_secret: secret,
            is_protected: false,
        }
    }

    fn ask(category: PermissionCategory, details: &[&str]) -> Decision {
        Decision::Ask {
            category,
            reason: "ask".to_string(),
            details: details.iter().map(|d| d.to_string()).collect(),
        }
    }

    fn verdict(action: &Action, decision: &Decision) -> InternalVerdict {
        evaluate_background(action, decision, &ctx(), None, &json!(null), "test")
    }

    #[test]
    fn delete_inside_workspace_auto_allows_with_audit_secret_and_outside_do_not() {
        let inside = Action::DeleteFile {
            path: CanonicalPath::new(r"C:\ws\old.txt"),
            facts: facts(true, false),
        };
        assert!(matches!(
            verdict(
                &inside,
                &ask(PermissionCategory::Delete, &[r"c:\ws\old.txt"])
            ),
            InternalVerdict::AutoAllow {
                audit_details: Some(_),
                ..
            }
        ));
        let secret = Action::DeleteFile {
            path: CanonicalPath::new(r"C:\ws\.env"),
            facts: facts(true, true),
        };
        assert!(matches!(
            verdict(&secret, &ask(PermissionCategory::Delete, &[r"c:\ws\.env"])),
            InternalVerdict::NeedsApproval(_)
        ));
        let outside = Action::DeleteFile {
            path: CanonicalPath::new(r"C:\elsewhere\old.txt"),
            facts: facts(false, false),
        };
        assert!(matches!(
            verdict(
                &outside,
                &ask(PermissionCategory::Delete, &[r"c:\elsewhere\old.txt"])
            ),
            InternalVerdict::NeedsApproval(_)
        ));
    }

    fn command_action(line: &str, network: bool) -> Action {
        Action::RunCommand {
            command_line: line.to_string(),
            shell: windagent_policy::Shell::Pwsh,
            cwd: facts(true, false),
            workspace_root: CanonicalPath::new(r"C:\ws"),
            secret_dirs: Vec::new(),
            network,
            checked_read: false,
        }
    }

    #[test]
    fn sensitive_command_auto_allows_only_all_delete_inside() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        let cwd = root.join("sub");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(root.join("old.txt"), "").unwrap();
        std::fs::write(cwd.join("old file.txt"), "").unwrap();
        std::fs::write(cwd.join("another.txt"), "").unwrap();
        std::fs::write(cwd.join(".env"), "synthetic fixture").unwrap();
        std::fs::write(temp.path().join("outside.txt"), "").unwrap();
        let targets = |line: &str, shell| {
            simple_delete_targets(
                line,
                shell,
                &root,
                &cwd,
                &[],
                temp.path().join("profile").as_path(),
            )
        };
        assert_eq!(
            targets("Remove-Item -LiteralPath 'old file.txt'", Shell::Pwsh),
            Some(vec!["sub/old file.txt".to_string()])
        );
        assert_eq!(
            targets(r#"del /Q "old file.txt" another.txt"#, Shell::Cmd),
            Some(vec![
                "sub/old file.txt".to_string(),
                "sub/another.txt".to_string()
            ])
        );
        for line in [
            r"Remove-Item ..\..\outside.txt",
            r"Remove-Item C:outside.txt",
            r"Remove-Item \outside.txt",
            r"Remove-Item $env:TEMP\outside.txt",
            r"Remove-Item Env:outside",
            r"Remove-Item old*",
            r"Remove-Item -Recurse .",
            r"Remove-Item .env",
            r"Remove-Item $(another.txt)",
            r"Remove-Item another.txt; Remove-Item another.txt",
            r"Remove-Item another.txt | Remove-Item",
            r"Remove-Item another.txt > out.txt",
            r#"Remove-Item "-LiteralPath" another.txt"#,
            "Remove-Item another.txt\nRemove-Item another.txt",
        ] {
            assert!(targets(line, Shell::Pwsh).is_none(), "{line}");
        }
        for line in [
            r"del %TEMP%\outside.txt",
            r"del another.txt & del another.txt",
            r"del another.txt > log.txt",
        ] {
            assert!(targets(line, Shell::Cmd).is_none(), "{line}");
        }
        let absolute_escape = root.join(r"..\outside.txt");
        assert!(
            targets(
                &format!("Remove-Item -LiteralPath '{}'", absolute_escape.display()),
                Shell::Pwsh
            )
            .is_none()
        );

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let link = cwd.join("link");
            let output = std::process::Command::new("cmd.exe")
                .creation_flags(0x08000000)
                .args(["/d", "/c", "mklink", "/J"])
                .arg(&link)
                .arg(temp.path())
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            assert!(targets(r"Remove-Item link\outside.txt", Shell::Pwsh).is_none());
            std::fs::remove_dir(&link).unwrap();
        }
        for (line, network, category) in [
            (
                "npm install left-pad",
                false,
                PermissionCategory::InstallOrDownload,
            ),
            (
                "git push origin main",
                false,
                PermissionCategory::GitRemoteOrReset,
            ),
            ("cargo build", true, PermissionCategory::InstallOrDownload),
            (
                "iex (Get-Content .\\x.ps1)",
                false,
                PermissionCategory::OutsideWorkspace,
            ),
            ("Remove-Item .env", false, PermissionCategory::SecretFile),
            (
                "Remove-Item C:\\elsewhere\\x.txt",
                false,
                PermissionCategory::OutsideWorkspace,
            ),
        ] {
            let action = command_action(line, network);
            let result = verdict(&action, &ask(category, &[line]));
            assert!(
                matches!(result, InternalVerdict::NeedsApproval(_)),
                "{line} must need approval, got {result:?}"
            );
        }
    }

    #[test]
    fn secret_and_outside_reads_need_approval() {
        let secret_read = Action::ReadFile {
            path: CanonicalPath::new(r"C:\ws\.env"),
            facts: facts(true, true),
        };
        assert!(matches!(
            verdict(
                &secret_read,
                &ask(PermissionCategory::SecretFile, &[r"c:\ws\.env"])
            ),
            InternalVerdict::NeedsApproval(_)
        ));
        let outside_read = Action::ReadFile {
            path: CanonicalPath::new(r"C:\elsewhere\x.txt"),
            facts: facts(false, false),
        };
        assert!(matches!(
            verdict(
                &outside_read,
                &ask(
                    PermissionCategory::OutsideWorkspace,
                    &[r"c:\elsewhere\x.txt"]
                )
            ),
            InternalVerdict::NeedsApproval(_)
        ));
    }

    #[test]
    fn browser_private_and_mcp_allow_list_and_delegate_rules() {
        let loopback = Action::BrowserOpen {
            url: "http://127.0.0.1:8080/app".to_string(),
            resolved_addrs: Vec::new(),
        };
        assert!(matches!(
            verdict(&loopback, &Decision::Allow),
            InternalVerdict::NeedsApproval(PendingApproval {
                category: PermissionCategory::PrivateNetwork,
                ..
            })
        ));
        let public = Action::BrowserOpen {
            url: "https://example.com/app".to_string(),
            resolved_addrs: Vec::new(),
        };
        assert_eq!(verdict(&public, &Decision::Allow), InternalVerdict::Allow);

        let mcp_outside = Action::ExternalToolCall {
            server: "other-srv".to_string(),
            tool: "echo".to_string(),
            schema_hash: "h".to_string(),
            read_only_hint: true,
        };
        assert!(matches!(
            verdict(&mcp_outside, &Decision::Allow),
            InternalVerdict::NeedsApproval(_)
        ));
        let mcp_inside_ask = Action::ExternalToolCall {
            server: "allowed-srv".to_string(),
            tool: "write_note".to_string(),
            schema_hash: "h".to_string(),
            read_only_hint: false,
        };
        assert!(matches!(
            verdict(
                &mcp_inside_ask,
                &ask(
                    PermissionCategory::ExternalAgent,
                    &["allowed-srv/write_note"]
                )
            ),
            InternalVerdict::NeedsApproval(_)
        ));

        let declared = Action::SpawnAgent {
            kind: AgentKind::External("codex".to_string()),
            first_use_in_session: true,
        };
        assert_eq!(
            verdict(
                &declared,
                &ask(PermissionCategory::ExternalAgent, &["codex"])
            ),
            InternalVerdict::Allow
        );
        let undeclared = Action::SpawnAgent {
            kind: AgentKind::External("claude_code".to_string()),
            first_use_in_session: false,
        };
        assert!(matches!(
            verdict(&undeclared, &Decision::Allow),
            InternalVerdict::NeedsApproval(_)
        ));
    }

    #[test]
    fn preapproved_key_allows_without_audit_and_differs_by_action() {
        let secret_read = Action::ReadFile {
            path: CanonicalPath::new(r"C:\ws\.env"),
            facts: facts(true, true),
        };
        let decision = ask(PermissionCategory::SecretFile, &[r"c:\ws\.env"]);
        let InternalVerdict::NeedsApproval(pending) = verdict(&secret_read, &decision) else {
            panic!("expected needs approval");
        };
        // Same action, same key.
        let mut normalized = vec![normalize_detail(
            r"c:\ws\.env",
            &CanonicalPath::new(r"C:\ws"),
        )];
        normalized.push("test".to_string());
        assert_eq!(
            pending.action_key,
            action_key(PermissionCategory::SecretFile, &normalized)
        );
        let mut with_key = ctx();
        with_key.preapproved_keys = vec![pending.action_key.clone()];
        assert!(matches!(
            evaluate_background(
                &secret_read,
                &decision,
                &with_key,
                None,
                &json!(null),
                "test"
            ),
            InternalVerdict::AutoAllow {
                audit_details: None,
                ..
            }
        ));
        // A different action yields a different key.
        let other = normalize_detail(r"c:\ws\.env.local", &CanonicalPath::new(r"C:\ws"));
        assert_ne!(
            pending.action_key,
            action_key(PermissionCategory::SecretFile, &[other])
        );
    }

    #[test]
    fn private_browser_urls_are_parsed_and_credentials_are_redacted() {
        for url in [
            "http://2130706433/",
            "http://0177.0.0.1/",
            "http://0x7f.0.0.1/",
            "http://127.1/",
            "http://localhost./",
            "http://x.localhost./",
            "https://router/",
            "http://x.local/",
            "http://x.internal/",
            "http://0.0.0.0/",
            "http://10.0.0.1/",
            "http://169.254.169.254/",
            "http://[::]/",
            "http://[::1]/",
            "http://[fe80::1]/",
            "http://[fd01::1]/",
            "http://[::ffff:8.8.8.8]/",
        ] {
            assert!(is_private_browser_url(url), "{url}");
        }
        for url in [
            "https://example.com/",
            "http://8.8.8.8/",
            "https://[2606:4700::1111]/",
        ] {
            assert!(!is_private_browser_url(url), "{url}");
        }
        let action = Action::BrowserOpen {
            url: "http://user-canary:password-canary@127.0.0.1/path".to_string(),
            resolved_addrs: Vec::new(),
        };
        let InternalVerdict::NeedsApproval(pending) = verdict(&action, &Decision::Allow) else {
            panic!("expected private-network approval");
        };
        assert_eq!(pending.details, "http://127.0.0.1/path");
    }

    #[test]
    fn allow_origin_pending_keys_approve_exact_action_and_preserve_denials() {
        let actions = [
            Action::BrowserOpen {
                url: "http://localhost/".to_string(),
                resolved_addrs: Vec::new(),
            },
            Action::ExternalToolCall {
                server: "unlisted".to_string(),
                tool: "example".to_string(),
                schema_hash: "schema".to_string(),
                read_only_hint: true,
            },
            Action::SpawnAgent {
                kind: AgentKind::External("other".to_string()),
                first_use_in_session: false,
            },
        ];
        for action in &actions {
            let InternalVerdict::NeedsApproval(pending) = verdict(action, &Decision::Allow) else {
                panic!("expected downgraded Allow for {action:?}");
            };
            let mut with_key = ctx();
            with_key.preapproved_keys.push(pending.action_key);
            assert!(matches!(
                evaluate_background(
                    action,
                    &Decision::Allow,
                    &with_key,
                    None,
                    &json!(null),
                    "test"
                ),
                InternalVerdict::AutoAllow {
                    audit_details: None,
                    ..
                }
            ));
            assert_eq!(
                evaluate_background(
                    action,
                    &Decision::Deny {
                        reason: "hard deny".to_string()
                    },
                    &with_key,
                    None,
                    &json!(null),
                    "test"
                ),
                InternalVerdict::Deny("hard deny".to_string())
            );
            for other in actions.iter().filter(|other| !std::ptr::eq(*other, action)) {
                assert!(matches!(
                    evaluate_background(
                        other,
                        &Decision::Allow,
                        &with_key,
                        None,
                        &json!(null),
                        "test"
                    ),
                    InternalVerdict::NeedsApproval(_)
                ));
            }
        }
    }

    fn budget_fixture() -> Budget {
        Budget {
            id: "dept".to_string(),
            scope: windagent_gateway_api::BudgetScope::Department,
            provider_id: None,
            scope_id: Some("eng".to_string()),
            period: windagent_gateway_api::BudgetPeriod::Day,
            limit_usd: "50".to_string(),
        }
    }

    #[test]
    fn budget_pending_has_budget_category_and_stable_action_key() {
        let budget = budget_fixture();
        let pending = budget_pending(&budget, "hết ngân sách");
        assert_eq!(pending.category, PermissionCategory::Budget);
        assert_eq!(pending.action_key, budget_action_key(&budget));
        let identity = budget_identity(&budget);
        assert!(
            identity.starts_with("budget:dept:department:eng||day|"),
            "{identity}"
        );
        assert!(
            identity.contains(&budget_period_key(windagent_gateway_api::BudgetPeriod::Day)),
            "identity must pin the concrete period bucket: {identity}"
        );
        // Same inputs yield the same key regardless of the reason text.
        let repeated = budget_pending(&budget_fixture(), "ngân sách đã cạn");
        assert_eq!(pending.action_key, repeated.action_key);
        // Changed limit or budget id yields a different key.
        let mut changed = budget_fixture();
        changed.limit_usd = "51".to_string();
        assert_ne!(
            pending.action_key,
            budget_pending(&changed, "hết ngân sách").action_key
        );
        let mut renamed = budget_fixture();
        renamed.id = "dept-2".to_string();
        assert_ne!(
            pending.action_key,
            budget_pending(&renamed, "hết ngân sách").action_key
        );
    }

    #[test]
    fn host_guard_parks_budget_denial_as_budget_needs_approval() {
        use futures_util::FutureExt as _;
        let guard = HostBackgroundGuard {
            state: Weak::new(),
            run_id: RunId::from("run-1"),
            schedule_id: ScheduleId::from("sched-1"),
            ctx: ctx(),
            approved_budget_identities: Vec::new(),
        };
        let budget = budget_fixture();
        let verdict = windagent_agent::session::permission::BackgroundGuard::on_budget_exhausted(
            &guard,
            Some(&budget),
            "hết ngân sách",
        )
        .now_or_never()
        .expect("budget verdict resolves");
        match verdict {
            BackgroundVerdict::NeedsApproval(pending) => {
                assert_eq!(pending.category, PermissionCategory::Budget);
                assert_eq!(pending.action_key, budget_action_key(&budget));
            }
            other => panic!("expected NeedsApproval, got {other:?}"),
        }
        let allowed = windagent_agent::session::permission::BackgroundGuard::on_budget_exhausted(
            &guard,
            None,
            "hết ngân sách",
        )
        .now_or_never()
        .expect("budget verdict resolves");
        assert_eq!(allowed, BackgroundVerdict::Allow);

        let mut preapproved = guard;
        preapproved
            .ctx
            .preapproved_keys
            .push(budget_action_key(&budget));
        let verdict = windagent_agent::session::permission::BackgroundGuard::on_budget_exhausted(
            &preapproved,
            Some(&budget),
            "hết ngân sách",
        )
        .now_or_never()
        .expect("budget verdict resolves");
        assert_eq!(verdict, BackgroundVerdict::AutoAllow);
    }
}
