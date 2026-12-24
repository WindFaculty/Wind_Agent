//! Coordinator and human approval of worker permission requests
//! (DOC-AUTO-005 · DES-ORCH-015, TASK-ORCH-011).
//!
//! A worker `Ask` becomes an `orch_approvals` row and an `approval` mail in
//! the Run mailbox; the same request is visible in the human `approvals/list`
//! inbox. The first answer wins (atomic `pending -> deciding` claim), is
//! audited once (`AuditKind::Permission`) and returns to the worker as an
//! `answer` mail. Coordinator allows (`orch_reply` only) pass the toggle and
//! the approval scope, then run the G7 safety judge fail-closed; humans
//! (`approvals/decide`, `orch/message.reply`) decide directly. Hard policy
//! denials never produce an approval row.

use std::path::Path;
use std::sync::{Arc, Weak};

use futures_util::future::BoxFuture;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use windagent_agent::worker_kind::WorkerKind;
use windagent_agent::{BackgroundGuard, BackgroundVerdict, Session};
use windagent_gateway::safety::{JudgeRequest, SafetyVerdict, VerdictKind};
use windagent_policy::{
    Action, AgentKind, CanonicalPath, CommandContext, Decision, auto_mode_block, classify,
    is_secret_path,
};
use windagent_protocol::redaction::redact_secrets;
use windagent_protocol::v3::{
    ApprovalEntry, ApprovalsDecideParams, ApprovalsDecideResult, AutonomyLevel, CompanyTaskId,
    EmployeeId, ErrorCode, MemoryScope, OrchApprovalDecision, OrchDispatchId, OrchIsolation,
    OrchMessage, OrchMessageId, OrchMessageKind, OrchMessageReplyParams, OrchRunId, OrchTaskId,
    OrchWorker, PermissionCategory, RunApprovalDecision, RunId, RunState, SafeU64, ScheduleId,
    SessionId, WorkspaceId,
};
use windagent_store::{AuditKind, AuditRecord, eventlog::now_ms};

use super::events::flush_orch_updates;
use super::lifecycle::receipt_payload_hash;
use super::mailbox::{
    self, SendMessage, SendOptions, dispatch_mailbox, run_mailbox, send_message_tx,
};
use crate::base::Base;
use crate::safety::{describe, judge_worker_approval};
use crate::scheduler::executor::{emit_approvals_changed, pending_for_action};
use crate::state::HostState;
use crate::work::orchestration::{
    APPROVAL_KIND_COMPANY_REVIEW, APPROVAL_KIND_WORKER, OrchApprovalRow, OrchReceipt, bare,
    cancel_orch_approvals_tx, claim_orch_approval, consume_allowed_orch_approval,
    fetch_orch_approval, fetch_orch_approval_by_message, fetch_orch_dispatch, fetch_orch_message,
    fetch_orch_receipt, finalize_orch_approval, find_dispatch_grant, find_orch_approvals,
    insert_orch_approval_row, insert_orch_receipt_row, list_pending_orch_approvals,
    new_orch_approval_id, release_orch_approval_claim,
};
use crate::work::{StoreError, WorkStore};

/// Id API v4 gives a background approval (worker, run or review): the same
/// question keeps its id between two lists, and a worker view reports the
/// same id as `approval_id`.
#[must_use]
pub(crate) fn background_approval_id(
    run_id: &str,
    dispatch_id: Option<&str>,
    action_key: &str,
) -> String {
    use sha2::{Digest, Sha256};
    let key = format!("{}\n{}\n{}", run_id, dispatch_id.unwrap_or(""), action_key);
    let hash = Sha256::digest(key.as_bytes());
    hash[..12]
        .iter()
        .fold("apr_".to_owned(), |id, byte| format!("{id}{byte:02x}"))
}

fn now_safe() -> SafeU64 {
    SafeU64::new(u64::try_from(now_ms().max(0)).unwrap_or(0))
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Approval error carrying the protocol [`ErrorCode`]; `wire()` renders the
/// `"<code>: <message>"` form the coordinator tool layer expects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ApprovalError {
    pub(crate) code: Box<ErrorCode>,
    pub(crate) message: String,
}

impl ApprovalError {
    fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code: Box::new(code),
            message: message.into(),
        }
    }

    fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidParams, message)
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, message)
    }

    fn policy_denied(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::PolicyDenied, message)
    }

    fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }

    fn answer_conflict(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::AnswerConflict, message)
    }

    fn request_conflict(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::RequestConflict, message)
    }

    /// `"<code>: <message>"` for the coordinator tool error channel.
    pub(crate) fn wire(&self) -> String {
        format!("{}: {}", self.code.as_str(), self.message)
    }

    fn from_wire(wire: String) -> Self {
        let (code, _) = wire.split_once(':').unwrap_or(("", wire.as_str()));
        let code = match code.trim() {
            "invalid_params" => ErrorCode::InvalidParams,
            "not_found" => ErrorCode::NotFound,
            "policy_denied" => ErrorCode::PolicyDenied,
            "answer_conflict" => ErrorCode::AnswerConflict,
            "request_conflict" => ErrorCode::RequestConflict,
            "lifecycle_conflict" => ErrorCode::LifecycleConflict,
            "stale_dispatch" => ErrorCode::StaleDispatch,
            _ => ErrorCode::Internal,
        };
        Self {
            code: Box::new(code),
            message: wire,
        }
    }
}

impl std::fmt::Display for ApprovalError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.wire())
    }
}

impl From<StoreError> for ApprovalError {
    fn from(error: StoreError) -> Self {
        Self::internal(error.to_string())
    }
}

impl From<serde_json::Error> for ApprovalError {
    fn from(error: serde_json::Error) -> Self {
        Self::internal(error.to_string())
    }
}

fn mailbox_store_err(error: mailbox::MailboxError) -> StoreError {
    StoreError::Io(std::io::Error::other(error.to_string()))
}

// ---------------------------------------------------------------------------
// Approval scope (DES-ORCH-015)
// ---------------------------------------------------------------------------

/// What the coordinator may do with one worker permission request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalScope {
    /// The coordinator may allow (through the toggle and the G7 judge).
    Coordinator,
    /// Only a human may allow; coordinator allow answers `policy_denied`.
    HumanOnly(String),
    /// No one may allow; policy already denies the action.
    HardDeny(String),
}

fn action_outside_workspace(action: &Action) -> bool {
    match action {
        Action::ReadFile { facts, .. }
        | Action::WriteFile { facts, .. }
        | Action::DeleteFile { facts, .. } => !facts.inside_workspace,
        Action::RunCommand { cwd, .. } => !cwd.inside_workspace,
        Action::MemoryWrite {
            scope: MemoryScope::User,
        } => true,
        _ => false,
    }
}

fn action_is_secret(action: &Action) -> bool {
    match action {
        Action::ReadFile { facts, .. }
        | Action::WriteFile { facts, .. }
        | Action::DeleteFile { facts, .. } => facts.is_secret,
        _ => false,
    }
}

fn delete_inside_workspace(action: &Action) -> bool {
    match action {
        Action::DeleteFile { facts, .. } => facts.inside_workspace && !facts.is_secret,
        Action::RunCommand {
            command_line,
            shell,
            cwd,
            workspace_root,
            secret_dirs,
            ..
        } => {
            if !cwd.inside_workspace {
                return false;
            }
            // A delete command that also touches an outside path, a secret
            // file or an unanalysable construct is never coordinator-only.
            let classification = classify(
                command_line,
                *shell,
                &CommandContext {
                    workspace_root,
                    secret_dirs,
                },
            );
            !classification.dynamic
                && !classification.matches.is_empty()
                && classification
                    .matches
                    .iter()
                    .all(|item| item.category == PermissionCategory::Delete)
        }
        _ => false,
    }
}

