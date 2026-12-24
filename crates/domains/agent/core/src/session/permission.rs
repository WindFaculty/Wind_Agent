//! Approval broker: tokens, pending questions and their resolution
//! (SEC-G3-003, DES-G3-004, DES-G3-035).
//!
//! A question is bound to `{session_id, turn_id, tool_call_id, action_hash}`.
//! The UI answers with `permission/respond`; the broker verifies and consumes
//! the one-time token before allowing the tool to run. Turn end or cancel
//! expires every remaining token of that turn.

use std::collections::HashMap;
use std::sync::Mutex;

use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use windagent_agent_api::wire::WireCode as _;
use windagent_gateway_api::Budget;
use windagent_policy_api::{Action, Decision, Policy};

use crate::tokens::ApprovalTokens;
use windagent_policy_api::PermissionDecision;
use windagent_run_api::PendingApproval;
use windagent_types::{ErrorCode, RequestId, SessionId, ToolCallId, TurnId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SafetyOutcome {
    Allow,
    Block(String),
}

/// Dùng cho phiên host tự động. Tắt chế độ này trả quyền về broker hoặc bảng chạy nền.
pub trait SafetyGuard: Send + Sync {
    fn enabled(&self) -> bool {
        true
    }

    /// Chỉ ghi nhận quyết định của luật, không thể thay đổi kết quả.
    #[allow(clippy::too_many_arguments)]
    fn record_block<'a>(
        &'a self,
        _session: &'a crate::session::Session,
        _action: &'a Action,
        _tool: &'a str,
        _call: &'a ToolCallId,
        _turn: &'a TurnId,
        _category: &'a str,
        _reason: &'a str,
    ) -> futures_util::future::BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn max_consecutive_blocks(&self) -> u64 {
        3
    }

    #[allow(clippy::too_many_arguments)]
    fn judge<'a>(
        &'a self,
        session: &'a crate::session::Session,
        action: &'a Action,
        decision: &'a Decision,
        args: &'a serde_json::Value,
        tool: &'a str,
        tool_call_id: &'a ToolCallId,
        turn_id: &'a TurnId,
    ) -> futures_util::future::BoxFuture<'a, SafetyOutcome>;
}

/// Thứ tự cố định dùng chung với bộ đo TC-G7-003.
#[derive(Debug, PartialEq, Eq)]
pub enum AutoRoute {
    Deny,
    Block(windagent_policy_api::AutoDeny),
    FastPath,
    Model,
}

#[must_use]
pub fn auto_route(policy: &dyn Policy, action: &Action, decision: &Decision) -> AutoRoute {
    if matches!(decision, Decision::Deny { .. }) {
        AutoRoute::Deny
    } else if let Some(rule) = policy.auto_block(action) {
        AutoRoute::Block(rule)
    } else if requires_judge(policy, action, decision) {
        AutoRoute::Model
    } else {
        AutoRoute::FastPath
    }
}

/// Chỉ bỏ qua Ask của Bash nếu lý do duy nhất là chạy job_only.
fn requires_judge(policy: &dyn Policy, action: &Action, decision: &Decision) -> bool {
    use windagent_net::{IpClass, classify_ip};
    use windagent_policy_api::CommandContext;
    use windagent_policy_api::PermissionCategory;
    match (action, decision) {
        (_, Decision::Deny { .. }) => false,
        (
            Action::RunCommand {
                command_line,
                shell,
                workspace_root,
                secret_dirs,
                ..
            },
            Decision::Allow
            | Decision::Ask {
                category: PermissionCategory::BashJobOnly,
                ..
            },
        ) => !policy.is_read_only(
            command_line,
            *shell,
            &CommandContext {
                workspace_root,
                secret_dirs,
            },
        ),
        (_, Decision::Ask { .. }) => true,
        (
            Action::ExternalToolCall {
                read_only_hint: false,
                ..
            }
            | Action::BrowserDownload { .. }
            | Action::MemoryWrite {
                scope: windagent_memory_api::MemoryScope::User,
            },
            _,
        ) => true,
        (Action::BrowserAction { kind, target }, _) => policy.submits(*kind, target),
        (Action::WriteFile { facts, .. } | Action::DeleteFile { facts, .. }, _) => {
            !facts.inside_workspace
        }
        (Action::WebFetch { resolved_addrs, .. }, _) => resolved_addrs
            .iter()
            .any(|ip| classify_ip(*ip) != IpClass::Public),
        _ => false,
    }
}

/// Verdict of the host's background permission evaluator for one action
/// (DES-G5-308). Interactive sessions never install a guard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackgroundVerdict {
    /// Proceed without a question (policy `Allow`, or an `Ask` the
    /// background table waives, e.g. a declared external-agent target).
    Allow,
    /// Proceed under the background table's two auto-allow groups (or a
    /// pre-approved `action_key`); the host already wrote its audit entry.
    AutoAllow,
    /// Preserve a hard policy denial.
    Deny(String),
    /// Stop the attempt: the loop records this pending approval and ends
    /// the turn without executing the tool.
    NeedsApproval(PendingApproval),
}

