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
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use windagent_agent::{
    BACKGROUND_TOKEN_CAP_MARKER, BACKGROUND_TURN_CAP_MARKER, BackgroundOptions, BackgroundVerdict,
    CompanyContext,
};
use windagent_policy::{
    Action, AgentKind, CanonicalPath, CommandContext, Decision, IpClass, Shell, classify,
    classify_ip, is_protected_path, is_secret_path,
};
use windagent_protocol::{
    redaction::redact_secrets,
    v3::{
        Budget, ChangeSource, CompanyTask, CompanyTaskId, ContentBlock, MergeState, ModelRef,
        PendingApproval, PermissionCategory, RunId, RunIsolation, RunState, ScheduleId, SessionId,
        SessionMode, TaskKind, TaskState, TurnState, WorkspaceId, WorktreeState,
    },
};
use windagent_store::{AuditKind, AuditRecord, now_ms};
use windagent_workspace::Workspace;

use crate::{
    actors::SessionActor,
    scheduler::{ClaimedRun, RunExecutor, RunRow, SettleFields, WorktreeRow, company},
    state::HostState,
    subagents::{Worktree, create_worktree_from_head, merge_worktree_changes},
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
pub(crate) enum InternalVerdict {
    Allow,
    Deny(String),
    AutoAllow {
        pending: PendingApproval,
        audit_details: Option<Vec<String>>,
    },
    NeedsApproval(PendingApproval),
}

fn action_key(category: PermissionCategory, details: &[String]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("{category:?}").as_bytes());
    for detail in details {
        hasher.update((detail.len() as u64).to_le_bytes());
        hasher.update(detail.as_bytes());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn sha256_hex(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Stable action key for a budget-park approval: the SHA-256 of
/// [`windagent_gateway::budget::budget_identity`] (budget id, scope,
/// provider, and concrete period bucket).
pub(crate) fn budget_action_key(budget: &Budget) -> String {
    sha256_hex(&windagent_gateway::budget::budget_identity(budget))
}

pub(crate) fn budget_pending(budget: &Budget, reason: &str) -> PendingApproval {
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

fn normalize_detail(detail: &str, root: &CanonicalPath) -> String {
    let canon = CanonicalPath::new(detail);
    if canon.is_within(root)
        && let Some(relative) = canon
            .as_str()
            .strip_prefix(root.as_str())
            .map(|rest| rest.trim_start_matches('\\'))
        && !relative.is_empty()
    {
        return relative.replace('\\', "/");
    }
    detail.to_string()
}

fn redact_detail(detail: &str) -> String {
    if let Ok(mut url) = url::Url::parse(detail)
        && matches!(url.scheme(), "http" | "https")
    {
        let _ = url.set_username("");
        let _ = url.set_password(None);
        return redact_secrets(url.as_str()).0;
    }
    redact_secrets(detail).0
}

fn make_pending(
    category: PermissionCategory,
    reason: &str,
    details: &[String],
    key_details: &[String],
) -> PendingApproval {
    PendingApproval {
        category,
        reason: redact_secrets(reason).0,
        details: details
            .iter()
            .map(|detail| redact_detail(detail))
            .collect::<Vec<_>>()
            .join("\n"),
        action_key: action_key(category, key_details),
    }
}

pub(crate) fn delegate_contains(list: &[String], name: &str) -> bool {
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

fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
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

/// Builds the normalized [`PendingApproval`] for one action (category,
/// reason, details, action key). Shared by the background-run evaluator and
/// the orchestration worker approval guard (PH11) so both compute the same
/// `action_key` for the same tool call.
pub(crate) fn pending_for_action(
    category: PermissionCategory,
    reason: &str,
    details: &[String],
    action: &Action,
    root: &CanonicalPath,
    args: &serde_json::Value,
    tool: &str,
) -> PendingApproval {
    let mut normalized: Vec<String> = details
        .iter()
        .map(|detail| normalize_detail(detail, root))
        .collect();
    // A background review has no separate command field. Show the complete
    // Bash invocation and bind it to this interpreter, even for implicit shell.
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
    let mut identity = normalized.clone();
    identity.push(tool.to_string());
    // Some policy details contain only the command segment or target ID.
    // Bind approval to the actual action arguments where those details omit them.
    if matches!(
        action,
        Action::RunCommand { .. }
            | Action::ExternalToolCall { .. }
            | Action::SpawnAgent { .. }
            | Action::BrowserAction { .. }
            | Action::Other
    ) {
        identity.push(args.to_string());
    }
    if let Action::ExternalToolCall { schema_hash, .. } = action {
        identity.push(schema_hash.clone());
    }
    make_pending(category, reason, &normalized, &identity)
}

pub(crate) fn evaluate_background(
    action: &Action,
    decision: &Decision,
    ctx: &GuardContext,
    session: Option<&windagent_agent::Session>,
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
                    let cwd =
                        windagent_workspace::paths::resolve(workspace, requested, None).ok()?;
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

/// Company legacy runs (DES-ORCH-020): employee autonomy and declared ACP
/// agents drive the same policy as the orchestration core guard.
struct CompanyGuardPolicy {
    autonomy: windagent_protocol::v3::AutonomyLevel,
    acp_agents: Vec<String>,
    task_id: String,
}

/// Host guard installed on background sessions.
pub struct HostBackgroundGuard {
    state: Weak<HostState>,
    run_id: RunId,
    schedule_id: ScheduleId,
    ctx: GuardContext,
    approved_budget_identities: Vec<String>,
    /// Present only for company runs: replaces host auto-mode judging with
    /// the employee autonomy policy (G7 judge fail-closed, audit, human
    /// fallback; hard denies and human-only asks stay untouched).
    company: Option<CompanyGuardPolicy>,
}

impl HostBackgroundGuard {
    /// Company run policy (DES-ORCH-020). Mirrors the core
    /// `WorkerApprovalGuard::on_company_decision` decision for decision.
    async fn on_company_decision(
        &self,
        session: &windagent_agent::Session,
        action: &Action,
        decision: &Decision,
        args: &serde_json::Value,
        tool: &str,
        company: &CompanyGuardPolicy,
    ) -> BackgroundVerdict {
        let Some(state) = self.state.upgrade() else {
            return BackgroundVerdict::Deny("internal: runtime host đã đóng".to_string());
        };
        let root = CanonicalPath::new(&session.workspace().display_root().to_string_lossy());
        let ask = match crate::company_policy::company_pending_ask(
            action,
            decision,
            &root,
            args,
            tool,
            &self.ctx.mcp_servers,
            &company.acp_agents,
        ) {
            Ok(Some(ask)) => ask,
            Ok(None) => return BackgroundVerdict::Allow,
            Err(reason) => return BackgroundVerdict::Deny(reason),
        };
        // A human approval from an earlier attempt is one-shot and wins over
        // autonomy/judge.
        if self.ctx.preapproved_keys.contains(&ask.pending.action_key) {
            return BackgroundVerdict::AutoAllow;
        }
        let mut pending = ask.pending;
        let coordinator_can_approve = state
            .settings_snapshot()
            .effective_coordinator_can_approve();
        match crate::company_policy::autonomy_route(
            company.autonomy,
            &ask.scope,
            coordinator_can_approve,
        ) {
            crate::company_policy::AutonomyRoute::HardDeny(reason) => {
                BackgroundVerdict::Deny(reason)
            }
            crate::company_policy::AutonomyRoute::HumanOnly { reason, converted } => {
                if converted {
                    pending.reason = format!("{} ({reason})", pending.reason);
                }
                BackgroundVerdict::NeedsApproval(pending)
            }
            crate::company_policy::AutonomyRoute::Judge => {
                let (judge_action, judge_request) = crate::company_policy::prepare_judge(
                    session,
                    action,
                    &ask.effective_decision,
                    args,
                    tool,
                );
                let verdict =
                    crate::safety::judge_worker_approval(&state, judge_request.as_ref()).await;
                let allowed = verdict.kind == windagent_gateway::safety::VerdictKind::Allow
                    && !verdict.fail_closed;
                let note = if allowed {
                    let base = crate::company_policy::AutoAllowAudit {
                        run_id: self.run_id.as_str(),
                        task_id: Some(company.task_id.as_str()),
                        dispatch_id: None,
                        schedule_id: Some(self.schedule_id.as_str()),
                        session_id: session.id().as_str(),
                        tool,
                        action_key: &pending.action_key,
                        category: pending.category,
                        action_summary: &judge_action.summary,
                        details: &pending.details,
                    };
                    if crate::company_policy::audit_company_auto_allow(
                        &state,
                        &base,
                        company.autonomy,
                        &verdict,
                    )
                    .await
                    {
                        state.log.log(
                            "company_worker_auto_approved",
                            json!({
                                "run_id": self.run_id.as_str(),
                                "schedule_id": self.schedule_id.as_str(),
                                "task_id": company.task_id,
                                "autonomy": crate::company_policy::autonomy_label(company.autonomy),
                                "action_key": pending.action_key,
                                "category": crate::company_policy::category_label(pending.category),
                            }),
                        );
                        return BackgroundVerdict::AutoAllow;
                    }
                    "không ghi được kiểm toán tự duyệt".to_string()
                } else {
                    format!("G7 judge: {}", verdict.reason)
                };
                pending.reason = format!("{} ({note})", pending.reason);
                BackgroundVerdict::NeedsApproval(pending)
            }
        }
    }
}

impl windagent_agent::BackgroundGuard for HostBackgroundGuard {
    fn on_decision<'a>(
        &'a self,
        session: &'a windagent_agent::Session,
        action: &'a Action,
        decision: &'a Decision,
        args: &'a serde_json::Value,
        tool: &'a str,
    ) -> futures_util::future::BoxFuture<'a, BackgroundVerdict> {
        Box::pin(async move {
            if let Some(company) = &self.company {
                return self
                    .on_company_decision(session, action, decision, args, tool, company)
                    .await;
            }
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
    state: RwLock<Option<Weak<HostState>>>,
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

    /// Binds the executor to the host state once the `Arc<HostState>`
    /// exists (the executor itself is stored inside the state).
    pub fn attach(&self, state: &Arc<HostState>) {
        if let Ok(mut slot) = self.inner.state.write() {
            *slot = Some(Arc::downgrade(state));
        }
    }

    fn state(&self) -> Option<Arc<HostState>> {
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

/// A claimed company task bound to this attempt (Phase 1). The task
/// checkout token is the run claim token, so settle guards line up.
struct CompanyAttempt {
    employee: windagent_protocol::v3::EmployeeProfile,
    task: CompanyTask,
    stripped_prompt: String,
}

/// Host callback bound to one company review run: validates and records the
/// `submit_review` verdict against the captured run identity.
struct HostCompanyReviewService {
    state: Weak<HostState>,
    binding: company::ReviewBinding,
}

impl windagent_agent::CompanyReviewService for HostCompanyReviewService {
    fn submit_review(
        &self,
        review: windagent_agent::SubmittedReview,
    ) -> Result<windagent_agent::ReviewOutcome, String> {
        let Some(state) = self.state.upgrade() else {
            return Err("runtime host đã đóng".to_string());
        };
        let settings = state.settings_snapshot();
        let company = settings.company.unwrap_or_default();
        let now = u64::try_from(now_ms().max(0)).unwrap_or(0);
        let reviewer_model = state
            .scheduler
            .run_row(&self.binding.run_id)
            .ok()
            .and_then(|run| run.session_id)
            .and_then(|session_id| state.session(&session_id))
            .and_then(|actor| actor.session.last_model_call_model())
            .or_else(|| {
                self.binding
                    .reviewer_model
                    .clone()
                    .filter(|model| !model.is_auto())
            });
        let mut binding = self.binding.clone();
        binding.reviewer_model = reviewer_model;
        company::submit_review(state.scheduler.store(), &binding, &review, &company, now)
    }
}

fn owns_claim(state: &HostState, run: &RunRow, token: &str) -> bool {
    state.scheduler.run_row(&run.id).is_ok_and(|current| {
        current.state == RunState::Running && current.claim_token.as_deref() == Some(token)
    })
}

/// `owns_claim` plus, for company tasks, a lease renewal at the same
/// checkpoint (the task checkout token is the run claim token). A
/// refused renewal means the run lost the task claim and is treated
/// exactly like `owns_claim == false`. No timers: renewal rides the
/// checkpoints a run already passes.
fn owns_claim_and_renew_task_lease(
    state: &HostState,
    run: &RunRow,
    token: &str,
    attempt: Option<&CompanyAttempt>,
) -> bool {
    if !owns_claim(state, run, token) {
        return false;
    }
    let Some(attempt) = attempt else {
        return true;
    };
    state
        .scheduler
        .store()
        .renew_task_lease(&attempt.task.id, token, now_ms() + 30 * 60 * 1_000)
        .unwrap_or(false)
}

async fn abort_attempt(state: &Arc<HostState>, actor: &SessionActor, worktree_id: Option<&str>) {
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
                approved_budget_identities.push(windagent_gateway::budget::budget_identity(budget));
                consumed_budget_keys.push(action_key);
            }
        }
        if !consumed_budget_keys.is_empty()
            && let Err(error) = state.scheduler.store().consume_preapproved_keys(
                &run.id,
                &token,
                &consumed_budget_keys,
            )
        {
            state.log.log(
                "budget_approval_consume_failed",
                json!({ "run_id": run.id.as_str(), "error": error.to_string() }),
            );
        }
        // Company runs: claim a task for the resolved employee BEFORE
        // any workspace/session work. Resolution order (Phase 4):
        // schedule `employee_id` column, then the legacy prompt
        // marker, then none. No claimable task settles the heartbeat
        // run Done/no_work without a model call.
        let schedule_row = state.scheduler.schedule_row(&run.schedule_id).ok();
        let resolved = company::resolve_run_employee(
            schedule_row
                .as_ref()
                .and_then(|row| row.employee_id.clone()),
            schedule_row.as_ref().map(|row| row.task_kinds.clone()),
            &run.prompt,
        );
        let company_attempt = match resolved {
            None => None,
            Some(resolved) => {
                let employee_id = resolved.employee_id;
                let stripped_prompt = resolved.stripped_prompt;
                let employee = state
                    .scheduler
                    .company_get_employee(&employee_id)
                    .ok()
                    .flatten();
                // Missing employee (Phase 2): never run its tasks —
                // settle the heartbeat Done/no_work like a disabled
                // employee or a fully claimed-out schedule.
                let Some(employee) = employee else {
                    return Some(SettleFields {
                        state: RunState::Done,
                        stop_reason: Some("no_work".to_string()),
                        ..Default::default()
                    });
                };
                // PH22: on the orchestration core the heartbeat run only
                // dispatches a ready company task; the worker runs through the
                // orchestration runner with the employee profile.
                if state.company_core_enabled() {
                    let outcome = crate::scheduler::company_orch::dispatch_from_heartbeat(
                        &state,
                        &run,
                        &employee,
                        resolved.task_kinds.as_deref(),
                        &token,
                    )
                    .await;
                    return Some(match outcome {
                        Ok(crate::scheduler::company_orch::HeartbeatOutcome::Dispatched) => {
                            SettleFields {
                                state: RunState::Done,
                                stop_reason: Some("dispatched".to_string()),
                                ..Default::default()
                            }
                        }
                        Ok(crate::scheduler::company_orch::HeartbeatOutcome::NoWork) => {
                            SettleFields {
                                state: RunState::Done,
                                stop_reason: Some("no_work".to_string()),
                                ..Default::default()
                            }
                        }
                        Ok(
                            crate::scheduler::company_orch::HeartbeatOutcome::MakerCheckerViolation,
                        ) => SettleFields {
                            state: RunState::Done,
                            stop_reason: Some("maker_checker_violation".to_string()),
                            ..Default::default()
                        },
                        Err(error) => failed_fields(error, "company_dispatch_failed"),
                    });
                }
                let task = match company::claimable_task_for_employee(
                    state.scheduler.store(),
                    &employee,
                    &run.id,
                    &token,
                    now_ms() + 30 * 60 * 1_000,
                    resolved.task_kinds.as_deref(),
                ) {
                    Ok(task) => task,
                    Err(error) => {
                        return Some(failed_fields(error, "company_claim_failed"));
                    }
                };
                let Some(task) = task else {
                    return Some(SettleFields {
                        state: RunState::Done,
                        stop_reason: Some("no_work".to_string()),
                        ..Default::default()
                    });
                };
                // Maker != checker, enforced before any model call.
                if task.kind == TaskKind::Review
                    && let Some(work_id) = &task.review_of
                    && let Some(work) = state.scheduler.company_get_task(work_id).ok().flatten()
                    && company::is_maker_checker_violation(&employee.id, &work)
                {
                    let _ = state.scheduler.company_settle_task(
                        &task.id,
                        &token,
                        TaskState::Failed,
                        None,
                        None,
                        None,
                    );
                    let _ = state.scheduler.company_settle_reviewed_task(
                        &work.id,
                        TaskState::Failed,
                        None,
                        None,
                    );
                    return Some(SettleFields {
                        state: RunState::Done,
                        stop_reason: Some("maker_checker_violation".to_string()),
                        ..Default::default()
                    });
                }
                Some(CompanyAttempt {
                    employee,
                    task,
                    stripped_prompt,
                })
            }
        };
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
        if !owns_claim_and_renew_task_lease(&state, &run, &token, company_attempt.as_ref()) {
            return None;
        }
        let main_workspace = Arc::clone(&main_actor.workspace);
        let main_workspace_id = run.workspace_id.clone();

        // (1) Worktree via the registry when isolation=worktree.
        let mut worktree: Option<Worktree> = None;
        let mut worktree_id: Option<String> = None;
        // Company retry/review runs reuse the task's existing worktree
        // (review attaches the maker's worktree; never a fresh one).
        let company_reused: Option<(String, Worktree)> = if run.isolation == RunIsolation::Worktree
        {
            company_attempt.as_ref().and_then(|attempt| {
                let desired = match attempt.task.kind {
                    TaskKind::Review => attempt
                        .task
                        .review_of
                        .as_ref()
                        .and_then(|work_id| {
                            state.scheduler.company_get_task(work_id).ok().flatten()
                        })
                        .and_then(|work| work.worktree_id.clone().map(|wt| (wt, work.id.clone()))),
                    TaskKind::Work => attempt
                        .task
                        .worktree_id
                        .clone()
                        .map(|wt| (wt, attempt.task.id.clone())),
                    TaskKind::Synthesis => None,
                };
                let (wt_id, before_task_id) = desired?;
                open_existing_worktree(&state, &wt_id, &before_task_id)
                    .map(|opened| (wt_id, opened))
            })
        } else {
            None
        };
        let (exec_workspace, exec_workspace_id): (Arc<Workspace>, WorkspaceId) =
            if let Some((reused_id, opened)) = company_reused {
                worktree_id = Some(reused_id);
                let pair = (Arc::clone(&opened.workspace), opened.workspace_id.clone());
                worktree = Some(opened);
                pair
            } else if run.isolation == RunIsolation::Worktree {
                let wt_id = uuid::Uuid::new_v4().to_string();
                let wt_path = state.profile_root.root().join("worktrees").join(&wt_id);
                let now = now_ms();
                if let Err(error) = state.scheduler.insert_worktree(&WorktreeRow {
                    worktree_id: wt_id.clone(),
                    run_id: Some(run.id.clone()),
                    workspace_id: Some(main_workspace_id.clone()),
                    path: wt_path.to_string_lossy().into_owned(),
                    base_head_sha: String::new(),
                    state: WorktreeState::Creating,
                    changeset_id: None,
                    created_at_ms: now,
                    finished_at_ms: None,
                }) {
                    return Some(failed_fields(error.to_string(), "worktree_registry_failed"));
                }
                if !state
                    .scheduler
                    .record_attempt_session(&run.id, &token, None, Some(&wt_id))
                {
                    let _ = state.scheduler.delete_worktree(&wt_id);
                    return None;
                }
                match create_worktree_from_head(&state, &main_workspace, &wt_id, &cancel).await {
                    Ok(created) => {
                        let _ = state
                            .scheduler
                            .set_worktree_base_sha(&wt_id, &created.base_head_sha);
                        let _ = state.scheduler.update_worktree_state(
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
                            let _ = state.scheduler.delete_worktree(&wt_id);
                        } else {
                            let _ = discard_worktree_by_id(&state, &wt_id).await;
                        }
                        return owns_claim_and_renew_task_lease(
                            &state,
                            &run,
                            &token,
                            company_attempt.as_ref(),
                        )
                        .then(|| failed_fields(error, "worktree_create_failed"));
                    }
                }
            } else {
                (Arc::clone(&main_workspace), main_workspace_id.clone())
            };

        if !owns_claim_and_renew_task_lease(&state, &run, &token, company_attempt.as_ref()) {
            if let Some(id) = &worktree_id {
                let _ = discard_worktree_by_id(&state, id).await;
            }
            return None;
        }

        // (2) Fresh session from the snapshot (model empty => auto preset).
        // Company CEO/review tasks always run in Plan mode (diff-only).
        // SessionReuse is stored but not honoured yet: the schedules
        // table persists no per-schedule session id (sessions live on
        // run rows only), so Pinned/Thread behave exactly as Fresh
        // until a later phase adds that persistence.
        let session_mode = match &company_attempt {
            Some(attempt)
                if matches!(attempt.task.kind, TaskKind::Synthesis | TaskKind::Review) =>
            {
                SessionMode::Plan
            }
            _ => run.mode,
        };
        // Profile model tiers (Phase 4): `pick_model` applies the
        // same precedence as the Phase-2 default — a schedule-pinned
        // model wins, then the per-kind tier, then the profile
        // default; the auto slot below only fills what remains.
        let profile_model = company_attempt.as_ref().and_then(|attempt| {
            company::pick_model(
                &attempt.employee.model_policy,
                attempt.task.kind,
                run.model_ref.as_ref(),
            )
        });
        let model = run
            .model_ref
            .clone()
            .filter(|model| !model.is_auto())
            .or(profile_model)
            .unwrap_or_else(ModelRef::auto);
        let title = Some(format!("Run nền {}", run.id.as_str()));
        let company_context = company_attempt
            .as_ref()
            .and_then(|attempt| company_context_pack(&state, attempt, &settings));
        let actor_result = if let Some(created) = &worktree {
            let _ = created;
            let log_dir = main_actor.session_log_dir().ok().flatten();
            match company_context.clone() {
                Some(context) => {
                    SessionActor::create_background_with_context(
                        Arc::clone(&state),
                        Arc::clone(&exec_workspace),
                        model.clone(),
                        title,
                        Some(session_mode),
                        log_dir,
                        Some(main_workspace_id.clone()),
                        context,
                    )
                    .await
                }
                None => {
                    SessionActor::create_background(
                        Arc::clone(&state),
                        Arc::clone(&exec_workspace),
                        model.clone(),
                        title,
                        Some(session_mode),
                        log_dir,
                        Some(main_workspace_id.clone()),
                    )
                    .await
                }
            }
        } else {
            SessionActor::create_with_optional_context(
                Arc::clone(&state),
                Arc::clone(&main_actor),
                model.clone(),
                title,
                Some(session_mode),
                company_context.clone(),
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
        if company_attempt.is_some() {
            // DES-ORCH-020: company runs use the employee autonomy policy
            // (G7 judge fail-closed, human fallback) instead of host auto
            // mode, and carry the company GitGuard (same rule set as HookFix).
            actor.session.clear_safety_guard();
            crate::git::ai::apply_git_guard(
                &actor.session,
                main_workspace.display_root(),
                crate::git::git_timeout_s(&state),
                windagent_policy::GitGuard::CompanyWorker,
            )
            .await;
        }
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
        // Phase 5: bind the typed submit_review callback only on a company
        // Review task run; the tool stays hidden/unavailable elsewhere.
        let reviewer_model = (!model.is_auto()).then(|| model.clone());
        if let Some(attempt) = &company_attempt
            && attempt.task.kind == TaskKind::Review
        {
            let service = Arc::new(HostCompanyReviewService {
                state: Arc::downgrade(&state),
                binding: company::ReviewBinding {
                    review_task_id: attempt.task.id.clone(),
                    run_id: run.id.clone(),
                    claim_token: token.clone(),
                    reviewer: attempt.employee.id.clone(),
                    reviewer_model: reviewer_model.clone(),
                },
            });
            let _ = actor.session.set_company_review_service(service);
        }
        // MCP allowlist (Phase 2): company runs see only profile
        // servers that are also globally enabled. Known limit: the
        // session's tool list itself is still wired globally at
        // creation (`mcp::wire_session`); this GuardContext list is
        // the per-run gate, so an out-of-profile call stops the
        // attempt at needs_approval instead of reaching the server.
        let effective_mcp_servers = match &company_attempt {
            Some(attempt) => {
                company::effective_company_mcp_servers(&attempt.employee.mcp_servers, &settings)
            }
            None => run.mcp_servers.clone(),
        };

        let guard = Arc::new(HostBackgroundGuard {
            state: Arc::downgrade(&state),
            run_id: run.id.clone(),
            schedule_id: run.schedule_id.clone(),
            ctx: GuardContext {
                delegate_agents: run.delegate_agents.clone(),
                mcp_servers: effective_mcp_servers,
                preapproved_keys: run.preapproved_keys.clone(),
                workspace_root: CanonicalPath::new(
                    &exec_workspace.display_root().to_string_lossy(),
                ),
            },
            approved_budget_identities,
            company: company_attempt.as_ref().map(|attempt| CompanyGuardPolicy {
                autonomy: attempt.employee.autonomy,
                acp_agents: attempt.employee.acp_agents.clone(),
                task_id: attempt.task.id.as_str().to_string(),
            }),
        });
        actor.session.set_background_options(BackgroundOptions {
            guard,
            step_limit: usize::try_from(cap_turns).unwrap_or(usize::MAX),
            token_limit: cap_tokens,
            usage: Arc::default(),
        });

        // (3) Snapshot prompt as the first (only) turn. Company tasks
        // get their kind-specific prompt; the pack carries the brief.
        let prompt_text = match &company_attempt {
            None => run.prompt.clone(),
            Some(attempt) => match attempt.task.kind {
                TaskKind::Synthesis => company::ceo_prompt(
                    attempt.task.goal_id.as_str(),
                    &state
                        .scheduler
                        .company_list_departments()
                        .unwrap_or_default(),
                ),
                TaskKind::Review => {
                    let work_id = attempt
                        .task
                        .review_of
                        .clone()
                        .unwrap_or_else(|| attempt.task.id.clone());
                    company::reviewer_prompt(&attempt.employee.name, work_id.as_str())
                }
                TaskKind::Work => {
                    company::work_prompt(attempt.task.id.as_str(), &attempt.stripped_prompt)
                }
            },
        };
        let mutation = state.run_mutation_lock.lock().await;
        if !owns_claim_and_renew_task_lease(&state, &run, &token, company_attempt.as_ref()) {
            drop(mutation);
            abort_attempt(&state, &actor, worktree_id.as_deref()).await;
            return None;
        }
        let turn = match actor
            .session
            .prompt(
                vec![ContentBlock::Text {
                    text: prompt_text.clone(),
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
                    let _ = actor.session.cancel(Some(&turn)).await;
                    if tokio::time::timeout(Duration::from_secs(6), &mut drive)
                        .await
                        .is_err()
                    {
                        state.supervisor.stop_session(session_id.as_str());
                    }
                    // Leaving this block drops the drive future before any
                    // checkpoint, merge or settlement can run.
                    None
                }
            }
        };
        let mutation = state.run_mutation_lock.lock().await;
        if !owns_claim_and_renew_task_lease(&state, &run, &token, company_attempt.as_ref()) {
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
            // Company task returns to Ready so the post-approval fresh
            // attempt can claim it again under its new run token.
            if let Some(attempt) = &company_attempt {
                let _ = state.scheduler.company_settle_task(
                    &attempt.task.id,
                    &token,
                    TaskState::Ready,
                    worktree_id.as_deref(),
                    None,
                    None,
                );
            }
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
                Err(crate::scheduler::SchedulerError::ClaimLost { .. }) => {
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

        // Worktree merge / discard. Company attempts intercept BEFORE
        // merge: Work goes to independent review (never auto-merge),
        // CEO Synthesis creates tasks from the plan, and only an
        // approved Review merges (inside apply_review).
        let mut merge_note = String::new();
        let mut company_handled = false;
        if let Some(attempt) = &company_attempt {
            company_handled = true;
            let store = state.scheduler.store();
            let now_u64 = u64::try_from(now_ms().max(0)).unwrap_or(0);
            match attempt.task.kind {
                TaskKind::Work => {
                    if state_marker == RunState::Done {
                        match &worktree {
                            Some(created) if run.isolation == RunIsolation::Worktree => {
                                match write_review_diff(created, &attempt.task.id).await {
                                    Ok(()) => {
                                        let settled_review = state
                                            .scheduler
                                            .company_settle_task(
                                                &attempt.task.id,
                                                &token,
                                                TaskState::Review,
                                                worktree_id.as_deref(),
                                                None,
                                                None,
                                            )
                                            .unwrap_or(false);
                                        if settled_review {
                                            let _ =
                                                state.scheduler.company_set_task_resolved_model(
                                                    &attempt.task.id,
                                                    actor.session.last_model_call_model().as_ref(),
                                                );
                                        }
                                        let review_ready = settled_review
                                            && company::prepare_review(
                                                store,
                                                &attempt.task,
                                                &attempt.employee.id,
                                                worktree_id.as_deref().unwrap_or_default(),
                                                now_u64,
                                            )
                                            .unwrap_or(false);
                                        if review_ready {
                                            merge_note =
                                                "Company work awaiting independent review."
                                                    .to_string();
                                            stop_reason = Some("awaiting_review".to_string());
                                        } else {
                                            state_marker = RunState::Failed;
                                            stop_reason = Some("company_review_failed".to_string());
                                            error_text = Some(
                                                "Company review preparation failed.".to_string(),
                                            );
                                        }
                                    }
                                    Err(error) => {
                                        let _ = state.scheduler.company_settle_task(
                                            &attempt.task.id,
                                            &token,
                                            TaskState::Failed,
                                            worktree_id.as_deref(),
                                            None,
                                            None,
                                        );
                                        state_marker = RunState::Failed;
                                        stop_reason = Some("company_diff_failed".to_string());
                                        error_text = Some(error);
                                    }
                                }
                            }
                            _ => {
                                let _ = state.scheduler.company_settle_task(
                                    &attempt.task.id,
                                    &token,
                                    TaskState::Failed,
                                    None,
                                    None,
                                    None,
                                );
                                state_marker = RunState::Failed;
                                stop_reason = Some("company_requires_worktree".to_string());
                                error_text = Some(
                                    "Company work tasks require worktree isolation.".to_string(),
                                );
                            }
                        }
                    } else if state_marker == RunState::Cancelled {
                        let _ = state.scheduler.company_settle_task(
                            &attempt.task.id,
                            &token,
                            TaskState::Ready,
                            None,
                            None,
                            None,
                        );
                        if let Some(id) = &worktree_id {
                            let _ = discard_worktree_by_id(&state, id).await;
                        }
                    } else {
                        let _ = state.scheduler.company_settle_task(
                            &attempt.task.id,
                            &token,
                            TaskState::Failed,
                            worktree_id.as_deref(),
                            None,
                            None,
                        );
                        if let Some(id) = &worktree_id {
                            let _ = state.scheduler.update_worktree_state(
                                id,
                                WorktreeState::Leftover,
                                None,
                                Some(now_ms()),
                            );
                        }
                    }
                }
                TaskKind::Synthesis => {
                    if state_marker == RunState::Done {
                        let plan_text = worktree
                            .as_ref()
                            .map(|created| read_ceo_plan(&created.path))
                            .unwrap_or_default();
                        match company::finalize_ceo_plan(
                            store,
                            &attempt.task,
                            &token,
                            &plan_text,
                            now_u64,
                        ) {
                            Ok(created_ids) => {
                                merge_note =
                                    format!("CEO plan created {} task(s).", created_ids.len());
                                if let Some(id) = &worktree_id {
                                    let _ = discard_worktree_by_id(&state, id).await;
                                }
                            }
                            Err(error) => {
                                state_marker = RunState::Failed;
                                stop_reason = Some(error.clone());
                                error_text = Some(error);
                                if let Some(id) = &worktree_id {
                                    let _ = state.scheduler.update_worktree_state(
                                        id,
                                        WorktreeState::Leftover,
                                        None,
                                        Some(now_ms()),
                                    );
                                }
                            }
                        }
                    } else if state_marker == RunState::Cancelled {
                        let _ = state.scheduler.company_settle_task(
                            &attempt.task.id,
                            &token,
                            TaskState::Ready,
                            None,
                            None,
                            None,
                        );
                        if let Some(id) = &worktree_id {
                            let _ = discard_worktree_by_id(&state, id).await;
                        }
                    } else {
                        let _ = state.scheduler.company_settle_task(
                            &attempt.task.id,
                            &token,
                            TaskState::Failed,
                            worktree_id.as_deref(),
                            None,
                            None,
                        );
                        if let Some(id) = &worktree_id {
                            let _ = state.scheduler.update_worktree_state(
                                id,
                                WorktreeState::Leftover,
                                None,
                                Some(now_ms()),
                            );
                        }
                    }
                }
                TaskKind::Review => {
                    let work_task = attempt
                        .task
                        .review_of
                        .as_ref()
                        .and_then(|id| state.scheduler.company_get_task(id).ok().flatten());
                    let stored_review_task = state
                        .scheduler
                        .company_get_task(&attempt.task.id)
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| attempt.task.clone());
                    let recorded = stored_review_task.review.clone();
                    let tool_called = actor.session.submit_review_called();
                    let review_to_apply = match &work_task {
                        Some(_) => {
                            if let Some(recorded) = recorded {
                                Some(recorded)
                            } else if state_marker == RunState::Done {
                                let doc_text = if !final_text.trim().is_empty() {
                                    final_text.clone()
                                } else {
                                    worktree
                                        .as_ref()
                                        .map(|created| {
                                            read_review_output(
                                                &created.path,
                                                &attempt.task.id,
                                                run.started_at_ms.unwrap_or(0),
                                            )
                                        })
                                        .unwrap_or_default()
                                };
                                Some(company::resolve_review_for_run(
                                    None,
                                    tool_called,
                                    &attempt.employee.id,
                                    reviewer_model.clone(),
                                    &doc_text,
                                    now_u64,
                                ))
                            } else {
                                None
                            }
                        }
                        None => None,
                    };
                    match (work_task.as_ref(), review_to_apply.as_ref()) {
                        (Some(work), Some(review)) => {
                            let meta = windagent_workspace::ChangeSetMeta {
                                source: ChangeSource::Agent,
                                session_id: Some(session_id.clone()),
                                turn_id: Some(turn.clone()),
                                tool_call_id: None,
                            };
                            let merge_fut = async {
                                match &worktree {
                                    Some(created) => merge_worktree_changes(
                                        &state,
                                        &main_workspace,
                                        created,
                                        meta,
                                    )
                                    .await
                                    .map(|merged| merged.changeset.map(|changeset| changeset.id)),
                                    None => Err("company_requires_worktree".to_string()),
                                }
                            };
                            match company::finalize_review(
                                store,
                                &stored_review_task,
                                &token,
                                work,
                                review,
                                settings.company.as_ref(),
                                merge_fut,
                            )
                            .await
                            {
                                Ok(company::ReviewOutcome::Merged(changeset_id)) => {
                                    fields.merge_state = Some(MergeState::Merged);
                                    merge_note = match &changeset_id {
                                        Some(id) => {
                                            format!("Review approved; merged ChangeSet {id}.")
                                        }
                                        None => {
                                            "Review approved; merged with no changes.".to_string()
                                        }
                                    };
                                    if let Some(id) = &worktree_id {
                                        let _ = discard_worktree_by_id(&state, id).await;
                                    }
                                }
                                Ok(company::ReviewOutcome::Requeued) => {
                                    merge_note =
                                        "Review requested changes; work requeued.".to_string();
                                }
                                Ok(company::ReviewOutcome::Escalated) => {
                                    merge_note = "Review escalated to owner.".to_string();
                                    emit_approvals_changed(&state).await;
                                }
                                Ok(company::ReviewOutcome::Failed) => {
                                    merge_note = "Review failed the work.".to_string();
                                }
                                Err(error) => {
                                    fields.merge_state = Some(MergeState::Conflict);
                                    state_marker = RunState::Failed;
                                    stop_reason = Some("merge_conflict".to_string());
                                    error_text = Some(error);
                                }
                            }
                        }
                        (Some(work), None) => match state_marker {
                            RunState::Cancelled => {
                                let _ = state.scheduler.company_settle_task(
                                    &attempt.task.id,
                                    &token,
                                    TaskState::Ready,
                                    None,
                                    None,
                                    None,
                                );
                                let _ = work;
                            }
                            _ => {
                                let _ = state.scheduler.company_settle_task(
                                    &attempt.task.id,
                                    &token,
                                    TaskState::Failed,
                                    None,
                                    None,
                                    None,
                                );
                                let _ = state
                                    .scheduler
                                    .company_requeue_reviewed_task(&work.id, &work.brief.clone());
                            }
                        },
                        (None, _) => {
                            let _ = state.scheduler.company_settle_task(
                                &attempt.task.id,
                                &token,
                                TaskState::Failed,
                                None,
                                None,
                                None,
                            );
                            state_marker = RunState::Failed;
                            stop_reason = Some("company_work_missing".to_string());
                            error_text = Some("Review task has no work task.".to_string());
                        }
                    }
                }
            }
        }
        if !company_handled && let Some(created) = &worktree {
            let wt_id = worktree_id.clone().unwrap_or_default();
            if state_marker == RunState::Cancelled {
                let _ = discard_worktree_by_id(&state, &wt_id).await;
            } else if state_marker != RunState::Done {
                let _ = state.scheduler.update_worktree_state(
                    &wt_id,
                    WorktreeState::Leftover,
                    None,
                    Some(now_ms()),
                );
            } else {
                let _ = state.scheduler.update_worktree_state(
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
                        let _ = state.scheduler.update_worktree_state(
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
                                .emit(windagent_protocol::v3::WorkspaceUpdate::ReviewChanged {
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
                        let _ = state.scheduler.update_worktree_state(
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
        if matches!(
            result,
            Err(crate::scheduler::SchedulerError::ClaimLost { .. })
        ) && let Some(id) = &worktree_id
        {
            let _ = discard_worktree_by_id(&state, id).await;
        }
        state.drive_scheduler_tick();
        None
    }
}

/// Builds the structured company context for a claimed task: the
/// context-pack text plus the attempt-start profile snapshot (id and
/// MCP/ACP allowlists). Returns None when the goal row is gone (pack
/// would be meaningless).
fn company_context_pack(
    state: &Arc<HostState>,
    attempt: &CompanyAttempt,
    settings: &windagent_protocol::v3::HostSettings,
) -> Option<CompanyContext> {
    let task = &attempt.task;
    let goal = state
        .scheduler
        .company_get_goal(&task.goal_id)
        .ok()
        .flatten()?;
    let departments = state
        .scheduler
        .company_list_departments()
        .unwrap_or_default();
    let department_id = task
        .department_id
        .as_ref()
        .unwrap_or(&attempt.employee.department_id);
    let department_name = departments
        .iter()
        .find(|dept| &dept.id == department_id)
        .map(|dept| dept.name.as_str())
        .unwrap_or("");
    let manager_name = attempt
        .employee
        .reports_to
        .as_ref()
        .and_then(|id| state.scheduler.company_get_employee(id).ok().flatten())
        .map(|manager| manager.name);
    let mut dependencies = Vec::new();
    for dependency_id in &task.depends_on {
        let Some(dependency) = state
            .scheduler
            .company_get_task(dependency_id)
            .ok()
            .flatten()
        else {
            continue;
        };
        let mut body = dependency.brief.clone();
        if let Some(worktree_id) = &dependency.worktree_id
            && let Ok(Some(row)) = state.scheduler.get_worktree(worktree_id)
        {
            let report = Path::new(&row.path)
                .join(".windagent/out")
                .join(format!("{}.md", dependency_id.as_str()));
            if let Ok(text) = std::fs::read_to_string(&report) {
                body = text;
            }
        }
        dependencies.push(company::DependencyArtifact {
            title: dependency.title.clone(),
            body,
        });
    }
    let project = task
        .project_id
        .as_ref()
        .and_then(|id| state.scheduler.company_get_project(id).ok().flatten());
    let (soul, employee_memory) =
        crate::employee_docs::prompt_docs(&state.profile_root, &attempt.employee);
    Some(CompanyContext {
        text: company::build_context_pack(&company::ContextPackInput {
            goal: &goal,
            project: project.as_ref(),
            task,
            employee: &attempt.employee,
            department_name,
            manager_name: manager_name.as_deref(),
            dependencies,
            budget_line: company::background_budget_line(&settings.budgets),
            soul: soul.as_deref(),
            employee_memory: employee_memory.as_deref(),
        }),
        department_id: Some(department_id.as_str().to_string()),
        project_id: task.project_id.as_ref().map(|id| id.as_str().to_string()),
        employee_id: Some(attempt.employee.id.as_str().to_string()),
        task_id: Some(task.id.as_str().to_string()),
        goal_id: Some(task.goal_id.as_str().to_string()),
        mcp_servers: attempt.employee.mcp_servers.clone(),
        acp_agents: attempt.employee.acp_agents.clone(),
    })
}

/// Reopens an existing registry worktree (company retry/review reuse).
/// The clean-HEAD snapshot is rebuilt from the fingerprints the worker
/// saved beside its review diff; `before` hashes drive the merge diff.
fn open_existing_worktree(
    state: &Arc<HostState>,
    worktree_id: &str,
    before_task_id: &CompanyTaskId,
) -> Option<Worktree> {
    let row = state.scheduler.get_worktree(worktree_id).ok()??;
    if row.state == WorktreeState::Discarded {
        return None;
    }
    let path = PathBuf::from(&row.path);
    if !path.is_dir() {
        return None;
    }
    let workspace = state.registry.open(&path).ok()?;
    let before = load_before_snapshot(&path, before_task_id, &workspace);
    let meta = crate::worktree::load_meta(&path);
    Some(Worktree {
        path,
        workspace_id: workspace.id().clone(),
        workspace,
        before,
        base_head_sha: row.base_head_sha,
        setup_state: meta.setup_state,
        setup_log_tail: meta.setup_log_tail,
        config_warnings: meta.warnings,
    })
}

fn load_before_snapshot(
    worktree_root: &Path,
    task_id: &CompanyTaskId,
    workspace: &Arc<Workspace>,
) -> windagent_workspace::Snapshot {
    let file = worktree_root
        .join(".windagent/review")
        .join(format!("{}.before.json", task_id.as_str()));
    if let Ok(text) = std::fs::read_to_string(&file)
        && let Ok(saved) =
            serde_json::from_str::<std::collections::BTreeMap<String, (String, u64)>>(&text)
    {
        let mut files = std::collections::BTreeMap::new();
        for (path, (sha256, size)) in saved {
            files.insert(
                path,
                windagent_workspace::FileFingerprint {
                    size,
                    mtime_ms: 0,
                    mtime_ns: 0,
                    sha256,
                    // Never reuse a stored hash for a later snapshot.
                    racy: true,
                },
            );
        }
        return windagent_workspace::Snapshot {
            workspace_id: workspace.id().clone(),
            files,
        };
    }
    // shortcut: no saved fingerprints (worktree predates the gate);
    // current files become the baseline, so a later merge is a no-op.
    windagent_workspace::snapshot(workspace).unwrap_or(windagent_workspace::Snapshot {
        workspace_id: workspace.id().clone(),
        files: std::collections::BTreeMap::new(),
    })
}

/// Writes the bounded, secret-redacted diff artifact the reviewer
/// reads, plus the before-fingerprints the eventual merge needs.
pub(crate) async fn write_review_diff(
    created: &Worktree,
    task_id: &CompanyTaskId,
) -> Result<(), String> {
    let workspace = Arc::clone(&created.workspace);
    let before = created.before.clone();
    let after = tokio::task::spawn_blocking(move || {
        windagent_workspace::snapshot_with(&workspace, Some(&before))
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())?;
    let changes = windagent_workspace::diff(&created.before, &after);
    let mut text = String::new();
    for change in &changes {
        let kind = match change.kind {
            windagent_workspace::FileChangeKind::Created => "created",
            windagent_workspace::FileChangeKind::Updated => "updated",
            windagent_workspace::FileChangeKind::Deleted => "deleted",
        };
        text.push_str(&format!("=== {kind}: {} ===\n", change.path));
        if change.kind != windagent_workspace::FileChangeKind::Deleted {
            let path = created
                .path
                .join(change.path.replace('/', std::path::MAIN_SEPARATOR_STR));
            match std::fs::read(&path) {
                Ok(bytes) => text.push_str(&String::from_utf8_lossy(&bytes)),
                Err(error) => text.push_str(&format!("(unreadable: {error})")),
            }
            text.push('\n');
        }
        if text.len() >= company::DIFF_CAP_BYTES {
            break;
        }
    }
    let (redacted, _) = redact_secrets(&text);
    let text = company::truncate_capped(&redacted, company::DIFF_CAP_BYTES);
    let dir = created.path.join(".windagent/review");
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    std::fs::write(
        dir.join(format!("{}.diff", task_id.as_str())),
        text.as_bytes(),
    )
    .map_err(|error| error.to_string())?;
    let saved: std::collections::BTreeMap<String, (String, u64)> = created
        .before
        .files
        .iter()
        .map(|(path, fingerprint)| (path.clone(), (fingerprint.sha256.clone(), fingerprint.size)))
        .collect();
    let saved_text = serde_json::to_string(&saved).map_err(|error| error.to_string())?;
    std::fs::write(
        dir.join(format!("{}.before.json", task_id.as_str())),
        saved_text.as_bytes(),
    )
    .map_err(|error| error.to_string())
}

/// Newest `.windagent/plans/*.md` content. Plan mode's `write_plan`
/// lands there (there is no direct file-write tool in Plan mode), so
/// the executor reads CEO/reviewer output back from that location.
fn latest_plan_text(worktree_root: &Path, require_fenced_json: bool) -> String {
    let dir = worktree_root.join(".windagent/plans");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return String::new();
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
        .filter_map(|path| {
            let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok()?;
            Some((modified, path))
        })
        .collect();
    files.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    for (_, path) in files {
        if let Ok(text) = std::fs::read_to_string(&path)
            && (!require_fenced_json || text.contains("```json"))
        {
            return text;
        }
    }
    String::new()
}

pub(crate) fn read_ceo_plan(worktree_root: &Path) -> String {
    let direct = worktree_root.join(".windagent/out/ceo-plan.md");
    if let Ok(text) = std::fs::read_to_string(&direct) {
        return text;
    }
    latest_plan_text(worktree_root, true)
}

pub(crate) fn read_review_output(
    worktree_root: &Path,
    review_task_id: &CompanyTaskId,
    started_at_ms: i64,
) -> String {
    // Only a review-task-keyed artifact written during this review run can
    // be trusted; maker-written work-task-keyed files and stale files from
    // earlier rounds are ignored.
    let path = worktree_root
        .join(".windagent/review")
        .join(format!("{}.json", review_task_id.as_str()));
    let Ok(metadata) = std::fs::metadata(&path) else {
        return String::new();
    };
    let modified_ms = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    if modified_ms < started_at_ms {
        return String::new();
    }
    std::fs::read_to_string(&path).unwrap_or_default()
}

/// Owner approval of an escalated review: merges the parked work task's
/// worktree through the same path an Approved review uses and returns the
/// created ChangeSet id. The caller holds the run mutation lock and settles
/// the work task Done / deletes the approval entry.
pub(crate) async fn merge_escalated_worktree(
    state: &Arc<HostState>,
    work_task: &CompanyTask,
) -> Result<Option<windagent_protocol::v3::ChangeSetId>, String> {
    let worktree_id = work_task
        .worktree_id
        .as_deref()
        .ok_or_else(|| "company_requires_worktree".to_string())?;
    merge_company_worktree(state, worktree_id, &work_task.id).await
}

/// Merges a company worktree whose review diff/before snapshot was written
/// under `before_task_id` (PH22 review gate and escalation approval).
pub(crate) async fn merge_company_worktree(
    state: &Arc<HostState>,
    worktree_id: &str,
    before_task_id: &CompanyTaskId,
) -> Result<Option<windagent_protocol::v3::ChangeSetId>, String> {
    let row = state
        .scheduler
        .get_worktree(worktree_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "company_worktree_missing".to_string())?;
    let workspace_id = row
        .workspace_id
        .clone()
        .or_else(|| {
            row.run_id
                .as_ref()
                .and_then(|run_id| state.scheduler.run_row(run_id).ok())
                .map(|run| run.workspace_id)
        })
        .ok_or_else(|| "company_worktree_workspace_missing".to_string())?;
    let created = open_existing_worktree(state, worktree_id, before_task_id)
        .ok_or_else(|| "company_worktree_missing".to_string())?;
    let main_actor = state
        .ensure_workspace(&workspace_id)
        .await
        .map_err(|error| error.as_str().to_string())?;
    let session_id = row
        .run_id
        .as_ref()
        .and_then(|run_id| state.scheduler.run_row(run_id).ok())
        .and_then(|run| run.session_id);
    let meta = windagent_workspace::ChangeSetMeta {
        source: ChangeSource::Agent,
        session_id,
        turn_id: None,
        tool_call_id: None,
    };
    let merged = merge_worktree_changes(state, &main_actor.workspace, &created, meta).await?;
    Ok(merged.changeset.map(|changeset| changeset.id))
}

async fn checkpoint_id_of(
    state: &Arc<HostState>,
    workspace_id: &WorkspaceId,
    session_id: &SessionId,
    turn_id: &windagent_protocol::v3::TurnId,
) -> Option<String> {
    let metas = state.checkpoints.list(workspace_id, None).await.ok()?;
    metas
        .iter()
        .filter(|meta| {
            meta.session_id == *session_id
                && meta.turn_id == *turn_id
                && meta.kind == windagent_protocol::v3::CheckpointKind::TurnStart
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

/// Emits `approvals/changed` with the current pending count.
pub(crate) async fn emit_approvals_changed(state: &Arc<HostState>) {
    let Some(notifier) = state.notifier() else {
        return;
    };
    let count = state
        .scheduler
        .list_runs(None, None, Some(RunState::NeedsApproval), 10_000)
        .map(|runs| runs.len() as u64)
        .unwrap_or(0);
    let company_count = if state.company_migration_applied() {
        0
    } else {
        state
            .scheduler
            .store()
            .list_company_approvals(None)
            .map(|entries| entries.len() as u64)
            .unwrap_or(0)
    };
    let orch_count = state
        .scheduler
        .store()
        .with_conn(crate::orchestration::store::count_pending_orch_approvals)
        .unwrap_or(0);
    notifier
        .notify_approvals_changed(
            count
                .saturating_add(company_count)
                .saturating_add(orch_count),
        )
        .await;
}

/// Discards one registry worktree: git removal, directory deletion, and the
/// registry row moves to `discarded` (DES-G5-307 deliberate path).
pub(crate) async fn discard_worktree_by_id(
    state: &Arc<HostState>,
    worktree_id: &str,
) -> Result<(), String> {
    let Some(row) = state
        .scheduler
        .get_worktree(worktree_id)
        .map_err(|error| error.to_string())?
    else {
        return Ok(());
    };
    let path = PathBuf::from(&row.path);
    let root = state.profile_root.root().join("worktrees");
    if path.parent() != Some(root.as_path())
        || path.file_name().and_then(|name| name.to_str()) != Some(worktree_id)
    {
        return Err("Đường dẫn worktree không khớp registry.".to_string());
    }

    if std::fs::symlink_metadata(&path).is_ok_and(|metadata| is_reparse_point(&metadata)) {
        let error = "Từ chối xóa worktree qua reparse point.".to_string();
        state
            .scheduler
            .update_worktree_state(worktree_id, WorktreeState::Leftover, None, Some(now_ms()))
            .map_err(|error| error.to_string())?;
        state.log.log(
            "background_worktree_discard_failed",
            json!({"worktree_id": worktree_id, "error": error}),
        );
        return Err(error);
    }
    let worktree_ws_id = state
        .registry
        .open(&path)
        .map(|workspace| workspace.id().clone())
        .unwrap_or_else(|_| WorkspaceId::new(worktree_id.to_string()));
    let removed = crate::subagents::remove_worktree(state, &path, &worktree_ws_id).await;
    let remaining = match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Ok(_) => Some(
            removed
                .err()
                .unwrap_or_else(|| "Thư mục worktree vẫn tồn tại.".to_string()),
        ),
        Err(error) => Some(error.to_string()),
    };
    if let Some(error) = remaining {
        state
            .scheduler
            .update_worktree_state(worktree_id, WorktreeState::Leftover, None, Some(now_ms()))
            .map_err(|error| error.to_string())?;
        state.log.log(
            "background_worktree_discard_failed",
            json!({
                "worktree_id": worktree_id,
                "run_id": row.run_id,
                "error": error,
            }),
        );
        return Err(error);
    }
    if let Some(ws_id) = &row.workspace_id
        && let Some(record) = state.record(ws_id)
    {
        let _worktree_lock =
            crate::git::repo::lock_worktree_repo(&state.git, Path::new(&record.root)).await;
        let _ = crate::git::repo::run_git(
            Path::new(&record.root),
            &["worktree", "prune"],
            CancellationToken::new(),
        )
        .await;
    }
    state
        .scheduler
        .update_worktree_state(worktree_id, WorktreeState::Discarded, None, Some(now_ms()))
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// Discards the worktree owned by a run row, if any (retry/decide paths).
pub(crate) async fn discard_run_worktree(
    state: &Arc<HostState>,
    run: &RunRow,
) -> Result<(), String> {
    match &run.worktree_id {
        Some(worktree_id) => discard_worktree_by_id(state, worktree_id).await,
        None => Ok(()),
    }
}

/// Restores the shared workspace to the attempt's start checkpoint before a
/// fresh attempt re-runs the prompt (DES-G5-306).
pub(crate) async fn restore_shared_checkpoint(
    state: &Arc<HostState>,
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
    state: &HostState,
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
            crate::git::repo::lock_worktree_repo(&state.git, Path::new(&record.root)).await;
        let Ok(list) = crate::git::repo::run_git(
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
pub(crate) async fn reconcile_worktrees(state: &Arc<HostState>) {
    let rows = state.scheduler.list_worktrees().unwrap_or_default();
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
                let _ = state.scheduler.delete_worktree(&row.worktree_id);
            } else {
                let _ = state.scheduler.update_worktree_state(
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
                let _ = state.scheduler.update_worktree_state(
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
            if id.is_empty() || state.scheduler.get_worktree(&id).ok().flatten().is_some() {
                continue;
            }
            let _ = state.scheduler.insert_worktree(&WorktreeRow {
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
            scope: windagent_protocol::v3::BudgetScope::Department,
            provider_id: None,
            scope_id: Some("eng".to_string()),
            period: windagent_protocol::v3::BudgetPeriod::Day,
            limit_usd: "50".to_string(),
        }
    }

    #[test]
    fn budget_pending_has_budget_category_and_stable_action_key() {
        let budget = budget_fixture();
        let pending = budget_pending(&budget, "hết ngân sách");
        assert_eq!(pending.category, PermissionCategory::Budget);
        assert_eq!(pending.action_key, budget_action_key(&budget));
        let identity = windagent_gateway::budget::budget_identity(&budget);
        assert!(
            identity.starts_with("budget:dept:department:eng||day|"),
            "{identity}"
        );
        assert!(
            identity.contains(&windagent_gateway::budget::period_key(
                windagent_protocol::v3::BudgetPeriod::Day
            )),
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
            company: None,
        };
        let budget = budget_fixture();
        let verdict = windagent_agent::BackgroundGuard::on_budget_exhausted(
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
        let allowed =
            windagent_agent::BackgroundGuard::on_budget_exhausted(&guard, None, "hết ngân sách")
                .now_or_never()
                .expect("budget verdict resolves");
        assert_eq!(allowed, BackgroundVerdict::Allow);

        let mut preapproved = guard;
        preapproved
            .ctx
            .preapproved_keys
            .push(budget_action_key(&budget));
        let verdict = windagent_agent::BackgroundGuard::on_budget_exhausted(
            &preapproved,
            Some(&budget),
            "hết ngân sách",
        )
        .now_or_never()
        .expect("budget verdict resolves");
        assert_eq!(verdict, BackgroundVerdict::AutoAllow);
    }

    #[test]
    fn review_output_ignores_maker_keyed_and_stale_artifacts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let review_dir = root.join(".windagent/review");
        std::fs::create_dir_all(&review_dir).unwrap();
        let approved =
            "{\"verdict\":\"approved\",\"criteria\":[],\"blocking\":[],\"non_blocking\":[]}";
        // A maker-planted work-task-keyed artifact is never read.
        std::fs::write(review_dir.join("work-1.json"), approved).unwrap();
        let ignored = read_review_output(root, &CompanyTaskId::from("review-1"), 0);
        assert!(ignored.is_empty());
        let fallback = company::resolve_review_for_run(
            None,
            false,
            &windagent_protocol::v3::EmployeeId::from("reviewer"),
            None,
            &ignored,
            10,
        );
        assert_eq!(
            fallback.verdict,
            windagent_protocol::v3::ReviewVerdict::ChangesRequested
        );

        // A review-keyed artifact written before the review run started is stale.
        std::fs::write(review_dir.join("review-1.json"), approved).unwrap();
        let stale = read_review_output(root, &CompanyTaskId::from("review-1"), now_ms() + 60_000);
        assert!(stale.is_empty());
        // A review-keyed artifact written during the run is accepted.
        let fresh = read_review_output(root, &CompanyTaskId::from("review-1"), 0);
        assert!(fresh.contains("approved"));
    }
}
