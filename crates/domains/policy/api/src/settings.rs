use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::{ModelRef, SafeU64, optional};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SandboxMode {
    Restricted,
    JobOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SandboxSettings {
    pub mode: SandboxMode,
}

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
