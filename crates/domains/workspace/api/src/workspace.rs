use crate::StorageMode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::WorkspaceId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WriteGrant {
    Granted,
    Revoked,
    #[default]
    NotApplicable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceSummary {
    pub workspace_id: WorkspaceId,
    pub root: String,
    pub name: String,
    pub storage_mode: StorageMode,
    pub is_open: bool,
    #[serde(default)]
    pub write_grant: WriteGrant,
}
