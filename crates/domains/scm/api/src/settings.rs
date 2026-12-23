use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::{ModelRef, optional};

const fn default_true() -> bool {
    true
}

fn default_git_commit_message_template() -> String {
    "{basePrompt}".to_string()
}

fn default_git_pull_request_template() -> String {
    "{basePrompt}".to_string()
}

/// Git operations with AI assistance (TASK-ORCH-019). Absent in
/// `HostSettings` = defaults (enabled, default model free/local, prompt
/// templates `{basePrompt}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitAiSettings {
    /// Bật các thao tác Git có AI hỗ trợ ("Soạn bằng AI", "Sửa bằng AI",
    /// "Giải bằng AI"). Mặc định bật.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Model cố định cho Git AI; vắng = tự chọn model miễn phí hoặc cục bộ.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub model_ref: Option<ModelRef>,
    /// Mẫu prompt soạn commit; biến `{basePrompt}`, `{branch}`,
    /// `{stagedFiles}`, `{stagedPatch}`, `{linkedIssue}`.
    #[serde(default = "default_git_commit_message_template")]
    pub commit_message_template: String,
    /// Mẫu prompt soạn PR; biến như commit cộng `{baseBranch}`,
    /// `{currentTitle}`, `{currentBody}`, `{commitSummary}`, `{changedFiles}`,
    /// `{patch}`.
    #[serde(default = "default_git_pull_request_template")]
    pub pull_request_template: String,
}

impl Default for GitAiSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            model_ref: None,
            commit_message_template: default_git_commit_message_template(),
            pull_request_template: default_git_pull_request_template(),
        }
    }
}
