//! DES-G5-013 · LSP installation, catalog and status notifications (ADR-G5-007).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::common::*;
pub use windagent_code_api::{
    LspArtifact, LspArtifactKind, LspCatalogArtifact, LspCatalogEntry, LspLanguage, LspServerState,
};

pub const LSP_INSTALL: &str = "lsp/install";
pub const LSP_STATUS: &str = "lsp/status";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LspInstallParams {
    pub language: LspLanguage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LspInstallResult {
    pub language: LspLanguage,
    pub path: String,
    pub version: String,
    pub downloaded: bool,
    pub artifacts: Vec<LspArtifact>,
}

/// Host-to-UI notification emitted when a language server changes state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LspStatusNotification {
    pub workspace_id: WorkspaceId,
    pub language: LspLanguage,
    pub state: LspServerState,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub server_path: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub version: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub error: Option<String>,
}
