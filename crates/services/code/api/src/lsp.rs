use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LspLanguage {
    Rust,
    Typescript,
    Python,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LspServerState {
    Stopped,
    Starting,
    Ready,
    Failed,
    Missing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LspArtifactKind {
    NpmTarball,
    Zip,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LspArtifact {
    pub name: String,
    pub version: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LspCatalogArtifact {
    pub name: String,
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub kind: LspArtifactKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LspCatalogEntry {
    pub language: LspLanguage,
    pub server_id: String,
    pub artifacts: Vec<LspCatalogArtifact>,
    pub requires_node: bool,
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
