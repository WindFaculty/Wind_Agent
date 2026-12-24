//! DES-G5-013 · LSP installation, catalog and status notifications (ADR-G5-007).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use windagent_code_api::{
    LspArtifact, LspArtifactKind, LspCatalogArtifact, LspCatalogEntry, LspInstallResult,
    LspLanguage, LspServerState, LspStatusNotification,
};

pub const LSP_INSTALL: &str = "lsp/install";
pub const LSP_STATUS: &str = "lsp/status";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LspInstallParams {
    pub language: LspLanguage,
}
