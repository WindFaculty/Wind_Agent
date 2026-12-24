use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::{EmployeeId, Event, SafeU64, WorkspaceId, optional};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkillSource {
    WorkspaceAgents,
    WorkspaceClaude,
    Profile,
    Bundled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillSummary {
    pub name: String,
    pub description: String,
    pub source: SkillSource,
    pub path: String,
    pub enabled: bool,
    pub shadowed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillPreviewFile {
    pub path: String,
    pub size: SafeU64,
    pub binary: bool,
    pub script: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub content: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillInstallPreview {
    pub staging_id: String,
    pub name: String,
    pub description: String,
    pub existing: bool,
    pub files: Vec<SkillPreviewFile>,
}

/// One immutable snapshot of a skill's `SKILL.md` content. `version` is the
/// lowercase hex SHA-256 of the stored content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillVersion {
    pub name: String,
    pub version: String,
    pub created_ms: SafeU64,
    #[serde(default)]
    pub note: String,
}

/// Employee-to-skill binding pinned to one immutable version. An empty
/// `override_reason` means the promotion gate passed on an eval run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillBinding {
    pub employee_id: EmployeeId,
    pub skill: String,
    pub version: String,
    #[serde(default)]
    pub override_reason: String,
}

/// Host-to-UI notification emitted when the skill store changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsChangedNotification {
    pub workspace_id: WorkspaceId,
}

impl Event for SkillsChangedNotification {}