/// Classifies one worker permission `Ask` (or an auto-mode blocked action).
/// Coordinator approval is limited to `Delete` inside the workspace,
/// `BashJobOnly`, `InstallOrDownload`, `BrowserDownload` and `Action::Other`;
/// everything else is human-only, and `Decision::Deny` is never approvable.
#[must_use]
pub fn approval_scope(
    action: &Action,
    decision: &Decision,
    _workspace_root: &Path,
) -> ApprovalScope {
    if let Decision::Deny { reason } = decision {
        return ApprovalScope::HardDeny(reason.clone());
    }
    if let Some(rule) = auto_mode_block(action) {
        return ApprovalScope::HumanOnly(format!("auto mode block: {}", rule.category));
    }
    if action_outside_workspace(action) {
        return ApprovalScope::HumanOnly("outside workspace".to_string());
    }
    match action {
        Action::ExternalToolCall { .. } => {
            return ApprovalScope::HumanOnly("external tool call".to_string());
        }
        Action::SpawnAgent {
            kind: AgentKind::External(_),
            ..
        } => {
            return ApprovalScope::HumanOnly("external agent".to_string());
        }
        Action::ReadFile { path, .. } | Action::DeleteFile { path, .. }
            if action_is_secret(action) || is_secret_path(path.as_str(), &[]) =>
        {
            return ApprovalScope::HumanOnly("secret file".to_string());
        }
        _ => {}
    }
    match decision {
        Decision::Ask { category, .. } => match category {
            PermissionCategory::Delete => {
                if delete_inside_workspace(action) {
                    ApprovalScope::Coordinator
                } else {
                    ApprovalScope::HumanOnly("outside workspace".to_string())
                }
            }
            PermissionCategory::BashJobOnly
            | PermissionCategory::InstallOrDownload
            | PermissionCategory::BrowserDownload => ApprovalScope::Coordinator,
            PermissionCategory::SecretFile => ApprovalScope::HumanOnly("secret file".to_string()),
            PermissionCategory::OutsideWorkspace => {
                ApprovalScope::HumanOnly("outside workspace".to_string())
            }
            PermissionCategory::BrowserCredential => {
                ApprovalScope::HumanOnly("browser credential".to_string())
            }
            PermissionCategory::BrowserSubmit => {
                ApprovalScope::HumanOnly("browser submit".to_string())
            }
            PermissionCategory::PrivateNetwork => {
                ApprovalScope::HumanOnly("private network".to_string())
            }
            PermissionCategory::ExternalAgent => {
                ApprovalScope::HumanOnly("external agent".to_string())
            }
            PermissionCategory::GitRemoteOrReset => {
                ApprovalScope::HumanOnly("git remote or reset".to_string())
            }
            PermissionCategory::Budget => ApprovalScope::HumanOnly("budget".to_string()),
            PermissionCategory::DesktopControl => {
                ApprovalScope::HumanOnly("desktop control".to_string())
            }
        },
        Decision::Allow => {
            if matches!(action, Action::Other) {
                ApprovalScope::Coordinator
            } else {
                ApprovalScope::HumanOnly("not coordinator approvable".to_string())
            }
        }
        Decision::Deny { .. } => unreachable!("handled above"),
    }
}

fn category_text(category: PermissionCategory) -> String {
    serde_json::to_value(category)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| format!("{category:?}"))
}

fn scope_strings(scope: &ApprovalScope) -> Result<(&'static str, Option<String>), ApprovalError> {
    match scope {
        ApprovalScope::Coordinator => Ok(("coordinator", None)),
        ApprovalScope::HumanOnly(reason) => Ok(("human_only", Some(reason.clone()))),
        ApprovalScope::HardDeny(reason) => Err(ApprovalError::policy_denied(reason.clone())),
    }
}

// ---------------------------------------------------------------------------
// Pending synthesis for auto-mode blocked actions
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Worker guard
// ---------------------------------------------------------------------------

/// Background guard installed on orchestration worker sessions (PH11): a
/// worker `Ask` (or an auto-mode blocked `Allow`) creates an approval request
/// instead of pausing in the background permission table. An already allowed
/// and unconsumed row for the same action turns the retried call into a
/// one-shot `AutoAllow` without a second audit record.
pub struct WorkerApprovalGuard {
    state: Weak<HostState>,
    run_id: OrchRunId,
    task_id: OrchTaskId,
    dispatch_id: OrchDispatchId,
    workspace_id: WorkspaceId,
    /// PH22 company workers: employee MCP allowlist (None = no company
    /// policy; orchestration workers keep the previous behaviour).
    company_mcp_servers: Option<Vec<String>>,
    /// PH22 company workers: employee ACP agent allowlist.
    company_acp_agents: Option<Vec<String>>,
    /// Company workers: employee autonomy level (None = ordinary orchestration
    /// worker, PH11 behaviour unchanged). Drives auto-approval through the G7
    /// judge, human-only downgrades and audit (DES-ORCH-020).
    company_autonomy: Option<AutonomyLevel>,
    /// One human approval covers the plain Git Bash commands of this dispatch.
    bash_grant: bool,
}

/// `scope_reason` of the approval that covers a whole dispatch; also how the
/// granted row is recognised, so an ordinary one-shot approval never counts.
pub(super) const BASH_GRANT_SCOPE: &str = "git bash for the whole dispatch";
const BASH_GRANT_NOTE: &str = "Đồng ý thì mọi lệnh Git Bash thông thường của lần giao việc này \
    chạy không hỏi lại. Xóa, tệp bí mật, cài đặt, git push và đường dẫn ngoài workspace nhận ra \
    được trong lệnh vẫn hỏi riêng. Script do lệnh gọi có thể ghi ngoài workspace.";

/// Who gets [`BASH_GRANT_SCOPE`]: internal `code` workers in their own worktree.
#[must_use]
pub(super) fn bash_grant_applies(worker: &OrchWorker) -> bool {
    worker.agent == "internal"
        && worker.kind.as_deref() == Some(WorkerKind::Code.spec().name)
        && worker.isolation == OrchIsolation::Worktree
}

impl WorkerApprovalGuard {
    #[must_use]
    pub fn new(
        state: Weak<HostState>,
        run_id: OrchRunId,
        task_id: OrchTaskId,
        dispatch_id: OrchDispatchId,
        workspace_id: WorkspaceId,
    ) -> Self {
        Self {
            state,
            run_id,
            task_id,
            dispatch_id,
            workspace_id,
            company_mcp_servers: None,
            company_acp_agents: None,
            company_autonomy: None,
            bash_grant: false,
        }
    }

    #[must_use]
    pub fn with_bash_grant(mut self, enabled: bool) -> Self {
        self.bash_grant = enabled;
        self
    }

