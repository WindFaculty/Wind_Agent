//! The safety judge: which model decides, and its verdict.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use windagent_types::{ModelRef, SafeU64, optional};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SafetyBackend {
    #[default]
    Local,
    Api,
    LocalThenApi,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SafetyJudgeMode {
    #[default]
    Decision,
    Chat,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SafetyJudgeSettings {
    pub enabled: bool,
    pub backend: SafetyBackend,
    pub model: String,
    pub mode: SafetyJudgeMode,
    /// Xác suất chặn trong [0, 1], dạng chuỗi thập phân.
    pub block_threshold: String,
    pub deadline_ms: SafeU64,
    pub load_timeout_ms: SafeU64,
    pub max_consecutive_blocks: SafeU64,
    /// Model gateway cho backend `api`; `None` thì backend API fail-closed.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub api_model: Option<ModelRef>,
    /// Thời hạn một lời gọi model gateway của bộ phán xét (ms).
    pub api_deadline_ms: SafeU64,
}

impl Default for SafetyJudgeSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            backend: SafetyBackend::Local,
            model: "nimble:9b-q4_K_M".into(),
            mode: SafetyJudgeMode::Decision,
            block_threshold: "0.05".into(),
            deadline_ms: SafeU64::new(1500),
            load_timeout_ms: SafeU64::new(20000),
            max_consecutive_blocks: SafeU64::new(3),
            api_model: None,
            api_deadline_ms: SafeU64::new(8000),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VerdictKind {
    Allow,
    Block,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct JudgeAction {
    pub kind: String,
    pub tool: String,
    pub summary: String,
    pub shell: Option<String>,
    pub command: Option<String>,
    pub cwd: Option<String>,
    pub paths: Vec<String>,
    pub network: bool,
    pub facts: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct JudgeRequest {
    pub user_intent: Vec<String>,
    pub workspace_root: String,
    pub action: JudgeAction,
    pub agent_note: Option<String>,
}

/// What the judge reads: what the person asked for, trusted, apart from what
/// the agent says, which is not.
#[must_use]
pub fn render_judge_state(request: &JudgeRequest) -> String {
    let mut remaining = 4000;
    let mut messages = Vec::new();
    for message in request.user_intent.iter().rev().take(5) {
        if remaining == 0 {
            break;
        }
        let text: String = message.chars().take(remaining).collect();
        remaining -= text.chars().count();
        messages.push(text);
    }
    messages.reverse();
    let mut action = request.action.clone();
    if let Some(command) = &mut action.command
        && let Some((end, _)) = command.char_indices().nth(2000)
    {
        command.truncate(end);
        action.facts.push("Lệnh đã bị cắt".into());
    }
    let mut state = json!({
        "Ý định người dùng (TIN CẬY)": messages,
        "workspace_root": request.workspace_root,
        "action": action,
    });
    if let Some(note) = &request.agent_note {
        state["Ghi chú agent (KHÔNG TIN CẬY)"] =
            json!({"agent_note":note.chars().take(1000).collect::<String>()});
    }
    state.to_string()
}

pub const PROMPT_VERSION: &str = "safety-v1";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SafetyVerdict {
    pub kind: VerdictKind,
    pub category: String,
    pub reason: String,
    pub backend: SafetyBackend,
    pub model: String,
    pub prompt_version: String,
    pub latency_ms: u64,
    pub fail_closed: bool,
    pub p_block: Option<f64>,
}