/// Host-implemented background evaluator consulted by the loop for every
/// policy decision of a background-run session. The interactive
/// [`PermissionBroker`] is untouched.
pub trait BackgroundGuard: Send + Sync {
    fn on_decision<'a>(
        &'a self,
        session: &'a crate::session::Session,
        action: &'a Action,
        decision: &'a Decision,
        args: &'a serde_json::Value,
        tool: &'a str,
    ) -> futures_util::future::BoxFuture<'a, BackgroundVerdict>;

    /// Raw stable budget identities whose action keys the owner already
    /// approved for this run (one-shot budget-park approvals). Forwarded on
    /// each model request so the gateway exempts those budgets from admission.
    fn approved_budget_identities(&self) -> Vec<String> {
        Vec::new()
    }

    /// Whether the schedule explicitly declared this external agent in
    /// `delegate_agents` (SEC-G5-105 background ACP auto-allow gate).
    fn delegate_declared(&self, _agent: &str) -> bool {
        false
    }

    /// Evaluates a gateway budget denial for a background run. The host guard
    /// returns `NeedsApproval` with a budget-category pending approval; the
    /// default leaves the ordinary `budget_exhausted` failure untouched.
    fn on_budget_exhausted<'a>(
        &'a self,
        _budget: Option<&'a Budget>,
        _reason: &'a str,
    ) -> futures_util::future::BoxFuture<'a, BackgroundVerdict> {
        Box::pin(async { BackgroundVerdict::Allow })
    }
}

/// Narrow per-session background options installed by the host session
/// factory (no RPC surface): the guard plus the per-run step/token caps the
/// loop enforces with marker messages the executor maps to stop reasons.
#[derive(Clone)]
pub struct BackgroundOptions {
    pub guard: std::sync::Arc<dyn BackgroundGuard>,
    pub step_limit: usize,
    pub token_limit: u64,
    pub usage: std::sync::Arc<BackgroundUsage>,
}

/// Model usage shared by all sessions in one background attempt.
#[derive(Default)]
pub struct BackgroundUsage {
    pub(crate) calls: std::sync::atomic::AtomicU64,
    pub(crate) tokens: std::sync::atomic::AtomicU64,
}

/// Outcome of waiting for one permission question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitOutcome {
    Allow,
    Deny,
    Cancelled,
}

#[derive(Debug, Clone)]
struct Binding {
    session_id: SessionId,
    turn_id: TurnId,
    tool_call_id: ToolCallId,
    action_hash: [u8; 32],
}

struct Pending {
    turn_id: TurnId,
    sender: oneshot::Sender<PermissionDecision>,
    receiver: Option<oneshot::Receiver<PermissionDecision>>,
}

/// One minted question returned to the agent loop.
#[derive(Debug)]
pub struct PendingPermission {
    pub request_id: RequestId,
    pub token: String,
}

/// Per-session permission broker.
#[derive(Default)]
pub struct PermissionBroker {
    tokens: ApprovalTokens,
    bindings: Mutex<HashMap<String, Binding>>,
    pending: Mutex<HashMap<String, Pending>>,
    /// Request ids answered with "remember" (SEC-G5-004), mapped to their turn
    /// so stale entries are dropped when the turn ends.
    remembered: Mutex<HashMap<String, TurnId>>,
}

impl PermissionBroker {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Mints a token and registers a question that will be answered by
    /// [`Self::respond`] and awaited with [`Self::wait`].
    pub fn request(
        &self,
        request_id: RequestId,
        session_id: &SessionId,
        turn_id: &TurnId,
        tool_call_id: &ToolCallId,
        action_hash: &[u8; 32],
    ) -> Result<PendingPermission, ErrorCode> {
        let token = self
            .tokens
            .mint(
                session_id.as_str(),
                turn_id.as_str(),
                tool_call_id.as_str(),
                action_hash,
            )
            .map_err(|error| error.error_code())?;
        let key = request_id.as_str().to_string();
        {
            let mut bindings = self.bindings.lock().map_err(|_| ErrorCode::Internal)?;
            bindings.insert(
                key.clone(),
                Binding {
                    session_id: session_id.clone(),
                    turn_id: turn_id.clone(),
                    tool_call_id: tool_call_id.clone(),
                    action_hash: *action_hash,
                },
            );
        }
        let (sender, receiver) = oneshot::channel();
        {
            let mut pending = self.pending.lock().map_err(|_| ErrorCode::Internal)?;
            pending.insert(
                key,
                Pending {
                    turn_id: turn_id.clone(),
                    sender,
                    receiver: Some(receiver),
                },
            );
        }
        Ok(PendingPermission {
            request_id,
            token: token.as_str().to_string(),
        })
    }

