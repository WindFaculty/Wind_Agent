//! DES-G5-008 · Agent Skills RPCs and notifications (ADR-G5-002).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::common::*;
use crate::v3::company::EmployeeId;

pub const SKILLS_LIST: &str = "skills/list";
pub const SKILLS_INSTALL: &str = "skills/install";
pub const SKILLS_CONFIRM_INSTALL: &str = "skills/confirm_install";
pub const SKILLS_UPSERT: &str = "skills/upsert";
pub const SKILLS_REMOVE: &str = "skills/remove";
pub const SKILLS_SET_ENABLED: &str = "skills/set_enabled";
pub const SKILLS_VERSIONS: &str = "skills/versions";
pub const SKILLS_RESTORE: &str = "skills/restore";
pub const SKILLS_SET_BINDING: &str = "skills/set_binding";
pub const SKILLS_CHANGED: &str = "skills/changed";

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
pub struct SkillsListParams {
    pub workspace_id: WorkspaceId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsListResult {
    pub skills: Vec<SkillSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsInstallParams {
    pub source_url: String,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsConfirmInstallParams {
    pub staging_id: String,
    pub replace: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsConfirmInstallResult {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsUpsertParams {
    pub name: String,
    pub description: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsUpsertResult {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsRemoveParams {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsRemoveResult {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsSetEnabledParams {
    pub name: String,
    pub source: SkillSource,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub workspace_id: Option<WorkspaceId>,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsSetEnabledResult {
    pub name: String,
    pub enabled: bool,
}

/// Host-to-UI notification emitted when the skill store changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsChangedNotification {
    pub workspace_id: WorkspaceId,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsVersionsParams {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsVersionsResult {
    pub versions: Vec<SkillVersion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsRestoreParams {
    pub name: String,
    pub version: String,
    pub expected_head_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsRestoreResult {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsSetBindingParams {
    pub employee_id: EmployeeId,
    pub skill: String,
    pub version: String,
    #[serde(default)]
    pub override_reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsSetBindingResult {
    pub binding: SkillBinding,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::v3::{ClientMethod, capability_for};

    fn round_trip<T>(value: &T)
    where
        T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
    {
        let encoded = serde_json::to_value(value).expect("serializes");
        let decoded: T = serde_json::from_value(encoded).expect("round-trip deserializes");
        assert_eq!(&decoded, value);
    }

    #[test]
    fn skill_version_binding_and_restore_dtos_round_trip_through_serde() {
        let version = SkillVersion {
            name: "rust".to_string(),
            version: "a".repeat(64),
            created_ms: SafeU64::new(1_700_000_000_000),
            note: "upsert".to_string(),
        };
        round_trip(&version);
        let binding = SkillBinding {
            employee_id: EmployeeId::from("emp-1"),
            skill: "rust".to_string(),
            version: "a".repeat(64),
            override_reason: String::new(),
        };
        round_trip(&binding);
        round_trip(&SkillsVersionsParams {
            name: "rust".to_string(),
        });
        round_trip(&SkillsVersionsResult {
            versions: vec![version],
        });
        round_trip(&SkillsRestoreParams {
            name: "rust".to_string(),
            version: "a".repeat(64),
            expected_head_version: "b".repeat(64),
        });
        round_trip(&SkillsRestoreResult {
            name: "rust".to_string(),
            version: "a".repeat(64),
        });
        round_trip(&SkillsSetBindingParams {
            employee_id: EmployeeId::from("emp-1"),
            skill: "rust".to_string(),
            version: "a".repeat(64),
            override_reason: "owner override".to_string(),
        });
        round_trip(&SkillsSetBindingResult {
            binding: binding.clone(),
        });

        // override_reason is additive: omitted means empty.
        let omitted: SkillsSetBindingParams = serde_json::from_value(json!({
            "employee_id": "emp-1",
            "skill": "rust",
            "version": "a".repeat(64),
        }))
        .expect("override_reason omitted");
        assert_eq!(omitted.override_reason, "");
    }

    #[test]
    fn new_skill_methods_map_in_both_directions() {
        for (method, wire) in [
            (ClientMethod::SkillsVersions, SKILLS_VERSIONS),
            (ClientMethod::SkillsRestore, SKILLS_RESTORE),
            (ClientMethod::SkillsSetBinding, SKILLS_SET_BINDING),
        ] {
            assert_eq!(method.as_str(), wire);
            assert_eq!(
                serde_json::to_value(method).expect("serializes"),
                json!(wire)
            );
            assert_eq!(
                serde_json::from_value::<ClientMethod>(json!(wire)).expect("deserializes"),
                method
            );
            assert_eq!(capability_for(method), "skills");
        }
    }
}
