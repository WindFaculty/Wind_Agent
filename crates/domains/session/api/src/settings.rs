use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::SafeU64;

const fn default_true() -> bool {
    true
}

const fn default_checkpoint_keep_turns() -> SafeU64 {
    SafeU64::new(50)
}

const fn default_checkpoint_keep_rescues() -> SafeU64 {
    SafeU64::new(20)
}

const fn default_checkpoint_max_untracked_bytes() -> SafeU64 {
    SafeU64::new(2 * 1024 * 1024)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SearchBackend {
    GeminiGrounding,
    Exa,
    Browser,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckpointSettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_checkpoint_keep_turns")]
    pub keep_turns: SafeU64,
    #[serde(default = "default_checkpoint_keep_rescues")]
    pub keep_rescues: SafeU64,
    #[serde(default = "default_checkpoint_max_untracked_bytes")]
    pub max_untracked_bytes: SafeU64,
}

impl Default for CheckpointSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            keep_turns: default_checkpoint_keep_turns(),
            keep_rescues: default_checkpoint_keep_rescues(),
            max_untracked_bytes: default_checkpoint_max_untracked_bytes(),
        }
    }
}
