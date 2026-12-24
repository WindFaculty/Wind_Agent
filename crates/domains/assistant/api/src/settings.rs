//! Voice settings of the assistant.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const DEFAULT_ASSISTANT_VOICE: &str = "Fola";

fn default_voice_name() -> String {
    DEFAULT_ASSISTANT_VOICE.to_string()
}

/// Voice used to read answers aloud (v4 `setting.voice`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VoiceSettings {
    #[serde(default = "default_voice_name")]
    pub voice: String,
    #[serde(default)]
    pub read_aloud: bool,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            voice: default_voice_name(),
            read_aloud: false,
        }
    }
}