    /// True when a person already allowed Git Bash for this dispatch and this
    /// use of the grant is on record. Any failure asks again.
    async fn use_bash_grant(
        &self,
        state: &crate::sessions::Sessions,
        session: &Session,
        tool: &str,
        pending: &windagent_protocol::v3::PendingApproval,
        action_summary: &str,
    ) -> bool {
        let granted = state.work.with_conn(|conn| {
            find_dispatch_grant(conn, self.dispatch_id.as_str(), BASH_GRANT_SCOPE)
        });
        let Ok(Some(approval_id)) = granted else {
            return false;
        };
        state
            .audit
            .append(AuditRecord::new(
                AuditKind::Permission,
                json!({
                    "approval_id": approval_id,
                    "run_id": self.run_id.as_str(),
                    "task_id": self.task_id.as_str(),
                    "dispatch_id": self.dispatch_id.as_str(),
                    "session_id": session.id().as_str(),
                    "tool": tool,
                    "action_key": pending.action_key,
                    "category": category_text(pending.category),
                    "action": action_summary,
                    "details": redact_secrets(&pending.details).0,
                    "scope": BASH_GRANT_SCOPE,
                    "approver": "human_grant",
                    "decision": "allow",
                }),
            ))
            .is_ok()
            && state.audit.flush().await.is_ok()
    }

    /// Applies the company employee allowlists and autonomy (PH22 + Q7):
    /// out-of-profile MCP servers / ACP agents become human-only asks, while
    /// declared ones and Coordinator-scope asks follow the employee autonomy
    /// (G7 judge fail-closed, audit, human fallback).
    #[must_use]
    pub fn with_company_policy(
        mut self,
        mcp_servers: Vec<String>,
        acp_agents: Vec<String>,
        autonomy: AutonomyLevel,
    ) -> Self {
        self.company_mcp_servers = Some(mcp_servers);
        self.company_acp_agents = Some(acp_agents);
        self.company_autonomy = Some(autonomy);
        self
    }