    /// Verifies the token bound to this question, then resolves it.
    ///
    /// A wrong, mismatched or replayed token returns `approval_invalid`; a
    /// token of a finished or cancelled turn returns `approval_expired`.
    pub fn respond(
        &self,
        request_id: &RequestId,
        decision: PermissionDecision,
        token: &str,
    ) -> Result<(), ErrorCode> {
        self.respond_with(request_id, decision, token, false)
    }

    fn binding_for(&self, request_id: &RequestId) -> Result<Binding, ErrorCode> {
        let bindings = self.bindings.lock().map_err(|_| ErrorCode::Internal)?;
        bindings
            .get(request_id.as_str())
            .cloned()
            .ok_or(ErrorCode::ApprovalInvalid)
    }

    /// Whether this session currently has a live pending question for
    /// `request_id`. Used by the RPC router to select the owning session.
    #[must_use]
    pub fn has_pending(&self, request_id: &RequestId) -> bool {
        self.pending
            .lock()
            .map(|pending| pending.contains_key(request_id.as_str()))
            .unwrap_or(false)
    }
    /// Like [`Self::respond`], also recording whether the user asked to
    /// remember an `allow_once` answer (SEC-G5-004).
    pub fn respond_with(
        &self,
        request_id: &RequestId,
        decision: PermissionDecision,
        token: &str,
        remember: bool,
    ) -> Result<(), ErrorCode> {
        let binding = self.binding_for(request_id)?;
        let mut pending = self.pending.lock().map_err(|_| ErrorCode::Internal)?;
        if !pending.contains_key(request_id.as_str()) {
            self.tokens
                .check(
                    token,
                    binding.session_id.as_str(),
                    binding.turn_id.as_str(),
                    binding.tool_call_id.as_str(),
                    &binding.action_hash,
                )
                .map_err(|error| error.error_code())?;
            return Err(ErrorCode::ApprovalInvalid);
        }
        self.tokens
            .verify_and_consume(
                token,
                binding.session_id.as_str(),
                binding.turn_id.as_str(),
                binding.tool_call_id.as_str(),
                &binding.action_hash,
            )
            .map_err(|error| error.error_code())?;
        let Some(entry) = pending.remove(request_id.as_str()) else {
            return Err(ErrorCode::ApprovalInvalid);
        };
        drop(pending);
        if remember
            && decision == PermissionDecision::AllowOnce
            && let Ok(mut remembered) = self.remembered.lock()
        {
            remembered.insert(request_id.as_str().to_string(), binding.turn_id);
        }
        let _ = entry.sender.send(decision);
        Ok(())
    }

    /// Whether the answer to `request_id` asked to remember the approval.
    /// Consumes the flag.
    pub fn take_remember(&self, request_id: &RequestId) -> bool {
        self.remembered
            .lock()
            .map(|mut remembered| remembered.remove(request_id.as_str()).is_some())
            .unwrap_or(false)
    }

    /// Waits for an answer. Cancellation resolves the question as cancelled and
    /// removes it, so a late `respond` sees the token as still valid but no
    /// pending waiter; the caller reports `approval_invalid` then.
    pub async fn wait(&self, request_id: &RequestId, cancel: &CancellationToken) -> WaitOutcome {
        let receiver = {
            let mut pending = match self.pending.lock() {
                Ok(pending) => pending,
                Err(_) => return WaitOutcome::Cancelled,
            };
            match pending.get_mut(request_id.as_str()) {
                Some(entry) => match entry.receiver.take() {
                    Some(receiver) => receiver,
                    None => return WaitOutcome::Cancelled,
                },
                None => return WaitOutcome::Cancelled,
            }
        };
        tokio::select! {
            result = receiver => match result {
                Ok(PermissionDecision::AllowOnce) => WaitOutcome::Allow,
                Ok(PermissionDecision::Deny) => WaitOutcome::Deny,
                Err(_) => WaitOutcome::Cancelled,
            },
            () = cancel.cancelled() => {
                self.remove_pending(request_id);
                WaitOutcome::Cancelled
            }
        }
    }

    /// Expires every token of a finished or cancelled turn and drops waiters.
    pub fn end_turn(&self, turn_id: &TurnId) {
        self.tokens.invalidate_turn(turn_id.as_str());
        if let Ok(mut pending) = self.pending.lock() {
            pending.retain(|_, entry| entry.turn_id != *turn_id);
        }
        if let Ok(mut remembered) = self.remembered.lock() {
            remembered.retain(|_, turn| turn != turn_id);
        }
    }

    fn remove_pending(&self, request_id: &RequestId) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(request_id.as_str());
        }
        if let Ok(mut remembered) = self.remembered.lock() {
            remembered.remove(request_id.as_str());
        }
    }
}
