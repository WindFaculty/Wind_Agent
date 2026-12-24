//! Internal and external sub-agents (DES-G3-033, DES-G3-034).
//!
//! The `spawn_agent` tool only describes the request. The host owns the child
//! session (its event log writer, indexer and notification stream), so it
//! implements [`SubagentService`] and attaches it to every session. The agent
//! crate keeps the request/outcome types plus the external CLI/ACP adapters.

use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use windagent_session_api::SessionMode;
use windagent_types::{ModelRef, SessionId, ToolCallId, TurnId};

use super::contract::ToolProfile;

/// Giới hạn một lần spawn (M4 CT-8): số bước, thời gian chờ và hồ sơ công cụ
/// cho phiên con; `None` nghĩa là dùng mặc định của đường gọi (P2.5 nối
/// plumbing; việc ép deadline theo `timeout_s` ở `run_internal` thuộc P5.1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpawnLimits {
    pub max_steps: Option<usize>,
    pub timeout_s: Option<u64>,
    pub profile: Option<ToolProfile>,
}

/// Mặc định spawn tay `mode:"plan"` (M4 CT-8/P2.5): 25 bước / 600 giây.
pub const PLAN_DEFAULT_MAX_STEPS: usize = 25;
pub const PLAN_DEFAULT_TIMEOUT_S: u64 = 600;
pub const PLAN_MIN_MAX_STEPS: usize = 1;
pub const PLAN_MAX_MAX_STEPS: usize = 50;
pub const PLAN_MIN_TIMEOUT_S: u64 = 30;
pub const PLAN_MAX_TIMEOUT_S: u64 = 1_800;

/// Mặc định `request_review` (lead amendment L3, dùng ở P5.1): 20 bước /
/// 420 giây, trần 40 bước / 900 giây.
pub const REVIEW_DEFAULT_MAX_STEPS: usize = 20;
pub const REVIEW_DEFAULT_TIMEOUT_S: u64 = 420;
pub const REVIEW_MIN_MAX_STEPS: usize = 1;
pub const REVIEW_MAX_STEPS_CEILING: usize = 40;
pub const REVIEW_MIN_TIMEOUT_S: u64 = 30;
pub const REVIEW_TIMEOUT_CEILING_S: u64 = 900;
/// Env ghi đè trần reviewer (M4 CT-8/CT-10; P5.1 đọc qua
/// [`SpawnLimits::review_from_env`]).
pub const REVIEW_MAX_STEPS_ENV: &str = "WINDAGENT_REVIEW_MAX_STEPS";
pub const REVIEW_TIMEOUT_ENV: &str = "WINDAGENT_REVIEW_TIMEOUT_SECS";

impl SpawnLimits {
    /// Spawn tay `mode:"plan"`: điền mặc định 25/600, kẹp 1-50 bước và
    /// 30-1800 giây, ép hồ sơ `Review` (con plan luôn là reviewer chỉ đọc).
    #[must_use]
    pub fn clamped_for_plan(self) -> Self {
        Self {
            max_steps: Some(
                self.max_steps
                    .unwrap_or(PLAN_DEFAULT_MAX_STEPS)
                    .clamp(PLAN_MIN_MAX_STEPS, PLAN_MAX_MAX_STEPS),
            ),
            timeout_s: Some(
                self.timeout_s
                    .unwrap_or(PLAN_DEFAULT_TIMEOUT_S)
                    .clamp(PLAN_MIN_TIMEOUT_S, PLAN_MAX_TIMEOUT_S),
            ),
            profile: Some(ToolProfile::Review),
        }
    }

    /// `request_review` (P5.1): điền mặc định L3 20/420, kẹp theo trần
    /// 40 bước / 900 giây, ép hồ sơ `Review`.
    #[must_use]
    pub fn clamped_for_review(self) -> Self {
        Self {
            max_steps: Some(
                self.max_steps
                    .unwrap_or(REVIEW_DEFAULT_MAX_STEPS)
                    .clamp(REVIEW_MIN_MAX_STEPS, REVIEW_MAX_STEPS_CEILING),
            ),
            timeout_s: Some(
                self.timeout_s
                    .unwrap_or(REVIEW_DEFAULT_TIMEOUT_S)
                    .clamp(REVIEW_MIN_TIMEOUT_S, REVIEW_TIMEOUT_CEILING_S),
            ),
            profile: Some(ToolProfile::Review),
        }
    }