    /// Company worker decision path (DES-ORCH-020): shared allowlist/scope
    /// classification plus employee autonomy. Auto-approval always runs the
    /// G7 judge (fail-closed) and is audited; judge block/error/disabled falls
    /// back to a human decision with the judge reason on the approval.
    #[allow(clippy::too_many_arguments)]
    async fn on_company_decision(
        &self,
        state: &Arc<HostState>,
        session: &Session,
        action: &Action,
        decision: &Decision,
        args: &Value,
        tool: &str,
        autonomy: AutonomyLevel,
    ) -> BackgroundVerdict {
        let root = CanonicalPath::new(&session.workspace().display_root().to_string_lossy());
        let mcp = self.company_mcp_servers.as_deref().unwrap_or(&[]);
        let acp = self.company_acp_agents.as_deref().unwrap_or(&[]);
        let ask = match crate::company_policy::company_pending_ask(
            action, decision, &root, args, tool, mcp, acp,
        ) {
            Ok(Some(ask)) => ask,
            Ok(None) => return BackgroundVerdict::Allow,
            Err(reason) => return BackgroundVerdict::Deny(reason),
        };
        let store = &state.work;
        let now = now_safe();
        match store.with_conn(|conn| {
            consume_allowed_orch_approval(
                conn,
                self.dispatch_id.as_str(),
                &ask.pending.action_key,
                now,
            )
        }) {
            Ok(true) => return BackgroundVerdict::AutoAllow,
            Ok(false) => {}
            Err(error) => {
                return BackgroundVerdict::Deny(format!(
                    "Không kiểm tra được phê duyệt đã có: {error}"
                ));
            }
        }
        let mut pending = ask.pending;
        let mut scope = ask.scope;
        let coordinator_can_approve = state
            .settings_snapshot()
            .effective_coordinator_can_approve();
        match crate::company_policy::autonomy_route(autonomy, &scope, coordinator_can_approve) {
            crate::company_policy::AutonomyRoute::HardDeny(reason) => {
                return BackgroundVerdict::Deny(reason);
            }
            crate::company_policy::AutonomyRoute::HumanOnly { reason, converted } => {
                if converted {
                    pending.reason = format!("{} ({reason})", pending.reason);
                }
                scope = ApprovalScope::HumanOnly(reason);
            }
            crate::company_policy::AutonomyRoute::Judge => {
                let (judge_action, judge_request) = crate::company_policy::prepare_judge(
                    session,
                    action,
                    &ask.effective_decision,
                    args,
                    tool,
                );
                let verdict = judge_worker_approval(state, judge_request.as_ref()).await;
                let judge_allowed = verdict.kind == VerdictKind::Allow && !verdict.fail_closed;
                let note = if judge_allowed {
                    let base = crate::company_policy::AutoAllowAudit {
                        run_id: self.run_id.as_str(),
                        task_id: Some(self.task_id.as_str()),
                        dispatch_id: Some(self.dispatch_id.as_str()),
                        schedule_id: None,
                        session_id: session.id().as_str(),
                        tool,
                        action_key: &pending.action_key,
                        category: pending.category,
                        action_summary: &judge_action.summary,
                        details: &pending.details,
                    };
                    if crate::company_policy::audit_company_auto_allow(
                        state, &base, autonomy, &verdict,
                    )
                    .await
                    {
                        state.log.log(
                            "company_worker_auto_approved",
                            json!({
                                "run_id": self.run_id.as_str(),
                                "task_id": self.task_id.as_str(),
                                "dispatch_id": self.dispatch_id.as_str(),
                                "autonomy": crate::company_policy::autonomy_label(autonomy),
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
                scope = ApprovalScope::HumanOnly(note);
            }
        }
        match ensure_approval(
            state,
            session,
            &self.run_id,
            &self.task_id,
            &self.dispatch_id,
            Some(self.workspace_id.clone()),
            action,
            &ask.effective_decision,
            &pending,
            &scope,
            &root,
            args,
            tool,
            now,
        )
        .await
        {
            Ok(()) => BackgroundVerdict::NeedsApproval(pending),
            Err(error) => {
                state.log.log(
                    "orch_worker_policy_denied",
                    json!({
                        "dispatch_id": self.dispatch_id.as_str(),
                        "reason": error.message,
                    }),
                );
                BackgroundVerdict::Deny(format!(
                    "Không tạo được yêu cầu phê duyệt: {}",
                    error.message
                ))
            }
        }
    }
}

fn resolved_cwd(session: &Session, args: &Value) -> Option<String> {
    args["cwd"]
        .as_str()
        .filter(|path| !path.is_empty() && *path != ".")
        .map(
            |path| match windagent_workspace::paths::resolve(session.workspace(), path, None) {
                Ok(resolved) => resolved.absolute.to_string_lossy().into_owned(),
                Err(windagent_workspace::paths::PathError::OutsideWorkspace { path }) => path,
                Err(_) => path.into(),
            },
        )
}

fn agent_note(args: &Value) -> Option<String> {
    ["reason", "explanation", "justification"]
        .iter()
        .find_map(|field| args[*field].as_str())
        .map(str::to_owned)
}

impl BackgroundGuard for WorkerApprovalGuard {
    fn on_decision<'a>(
        &'a self,
        session: &'a Session,
        action: &'a Action,
        decision: &'a Decision,
        args: &'a Value,
        tool: &'a str,
    ) -> BoxFuture<'a, BackgroundVerdict> {
        Box::pin(async move {
            if let Decision::Deny { reason } = decision {
                return BackgroundVerdict::Deny(reason.clone());
            }
            let Some(state) = self.state.upgrade() else {
                return BackgroundVerdict::Deny("internal: runtime host đã đóng".to_string());
            };
            if let Some(autonomy) = self.company_autonomy {
                return self
                    .on_company_decision(&state, session, action, decision, args, tool, autonomy)
                    .await;
            }
            // PH22 company allowlists: out-of-profile MCP/ACP use becomes an
            // approval ask instead of silently running.
            let company_ask = match decision {
                Decision::Allow => match action {
                    Action::ExternalToolCall { server, tool, .. }
                        if self
                            .company_mcp_servers
                            .as_ref()
                            .is_some_and(|allowed| !allowed.contains(server)) =>
                    {
                        Some((
                            PermissionCategory::ExternalAgent,
                            "Máy chủ MCP nằm ngoài danh sách cho phép của nhân viên công ty."
                                .to_string(),
                            vec![format!("{server}/{tool}")],
                        ))
                    }
                    Action::SpawnAgent {
                        kind: AgentKind::External(name),
                        ..
                    } if self.company_acp_agents.as_ref().is_some_and(|allowed| {
                        !allowed.iter().any(|entry| {
                            entry == name
                                || entry.strip_prefix("acp:").is_some_and(|bare| bare == name)
                        })
                    }) =>
                    {
                        Some((
                            PermissionCategory::ExternalAgent,
                            "Agent ngoài chưa được khai báo cho nhân viên công ty này.".to_string(),
                            vec![name.clone()],
                        ))
                    }
                    _ => None,
                },
                _ => None,
            };
            let effective_decision;
            let decision = if let Some((category, reason, details)) = &company_ask {
                effective_decision = Decision::Ask {
                    category: *category,
                    reason: reason.clone(),
                    details: details.clone(),
                };
                &effective_decision
            } else {
                decision
            };
            let root = CanonicalPath::new(&session.workspace().display_root().to_string_lossy());
            let root_path = Path::new(root.as_str());
            let (mut pending, mut scope) = match decision {
                Decision::Ask {
                    category,
                    reason,
                    details,
                } => {
                    let scope = approval_scope(action, decision, root_path);
                    if let ApprovalScope::HardDeny(reason) = &scope {
                        return BackgroundVerdict::Deny(reason.clone());
                    }
                    let pending =
                        pending_for_action(*category, reason, details, action, &root, args, tool);
                    (pending, scope)
                }
                Decision::Allow => {
                    let Some(rule) = auto_mode_block(action) else {
                        return BackgroundVerdict::Allow;
                    };
                    let scope =
                        ApprovalScope::HumanOnly(format!("auto mode block: {}", rule.category));
                    let pending =
                        crate::company_policy::auto_block_pending(action, rule, &root, args, tool);
                    (pending, scope)
                }
                Decision::Deny { .. } => unreachable!("handled above"),
            };
            let store = &state.work;
            let now = now_safe();
            match store.with_conn(|conn| {
                consume_allowed_orch_approval(
                    conn,
                    self.dispatch_id.as_str(),
                    &pending.action_key,
                    now,
                )
            }) {
                Ok(true) => return BackgroundVerdict::AutoAllow,
                Ok(false) => {}
                Err(error) => {
                    return BackgroundVerdict::Deny(format!(
                        "Không kiểm tra được phê duyệt đã có: {error}"
                    ));
                }
            }
            // `Coordinator` here means no sensitive category and no auto-mode
            // block was recognised in the command.
            if self.bash_grant
                && pending.category == PermissionCategory::BashJobOnly
                && scope == ApprovalScope::Coordinator
            {
                let cwd = resolved_cwd(session, args);
                let summary = describe(action, decision, args, tool, cwd.as_deref()).summary;
                if self
                    .use_bash_grant(&state, session, tool, &pending, &summary)
                    .await
                {
                    return BackgroundVerdict::AutoAllow;
                }
                scope = ApprovalScope::HumanOnly(BASH_GRANT_SCOPE.to_string());
                pending.reason = format!("{} {BASH_GRANT_NOTE}", pending.reason);
            }
            match ensure_approval(
                &state,
                session,
                &self.run_id,
                &self.task_id,
                &self.dispatch_id,
                Some(self.workspace_id.clone()),
                action,
                decision,
                &pending,
                &scope,
                &root,
                args,
                tool,
                now,
            )
            .await
            {
                Ok(()) => BackgroundVerdict::NeedsApproval(pending),
                Err(error) => {
                    state.log.log(
                        "orch_worker_policy_denied",
                        json!({
                            "dispatch_id": self.dispatch_id.as_str(),
                            "reason": error.message,
                        }),
                    );
                    BackgroundVerdict::Deny(format!(
                        "Không tạo được yêu cầu phê duyệt: {}",
                        error.message
                    ))
                }
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Approval request creation
// ---------------------------------------------------------------------------

fn truncate_chars(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    let mut out: String = value.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[allow(clippy::too_many_arguments)]
fn build_approval_mail_body(
    task_id: &OrchTaskId,
    dispatch_id: &OrchDispatchId,
    worker_label: &str,
    approval_id: &str,
    category: &str,
    action_summary: &str,
    reason: &str,
    details: &str,
    scope: &str,
    scope_reason: Option<&str>,
) -> String {
    let scope_line = match scope_reason {
        Some(reason) if scope == "human_only" => format!("scope: {scope} ({reason})"),
        _ => format!("scope: {scope}"),
    };
    let header = format!(
        "task: {task_id}\ndispatch: {dispatch_id}\nworker: {worker_label}\napproval_id: {approval_id}\n\
         category: {category}\naction: {action_summary}\nreason: {reason}\ndetails:\n"
    );
    let footer = format!(
        "\n{scope_line}\n\nThe human approval inbox received the same request. The first answer wins.\n\
         Reply with the orch_reply tool on this message, passing decision \"allow\" or \"deny\" and a\n\
         short reason in body (decision is required for approval messages):\n  \
         decision: \"allow\" | \"deny\", body: \"<reason>\"\n\
         Coordinator allow decisions run through the G7 safety judge before taking effect."
    );
    let header_chars = header.chars().count();
    let footer_chars = footer.chars().count();
    let max_details = 4000usize.saturating_sub(header_chars + footer_chars + 40);
    let details = truncate_chars(details, max_details);
    truncate_chars(&format!("{header}{details}{footer}"), 4000)
}

#[allow(clippy::too_many_arguments)]
async fn ensure_approval(
    state: &Arc<HostState>,
    session: &Session,
    run_id: &OrchRunId,
    task_id: &OrchTaskId,
    dispatch_id: &OrchDispatchId,
    workspace_id: Option<WorkspaceId>,
    action: &Action,
    decision: &Decision,
    pending: &windagent_protocol::v3::PendingApproval,
    scope: &ApprovalScope,
    root: &CanonicalPath,
    args: &Value,
    tool: &str,
    now: SafeU64,
) -> Result<(), ApprovalError> {
    let (scope_text, scope_reason) = scope_strings(scope)?;
    let cwd = resolved_cwd(session, args);
    let judge_action = describe(action, decision, args, tool, cwd.as_deref());
    let action_summary = judge_action.summary.clone();
    let judge_request_json = session
        .safety_request(judge_action, agent_note(args))
        .ok()
        .and_then(|(_, request)| serde_json::to_string(&request).ok());
    let category = category_text(pending.category);
    let reason = redact_secrets(&pending.reason).0;
    let details = pending.details.clone();
    let store = &state.work;
    let created = store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let active: Option<String> = tx
            .query_row(
                "SELECT id FROM orch_approvals WHERE kind='worker' AND dispatch_id=?1 \
                 AND action_key=?2 AND state IN ('pending', 'deciding') LIMIT 1",
                params![dispatch_id.as_str(), pending.action_key.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        if active.is_some() {
            return Ok(None);
        }
        let dispatch = fetch_orch_dispatch(&tx, dispatch_id)?
            .ok_or_else(|| StoreError::Io(std::io::Error::other("dispatch not found")))?;
        let worker_label = format!(
            "{} ({})",
            dispatch.worker.agent,
            bare(&dispatch.worker.isolation)
        );
        let approval_id = new_orch_approval_id();
        let body = build_approval_mail_body(
            task_id,
            dispatch_id,
            &worker_label,
            &approval_id,
            &category,
            &action_summary,
            &reason,
            &details,
            scope_text,
            scope_reason.as_deref(),
        );
        let draft = SendMessage {
            run_id: run_id.clone(),
            from: "system".to_string(),
            sender_dispatch_id: Some(dispatch_id.clone()),
            to: run_mailbox(run_id),
            kind: OrchMessageKind::Approval,
            subject: format!(
                "approval needed: {category} — {}",
                truncate_chars(&action_summary, 80)
            ),
            body,
            thread_id: None,
        };
        let mail = send_message_tx(&tx, &draft, &SendOptions::default(), now)
            .map_err(mailbox_store_err)?;
        let row = OrchApprovalRow {
            id: approval_id,
            kind: APPROVAL_KIND_WORKER.to_string(),
            run_id: run_id.as_str().to_string(),
            task_id: Some(task_id.as_str().to_string()),
            dispatch_id: Some(dispatch_id.as_str().to_string()),
            session_id: Some(session.id().as_str().to_string()),
            workspace_id: workspace_id.map(|id| id.as_str().to_string()),
            message_id: Some(mail.id.as_str().to_string()),
            schedule_id: None,
            action_key: pending.action_key.clone(),
            tool: tool.to_string(),
            category,
            reason,
            details,
            action_summary,
            scope: scope_text.to_string(),
            scope_reason,
            judge_request_json,
            state: "pending".to_string(),
            decide_token: None,
            decided_by: None,
            decision_reason: None,
            judge_json: None,
            created_ms: now,
            decided_ms: None,
            consumed_ms: None,
            review_of: None,
            requested_by: None,
        };
        insert_orch_approval_row(&tx, &row)?;
        tx.commit()?;
        Ok(Some(mail))
    })?;
    if let Some(mail) = created {
        state.log.log(
            "orch_approval_requested",
            json!({
                "dispatch_id": dispatch_id.as_str(),
                "action_key": pending.action_key,
                "category": pending.category,
            }),
        );
        state.orchestration_wake.notify_message(&mail);
        emit_approvals_changed(state).await;
        flush_orch_updates(state).await;
    }
    let _ = root;
    Ok(())
}

// ---------------------------------------------------------------------------
// Resolution (claim -> audit -> finalize -> wake)
// ---------------------------------------------------------------------------

pub(crate) enum ApprovalOutcome {
    Allow {
        reason: String,
        judge: Option<SafetyVerdict>,
    },
    Deny {
        reason: String,
        judge: Option<SafetyVerdict>,
    },
}

impl ApprovalOutcome {
    fn decision(&self) -> &'static str {
        match self {
            Self::Allow { .. } => "allow",
            Self::Deny { .. } => "deny",
        }
    }

    fn reason(&self) -> &str {
        match self {
            Self::Allow { reason, .. } | Self::Deny { reason, .. } => reason,
        }
    }

    fn judge(&self) -> Option<&SafetyVerdict> {
        match self {
            Self::Allow { judge, .. } | Self::Deny { judge, .. } => judge.as_ref(),
        }
    }
}

/// Receipt context for a receipted answer (`orch_reply` / `orch/message.reply`).
pub(crate) struct ReplyContext {
    pub(crate) method: &'static str,
    pub(crate) request_id: String,
    pub(crate) run_id: OrchRunId,
    pub(crate) payload_hash: String,
}

fn build_answer_body(
    row: &OrchApprovalRow,
    outcome: &ApprovalOutcome,
    answer_from: &str,
) -> String {
    match outcome {
        ApprovalOutcome::Allow { reason, judge } => {
            let mut body = format!(
                "Approval granted ({}): {}.\nApproved by {answer_from}.",
                row.category, row.action_summary
            );
            if let Some(verdict) = judge {
                body.push_str(&format!(
                    "\nG7 safety judge: allow ({}, {}).",
                    verdict.model, verdict.category
                ));
            }
            if !reason.trim().is_empty() {
                body.push_str(&format!("\nReason: {}", reason.trim()));
            }
            if row.scope_reason.as_deref() == Some(BASH_GRANT_SCOPE) && answer_from == "human" {
                body.push_str(
                    "\nThis covers the other plain Git Bash commands of this dispatch too.",
                );
                body.push_str("\nRetry the action now.");
            } else {
                body.push_str(
                    "\nRetry the action now. Use exactly the same call and arguments; \
                     a reworded command needs a new approval.",
                );
            }
            body
        }
        ApprovalOutcome::Deny { reason, .. } => {
            let reason = reason.trim();
            let reason = if reason.is_empty() { "denied" } else { reason };
            format!(
                "Approval denied ({}): {}. Reason: {reason}.",
                row.category, row.action_summary
            )
        }
    }
}

async fn append_audit(
    state: &Base,
    row: &OrchApprovalRow,
    outcome: &ApprovalOutcome,
    approver: &str,
) -> bool {
    let mut data = json!({
        "approval_id": row.id,
        "run_id": row.run_id,
        "task_id": row.task_id,
        "dispatch_id": row.dispatch_id,
        "session_id": row.session_id,
        "message_id": row.message_id,
        "action_key": row.action_key,
        "category": row.category,
        "action": row.action_summary,
        "details": row.details,
        "scope": row.scope,
        "approver": approver,
        "decision": outcome.decision(),
        "reason": outcome.reason(),
    });
    if let Some(verdict) = outcome.judge() {
        data["judge"] = crate::company_policy::judge_audit_value(verdict);
    }
    state
        .audit
        .append(AuditRecord::new(AuditKind::Permission, data))
        .is_ok()
        && state.audit.flush().await.is_ok()
}

enum ClaimOutcome {
    Claimed(String),
    Replayed(Box<OrchMessage>),
}

/// Resolves one approval: atomic claim (`pending -> deciding`), single audit
/// record (flushed before the decision takes effect), finalize (`answer` mail
/// to the worker + optional receipt), wake + inbox change. The first answerer
/// wins; later answers get `answer_conflict` without any audit.
pub(crate) async fn resolve_approval(
    state: &Arc<HostState>,
    approval_id: &str,
    outcome: ApprovalOutcome,
    approver: &'static str,
    reply: Option<ReplyContext>,
    answer_from: &'static str,
    now: SafeU64,
) -> Result<OrchMessage, ApprovalError> {
    let store = &state.work;
    let row = store
        .with_conn(|conn| fetch_orch_approval(conn, approval_id))?
        .ok_or_else(|| ApprovalError::not_found(format!("approval {approval_id} not found")))?;
    let claim = store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        if let Some(context) = &reply
            && let Some(existing) =
                fetch_orch_receipt(&tx, &context.run_id, context.method, &context.request_id)?
        {
            if existing.payload_hash != context.payload_hash {
                return Ok(Err(ApprovalError::request_conflict(format!(
                    "request_id {} for {} was already used with a different payload",
                    context.request_id, context.method
                ))));
            }
            let answer: OrchMessage = serde_json::from_str(&existing.result_json)?;
            return Ok(Ok(ClaimOutcome::Replayed(Box::new(answer))));
        }
        let token = format!("dec_{}", uuid::Uuid::new_v4());
        if claim_orch_approval(&tx, approval_id, &token, approver, now)? {
            tx.commit()?;
            return Ok(Ok(ClaimOutcome::Claimed(token)));
        }
        let current = fetch_orch_approval(&tx, approval_id)?;
        let state_text = current
            .map(|item| item.state)
            .unwrap_or_else(|| "missing".to_string());
        Ok(Err(ApprovalError::answer_conflict(format!(
            "approval already {state_text}"
        ))))
    })?;
    let token = match claim? {
        ClaimOutcome::Replayed(answer) => {
            state.log.log(
                "orch_approval_replayed",
                json!({
                    "approval_id": approval_id,
                    "approver": approver,
                }),
            );
            return Ok(*answer);
        }
        ClaimOutcome::Claimed(token) => token,
    };
    if !append_audit(state, &row, &outcome, approver).await {
        state.log.log(
            "orch_approval_audit_failed",
            json!({
                "approval_id": approval_id,
                "dispatch_id": row.dispatch_id,
                "approver": approver,
            }),
        );
        let _ = store.with_conn(|conn| release_orch_approval_claim(conn, approval_id, &token));
        return Err(ApprovalError::internal(
            "Không ghi được kiểm toán; quyết định chưa có hiệu lực",
        ));
    }
    let decision_state = match outcome {
        ApprovalOutcome::Allow { .. } => "allowed",
        ApprovalOutcome::Deny { .. } => "denied",
    };
    let reason = outcome.reason().to_string();
    let judge_json = outcome.judge().and_then(|verdict| {
        serde_json::to_string(&crate::company_policy::judge_audit_value(verdict)).ok()
    });
    let answer = store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        if !finalize_orch_approval(
            &tx,
            approval_id,
            &token,
            decision_state,
            Some(&reason),
            judge_json.as_deref(),
        )? {
            return Ok(Err(ApprovalError::internal(
                "approval claim was lost before finalize",
            )));
        }
        let original_message_id = row.message_id.clone().unwrap_or_default();
        let original_subject =
            fetch_orch_message(&tx, &OrchMessageId::from(original_message_id.clone()))?
                .map(|message| message.subject)
                .unwrap_or_else(|| format!("approval needed: {}", row.category));
        let dispatch_id = row.dispatch_id.clone().unwrap_or_default();
        let draft = SendMessage {
            run_id: OrchRunId::from(row.run_id.clone()),
            from: answer_from.to_string(),
            sender_dispatch_id: None,
            to: dispatch_mailbox(&OrchDispatchId::from(dispatch_id)),
            kind: OrchMessageKind::Answer,
            subject: format!("Re: {original_subject}"),
            body: build_answer_body(&row, &outcome, answer_from),
            thread_id: Some(original_message_id),
        };
        let answer = send_message_tx(&tx, &draft, &SendOptions::default(), now)
            .map_err(mailbox_store_err)?;
        if let Some(context) = &reply {
            let result_json = serde_json::to_string(&answer)?;
            insert_orch_receipt_row(
                &tx,
                &OrchReceipt {
                    method: context.method.to_string(),
                    request_id: context.request_id.clone(),
                    run_id: context.run_id.clone(),
                    payload_hash: context.payload_hash.clone(),
                    result_json,
                    created_ms: now,
                },
            )?;
        }
        tx.commit()?;
        Ok(Ok(answer))
    })??;
    state.orchestration_wake.notify_message(&answer);
    emit_approvals_changed(state).await;
    state.log.log(
        "orch_approval_decided",
        json!({
            "approval_id": approval_id,
            "dispatch_id": row.dispatch_id,
            "approver": approver,
            "decision": decision_state,
            "reason": outcome.reason(),
        }),
    );
    flush_orch_updates(state).await;
    Ok(answer)
}

// ---------------------------------------------------------------------------
// Coordinator path (orch_reply tool only)
// ---------------------------------------------------------------------------

fn receipt_replay(
    store: &WorkStore,
    run_id: &OrchRunId,
    method: &str,
    request_id: &str,
    payload_hash: &str,
) -> Result<Option<OrchMessage>, ApprovalError> {
    let existing = store.with_conn(|conn| fetch_orch_receipt(conn, run_id, method, request_id))?;
    let Some(existing) = existing else {
        return Ok(None);
    };
    if existing.payload_hash != payload_hash {
        return Err(ApprovalError::request_conflict(format!(
            "request_id {request_id} for {method} was already used with a different payload"
        )));
    }
    let answer: OrchMessage = serde_json::from_str(&existing.result_json)?;
    Ok(Some(answer))
}

/// Coordinator answer to an `approval` mail (`orch_reply`). Allow passes the
/// `coordinator_can_approve` toggle and the approval scope, then the G7 judge
/// fail-closed (a blocked/errored judge becomes a deny). Deny is always
/// allowed. The answer is receipted on `(run_id, "orch_reply", request_id)`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn coordinator_reply(
    state: &Arc<HostState>,
    original: &OrchMessage,
    decision: OrchApprovalDecision,
    body: &str,
    request_id: &str,
    payload_hash: &str,
    now: SafeU64,
) -> Result<OrchMessage, ApprovalError> {
    if body.trim().is_empty() {
        return Err(ApprovalError::invalid_params("body must not be empty"));
    }
    if original.kind != OrchMessageKind::Approval || original.r#from != "system" {
        return Err(ApprovalError::invalid_params(
            "chỉ trả lời quyết định cho thư approval của host",
        ));
    }
    let Some(dispatch_id) = original.dispatch_id.clone() else {
        return Err(ApprovalError::invalid_params(
            "thư approval của host thiếu dispatch_id",
        ));
    };
    let store = &state.work;
    let row = store
        .with_conn(|conn| fetch_orch_approval_by_message(conn, original.id.as_str()))?
        .ok_or_else(|| {
            ApprovalError::not_found(format!("approval for message {} not found", original.id))
        })?;
    let reply = ReplyContext {
        method: "orch_reply",
        request_id: request_id.to_string(),
        run_id: original.run_id.clone(),
        payload_hash: payload_hash.to_string(),
    };
    match decision {
        OrchApprovalDecision::Deny => {
            let outcome = ApprovalOutcome::Deny {
                reason: body.to_string(),
                judge: None,
            };
            resolve_approval(
                state,
                &row.id,
                outcome,
                "coordinator",
                Some(reply),
                "coordinator",
                now,
            )
            .await
        }
        OrchApprovalDecision::Allow => {
            if let Some(answer) = receipt_replay(
                store,
                &original.run_id,
                "orch_reply",
                request_id,
                payload_hash,
            )? {
                return Ok(answer);
            }
            if row.dispatch_id.as_deref() != Some(dispatch_id.as_str()) {
                return Err(ApprovalError::invalid_params(
                    "approval does not belong to this dispatch",
                ));
            }
            if row.state != "pending" {
                return Err(ApprovalError::answer_conflict(format!(
                    "approval already {}",
                    row.state
                )));
            }
            if !state
                .settings_snapshot()
                .effective_coordinator_can_approve()
            {
                state.log.log(
                    "orch_coordinator_approve_denied",
                    json!({
                        "approval_id": row.id,
                        "dispatch_id": row.dispatch_id,
                        "reason": "coordinator_can_approve=false",
                    }),
                );
                return Err(ApprovalError::policy_denied(
                    "coordinator approval is disabled (orchestration.coordinator_can_approve=false)",
                ));
            }
            if row.scope != "coordinator" {
                let reason = row
                    .scope_reason
                    .clone()
                    .unwrap_or_else(|| "human_only".to_string());
                state.log.log(
                    "orch_coordinator_approve_denied",
                    json!({
                        "approval_id": row.id,
                        "dispatch_id": row.dispatch_id,
                        "reason": reason,
                    }),
                );
                return Err(ApprovalError::policy_denied(format!(
                    "approval requires a human decision ({reason})"
                )));
            }
            let judge_request = row
                .judge_request_json
                .as_deref()
                .and_then(|raw| serde_json::from_str::<JudgeRequest>(raw).ok());
            let verdict = judge_worker_approval(state, judge_request.as_ref()).await;
            let allowed = verdict.kind == VerdictKind::Allow && !verdict.fail_closed;
            let outcome = if allowed {
                ApprovalOutcome::Allow {
                    reason: body.to_string(),
                    judge: Some(verdict),
                }
            } else {
                ApprovalOutcome::Deny {
                    reason: format!("G7 safety judge blocked: {}", verdict.reason),
                    judge: Some(verdict),
                }
            };
            resolve_approval(
                state,
                &row.id,
                outcome,
                "coordinator",
                Some(reply),
                "coordinator",
                now,
            )
            .await
        }
    }
}

// ---------------------------------------------------------------------------
// Human paths (approvals/decide and orch/message.reply RPC)
// ---------------------------------------------------------------------------

/// Resolves an orchestration approval through the human inbox
/// (`approvals/decide`): no toggle, no scope, no judge. Returns `Ok(None)`
/// when no orchestration approval matches, so the caller can fall through to
/// the background-run/company path.
pub(crate) async fn human_decide(
    state: &Arc<HostState>,
    params: &ApprovalsDecideParams,
    now: SafeU64,
) -> Result<Option<ApprovalsDecideResult>, ApprovalError> {
    let store = &state.work;
    let rows = store.with_conn(|conn| {
        find_orch_approvals(
            conn,
            params.run_id.as_str(),
            &params.action_key,
            params.dispatch_id.as_ref().map(OrchDispatchId::as_str),
        )
    })?;
    if rows.is_empty() {
        return Ok(None);
    }
    if params.dispatch_id.is_none() && rows.len() > 1 {
        return Err(ApprovalError::invalid_params(
            "multiple orchestration approvals share action_key; pass dispatch_id",
        ));
    }
    let row = rows
        .iter()
        .find(|row| row.state == "pending" || row.state == "deciding")
        .or_else(|| rows.last())
        .cloned()
        .expect("rows is not empty");
    if row.state != "pending" {
        return Err(ApprovalError::answer_conflict(format!(
            "approval already {}",
            row.state
        )));
    }
    let comment = params
        .comment
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let outcome = match params.decision {
        RunApprovalDecision::Allow => ApprovalOutcome::Allow {
            reason: comment.unwrap_or_default().to_string(),
            judge: None,
        },
        RunApprovalDecision::Deny => ApprovalOutcome::Deny {
            reason: comment.unwrap_or("denied by human").to_string(),
            judge: None,
        },
    };
    resolve_approval(state, &row.id, outcome, "human", None, "human", now).await?;
    Ok(Some(ApprovalsDecideResult {
        run_id: params.run_id.clone(),
        state: RunState::Running,
    }))
}

/// `orch/message.reply` RPC (desktop client): the caller is the human. On an
/// `approval` mail it resolves as `approver = human`, `from = "human"`, with
/// no toggle/scope/judge, receipted on `(run_id, "orch/message.reply",
/// request_id)`. On `question` / worker-sent approval mail it behaves like the
/// old free-text reply with `from = "human"` and no session ownership check.
pub(crate) async fn human_reply_rpc(
    state: &Arc<HostState>,
    request_id: &str,
    params: OrchMessageReplyParams,
    now: SafeU64,
) -> Result<OrchMessage, ApprovalError> {
    if request_id.trim().is_empty() {
        return Err(ApprovalError::invalid_params(
            "request_id must not be empty",
        ));
    }
    if params.body.trim().is_empty() {
        return Err(ApprovalError::invalid_params("body must not be empty"));
    }
    let store = &state.work;
    let original = store.get_orch_message(&params.message_id)?.ok_or_else(|| {
        ApprovalError::not_found(format!("message {} not found", params.message_id))
    })?;
    if original.kind == OrchMessageKind::Approval && original.r#from == "system" {
        let decision = params.decision.ok_or_else(|| {
            ApprovalError::invalid_params("approval replies require decision \"allow\" or \"deny\"")
        })?;
        let row = store
            .with_conn(|conn| fetch_orch_approval_by_message(conn, original.id.as_str()))?
            .ok_or_else(|| {
                ApprovalError::not_found(format!("approval for message {} not found", original.id))
            })?;
        let payload = serde_json::to_value(&params)?;
        let payload_hash = receipt_payload_hash(&payload);
        let outcome = match decision {
            OrchApprovalDecision::Allow => ApprovalOutcome::Allow {
                reason: params.body.clone(),
                judge: None,
            },
            OrchApprovalDecision::Deny => ApprovalOutcome::Deny {
                reason: params.body.clone(),
                judge: None,
            },
        };
        let reply = ReplyContext {
            method: "orch/message.reply",
            request_id: request_id.to_string(),
            run_id: original.run_id.clone(),
            payload_hash,
        };
        return resolve_approval(state, &row.id, outcome, "human", Some(reply), "human", now).await;
    }
    if matches!(
        original.kind,
        OrchMessageKind::Question | OrchMessageKind::Approval
    ) {
        if params.decision.is_some() {
            return Err(ApprovalError::invalid_params(
                "decision is only valid for approval messages",
            ));
        }
        let payload = serde_json::to_value(&params)?;
        let answer = super::service::reply_with_from(
            store,
            &original,
            request_id,
            &params.body,
            "human",
            "orch/message.reply",
            &payload,
            now,
        )
        .map_err(ApprovalError::from_wire)?;
        state.orchestration_wake.notify_message(&answer);
        return Ok(answer);
    }
    Err(ApprovalError::invalid_params(
        "chỉ trả lời được thư question hoặc approval",
    ))
}

// ---------------------------------------------------------------------------
// Human inbox listing and cancellation
// ---------------------------------------------------------------------------

/// Projects one unified approval row to the protocol `ApprovalEntry` shape
/// (unchanged for both worker and company-review rows).
#[must_use]
pub(crate) fn approval_entry_from_row(row: &OrchApprovalRow) -> ApprovalEntry {
    let category = serde_json::from_value(Value::String(row.category.clone()))
        .unwrap_or(PermissionCategory::OutsideWorkspace);
    if row.kind == APPROVAL_KIND_COMPANY_REVIEW {
        ApprovalEntry {
            run_id: RunId::new(row.run_id.clone()),
            session_id: row.session_id.clone().map(SessionId::new),
            schedule_id: row.schedule_id.clone().map(ScheduleId::new),
            category,
            reason: row.reason.clone(),
            details: row.details.clone(),
            action_key: row.action_key.clone(),
            since_at_ms: row.created_ms,
            dispatch_id: None,
            task_id: row.task_id.clone().map(CompanyTaskId::new),
            review_of: row.review_of.clone().map(CompanyTaskId::new),
            requested_by: row.requested_by.clone().map(EmployeeId::new),
        }
    } else {
        ApprovalEntry {
            run_id: RunId::new(row.run_id.clone()),
            session_id: row.session_id.clone().map(SessionId::new),
            schedule_id: None,
            category,
            reason: row.reason.clone(),
            details: row.details.clone(),
            action_key: row.action_key.clone(),
            since_at_ms: row.created_ms,
            dispatch_id: row.dispatch_id.clone().map(OrchDispatchId::new),
            task_id: None,
            review_of: None,
            requested_by: None,
        }
    }
}

/// Pending orchestration approvals as `ApprovalEntry` items for
/// `approvals/list`, optionally filtered by workspace id.
pub(crate) fn list_pending_for_inbox(
    state: &crate::sessions::Sessions,
    workspace_id: Option<&WorkspaceId>,
) -> Result<Vec<ApprovalEntry>, ApprovalError> {
    let rows = state.work.with_conn(|conn| {
        list_pending_orch_approvals(conn, workspace_id.map(WorkspaceId::as_str))
    })?;
    Ok(rows.iter().map(approval_entry_from_row).collect())
}

/// Cancels every `pending|deciding` approval of a dispatch (stop, abandon,
/// timeout, restart) and emits `approvals/changed` when something changed.
/// Used by the worker runner and by PH10's wall-clock timeout.
pub(crate) async fn cancel_pending_for_dispatch(
    state: &Arc<HostState>,
    dispatch_id: &OrchDispatchId,
    reason: &str,
    now: SafeU64,
) -> usize {
    let count = state
        .work
        .with_conn(|conn| cancel_orch_approvals_tx(conn, dispatch_id.as_str(), reason, now))
        .unwrap_or(0);
    if count > 0 {
        state.log.log(
            "orch_approval_cancelled",
            json!({
                "dispatch_id": dispatch_id.as_str(),
                "reason": reason,
                "count": count,
            }),
        );
        emit_approvals_changed(state).await;
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_policy::BrowserTargetFacts;
    use windagent_policy::PathFacts;

    fn delete_action(path: &str, inside: bool, secret: bool) -> Action {
        Action::DeleteFile {
            path: CanonicalPath::new(path),
            facts: PathFacts {
                inside_workspace: inside,
                is_secret: secret,
                is_protected: false,
            },
        }
    }

    fn run_action(command: &str, inside: bool) -> Action {
        Action::RunCommand {
            command_line: command.to_string(),
            shell: windagent_policy::Shell::Bash,
            cwd: PathFacts {
                inside_workspace: inside,
                is_secret: false,
                is_protected: false,
            },
            workspace_root: CanonicalPath::new("/ws"),
            secret_dirs: Vec::new(),
            network: false,
            checked_read: false,
        }
    }

    fn ask(category: PermissionCategory) -> Decision {
        Decision::Ask {
            category,
            reason: "reason".to_string(),
            details: vec!["x".to_string()],
        }
    }

    #[test]
    fn coordinator_scope_covers_only_the_allow_list() {
        let root = Path::new("/ws");
        assert_eq!(
            approval_scope(
                &delete_action("a.txt", true, false),
                &ask(PermissionCategory::Delete),
                root
            ),
            ApprovalScope::Coordinator
        );
        assert_eq!(
            approval_scope(
                &run_action("bash x.sh", true),
                &ask(PermissionCategory::BashJobOnly),
                root
            ),
            ApprovalScope::Coordinator
        );
        for category in [
            PermissionCategory::BashJobOnly,
            PermissionCategory::InstallOrDownload,
            PermissionCategory::BrowserDownload,
        ] {
            assert_eq!(
                approval_scope(&run_action("echo hi", true), &ask(category), root),
                ApprovalScope::Coordinator,
                "{category:?}"
            );
        }
        assert_eq!(
            approval_scope(
                &Action::Other,
                &ask(PermissionCategory::ExternalAgent),
                root
            ),
            ApprovalScope::HumanOnly("external agent".to_string())
        );
        assert_eq!(
            approval_scope(
                &delete_action("outside.txt", false, false),
                &ask(PermissionCategory::Delete),
                root
            ),
            ApprovalScope::HumanOnly("outside workspace".to_string())
        );
        assert_eq!(
            approval_scope(
                &delete_action(".env", true, true),
                &ask(PermissionCategory::SecretFile),
                root
            ),
            ApprovalScope::HumanOnly("secret file".to_string())
        );
        assert_eq!(
            approval_scope(
                &delete_action(".env", true, true),
                &ask(PermissionCategory::Delete),
                root
            ),
            ApprovalScope::HumanOnly("secret file".to_string())
        );
        assert_eq!(
            approval_scope(
                &run_action("git push", true),
                &ask(PermissionCategory::GitRemoteOrReset),
                root
            ),
            ApprovalScope::HumanOnly("git remote or reset".to_string())
        );
        let mcp = Action::ExternalToolCall {
            server: "s".into(),
            tool: "t".into(),
            schema_hash: "h".into(),
            read_only_hint: false,
        };
        assert_eq!(
            approval_scope(&mcp, &ask(PermissionCategory::ExternalAgent), root),
            ApprovalScope::HumanOnly("external tool call".to_string())
        );
        let browser = Action::BrowserAction {
            kind: windagent_policy::BrowserActionKind::Type { submit: false },
            target: BrowserTargetFacts {
                origin: "https://example.com".into(),
                is_password_or_otp: false,
                ..BrowserTargetFacts::default()
            },
        };
        assert_eq!(
            approval_scope(&browser, &ask(PermissionCategory::BrowserCredential), root),
            ApprovalScope::HumanOnly("browser credential".to_string())
        );
        let spawn = Action::SpawnAgent {
            kind: AgentKind::External("codex".into()),
            first_use_in_session: false,
        };
        assert_eq!(
            approval_scope(&spawn, &ask(PermissionCategory::ExternalAgent), root),
            ApprovalScope::HumanOnly("external agent".to_string())
        );
        // Credential read auto-mode block wins even on Decision::Allow.
        let credential_read = Action::ReadFile {
            path: CanonicalPath::new("/home/u/.ssh/id_rsa"),
            facts: PathFacts {
                inside_workspace: false,
                is_secret: false,
                is_protected: false,
            },
        };
        assert!(matches!(
            approval_scope(&credential_read, &Decision::Allow, root),
            ApprovalScope::HumanOnly(reason) if reason.starts_with("auto mode block:")
        ));
        assert!(matches!(
            approval_scope(
                &delete_action("a.txt", true, false),
                &Decision::Deny {
                    reason: "hard".into()
                },
                root
            ),
            ApprovalScope::HardDeny(_)
        ));
        // Auto-mode blocked write to startup even with Allow.
        let startup = Action::WriteFile {
            path: CanonicalPath::new("/ws/startup/run.ps1"),
            facts: PathFacts {
                inside_workspace: true,
                is_secret: false,
                is_protected: false,
            },
        };
        assert!(matches!(
            approval_scope(&startup, &Decision::Allow, root),
            ApprovalScope::HumanOnly(reason) if reason.contains("system_config")
        ));
    }

    #[test]
    fn approval_mail_body_is_bounded_and_contains_decision_contract() {
        let body = build_approval_mail_body(
            &OrchTaskId::from("task_1"),
            &OrchDispatchId::from("disp_1"),
            "internal (shared)",
            "appr_1",
            "delete",
            "rm old.txt",
            "Thao tác xoá cần bạn xác nhận.",
            &"x".repeat(10_000),
            "human_only",
            Some("outside workspace"),
        );
        assert!(body.chars().count() <= 4000);
        assert!(body.contains("decision: \"allow\" | \"deny\""));
        assert!(body.contains("scope: human_only (outside workspace)"));
        assert!(body.contains("approval_id: appr_1"));
    }
}
