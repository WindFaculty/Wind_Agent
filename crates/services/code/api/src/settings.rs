use crate::{LspArtifact, LspLanguage};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::SafeU64;

const fn default_true() -> bool {
    true
}

const fn default_lsp_idle_stop_s() -> SafeU64 {
    SafeU64::new(300)
}

const fn default_lsp_max_servers() -> SafeU64 {
    SafeU64::new(2)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LspInstalledEntry {
    pub language: LspLanguage,
    pub path: String,
    pub version: String,
    #[serde(default)]
    pub artifacts: Vec<LspArtifact>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LspSettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub attach_diagnostics: bool,
    #[serde(default = "default_lsp_idle_stop_s")]
    pub idle_stop_s: SafeU64,
    #[serde(default = "default_lsp_max_servers")]
    pub max_servers: SafeU64,
    #[serde(default)]
    pub installed: Vec<LspInstalledEntry>,
}

impl Default for LspSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            attach_diagnostics: true,
            idle_stop_s: default_lsp_idle_stop_s(),
            max_servers: default_lsp_max_servers(),
            installed: Vec::new(),
        }
    }
}

/// Code graph of the workspace (DOC-AUTO-006).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CodeGraphSettings {
    /// Gives the Agent the `code_graph` tool. On unless switched off.
    #[serde(default = "default_true")]
    pub agent_tool: bool,
}

impl Default for CodeGraphSettings {
    fn default() -> Self {
        Self { agent_tool: true }
    }
}