    /// Giới hạn reviewer đọc từ env `WINDAGENT_REVIEW_*` rồi kẹp theo L3.
    /// Giá trị env không parse được coi như không đặt.
    #[must_use]
    pub fn review_from_env() -> Self {
        fn parse_env(name: &str) -> Option<u64> {
            std::env::var(name).ok()?.trim().parse::<u64>().ok()
        }
        Self {
            max_steps: parse_env(REVIEW_MAX_STEPS_ENV).map(|value| value as usize),
            timeout_s: parse_env(REVIEW_TIMEOUT_ENV),
            profile: Some(ToolProfile::Review),
        }
        .clamped_for_review()
    }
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

/// Ý định review của một lần spawn từ tool `request_review` (M4 P5.1): host
/// thu thập packet từ phiên cha (spec, checklist, ledger, diff) và dựng user
/// message của reviewer thay cho `task` thô; `focus`/`since` là tham số của
/// tool (focus tối đa một dòng đã lọc ở tool), cha không sửa được packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewSpawn {
    pub focus: String,
    pub since: Option<String>,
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
    /// Giới hạn con (M4 CT-8/P2.5): `max_steps` được host áp ngay khi dựng
    /// con; `timeout_s` được host kẹp theo đường gọi rồi ép thành deadline
    /// cạnh nhánh cancel trong `run_internal` (P5.1).
    pub limits: SpawnLimits,
    /// `Some` khi spawn xuất phát từ `request_review` (P5.1): con luôn là
    /// Internal/Plan/Shared, limits kẹp theo trần review L3, và host thay
    /// `task` bằng văn bản reviewer kèm packet. `None` cho mọi spawn tay.
    pub review: Option<ReviewSpawn>,
    pub parent: SessionId,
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

/// Reads the `agent` argument of a spawn.
pub fn parse_target(agent: &str) -> Result<AgentTarget, String> {
    match agent.trim() {
        "internal" => Ok(AgentTarget::Internal),
        "" => Err("Thiếu tên agent.".to_string()),
        name if name.starts_with("acp:") => {
            let name = name.trim_start_matches("acp:").trim();
            if name.is_empty() {
                Err("Thiếu tên ACP agent sau `acp:`.".to_string())
            } else {
                Ok(AgentTarget::External(format!("acp:{name}")))
            }
        }
        name @ ("codex" | "claude_code") => Ok(AgentTarget::External(name.to_string())),
        other => Err(format!(
            "Agent không hỗ trợ: {other}. Dùng internal, codex, claude_code hoặc acp:<name>."
        )),
    }
}

/// The external agent name in one tool call, used to release the first-use
/// claim when the user denies it.
#[must_use]
pub fn external_agent_name(args: &Value) -> Option<String> {
    let agent = args.get("agent")?.as_str()?;
    match parse_target(agent) {
        Ok(AgentTarget::External(name)) => Some(name),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_limits_default_to_l3_and_clamp_to_ceilings() {
        let defaults = SpawnLimits::default().clamped_for_review();
        assert_eq!(defaults.max_steps, Some(20));
        assert_eq!(defaults.timeout_s, Some(420));
        assert_eq!(defaults.profile, Some(ToolProfile::Review));

        let clamped = SpawnLimits {
            max_steps: Some(100),
            timeout_s: Some(9_999),
            profile: Some(ToolProfile::Interactive),
        }
        .clamped_for_review();
        assert_eq!(clamped.max_steps, Some(REVIEW_MAX_STEPS_CEILING));
        assert_eq!(clamped.timeout_s, Some(REVIEW_TIMEOUT_CEILING_S));
        assert_eq!(clamped.profile, Some(ToolProfile::Review));
    }
}
