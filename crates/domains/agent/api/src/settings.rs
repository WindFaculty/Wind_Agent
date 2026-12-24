use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_session_api::{SearchBackend, SessionMode};
use windagent_types::{SafeU64, optional};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WebSearchSettings {
    pub backends: Vec<SearchBackend>,
    pub max_results: SafeU64,
}

/// Cách suy chính sách ngữ cảnh của một phiên (M4 CT-1/CT-2). `Auto` theo
/// `SessionMode` của phiên; hai biến thể còn lại là ghi đè tường minh.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ContextProfile {
    #[default]
    Auto,
    Interactive,
    Autonomous,
}

impl ContextProfile {
    /// `Auto` thành `Autonomous` chỉ khi phiên ở mode `Autonomous`.
    #[must_use]
    pub const fn resolve(self, mode: SessionMode) -> Self {
        match (self, mode) {
            (Self::Auto, SessionMode::Autonomous) => Self::Autonomous,
            (Self::Auto, _) => Self::Interactive,
            (other, _) => other,
        }
    }
}

/// Ghi đè ngưỡng ngữ cảnh phía host (M4 CT-2). Vắng trường nào thì tầng
/// agent dùng mặc định của profile đã resolve.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextSettings {
    #[serde(default)]
    pub profile: ContextProfile,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub prepare: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub compact: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub hard: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub keep_recent_results: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub mask_tranche_bytes: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub repo_map_tokens: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub tail_verbatim_tokens: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub system_budget_bytes: Option<SafeU64>,
}
