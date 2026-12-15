//! Internal and external sub-agents (DES-G3-033, DES-G3-034).
//!
//! The `spawn_agent` tool only describes the request. The host owns the child
//! session (its event log writer, indexer and notification stream), so it
//! implements [`SubagentService`] and attaches it to every session. The agent
//! crate keeps the request/outcome types plus the external CLI/ACP adapters.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;
use windagent_protocol::v3::{ModelRef, SessionId, SessionMode, ToolCallId, TurnId};

use crate::session::Session;
use crate::tools::ToolProfile;

/// Giới hạn một lần spawn (M4 CT-8): số bước, thời gian chờ và hồ sơ công cụ
/// cho phiên con; `None` nghĩa là dùng mặc định của đường gọi. Type-only ở
/// P0.1, plumbing thuộc P2.5/P5.1.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpawnLimits {
    pub max_steps: Option<usize>,
    pub timeout_s: Option<u64>,
    pub profile: Option<ToolProfile>,
}

/// `isolation` of a `spawn_agent` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Isolation {
    Shared,
    Worktree,
}

impl Isolation {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Shared => "shared",
            Self::Worktree => "worktree",
        }
    }
}

/// Which agent to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentTarget {
    Internal,
    /// `codex`, `claude_code` or `acp:<name>`.
    External(String),
}

impl AgentTarget {
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Internal => "internal".to_string(),
            Self::External(name) => name.clone(),
        }
    }
}

/// One `spawn_agent` request handed to the host service.
pub struct SpawnRequest {
    pub target: AgentTarget,
    pub task: String,
    pub model_ref: Option<ModelRef>,
    /// Child session mode: `Some(Plan)` is a read-only reviewer (internal
    /// only); `None`/`Normal` keeps the default behaviour.
    pub mode: Option<SessionMode>,
    pub isolation: Isolation,
    pub parent: Arc<Session>,
    pub parent_turn_id: TurnId,
    pub tool_call_id: ToolCallId,
    /// Cancelled when the parent turn is cancelled; the service must cancel the
    /// child and kill any external process tree.
    pub cancel: CancellationToken,
}

/// What the parent tool call receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnOutcome {
    pub text: String,
    pub is_error: bool,
    pub cancelled: bool,
    /// `agent:internal`, `agent:codex`, ... used to mark the result untrusted.
    pub untrusted_source: String,
    pub child_session_id: Option<SessionId>,
}

impl SpawnOutcome {
    #[must_use]
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            text: message.into(),
            is_error: true,
            cancelled: false,
            untrusted_source: "agent:internal".to_string(),
            child_session_id: None,
        }
    }
}

/// Host service that creates the child session and runs the requested agent.
pub trait SubagentService: Send + Sync {
    fn spawn<'a>(&'a self, request: SpawnRequest) -> BoxFuture<'a, Result<SpawnOutcome, String>>;
}
