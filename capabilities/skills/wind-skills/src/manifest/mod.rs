//! Skill manifest contract (WA08.P3.T1).
//!
//! The manifest is the complete, declarative contract of a skill package:
//! identity/version, triggers, schemas, tools it needs, permissions it may
//! exercise, supported app versions, dependency hashes, verification,
//! failure modes and resource limits. It carries no hidden executable and no
//! grant of its own.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::SkillError;

pub mod provenance;

pub use provenance::{injection_marker, SkillProvenance, TrustLevel};

/// Version of the skill-manifest schema itself.
pub const SKILL_SCHEMA_VERSION: u32 = 1;

/// One tool a skill requires.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolRequirement {
    pub name: String,
    /// Minimum tool schema version.
    pub min_version: u32,
    #[serde(default)]
    pub hash: Option<String>,
    /// An exclusive requirement conflicts with another skill's exclusive use.
    #[serde(default)]
    pub exclusive: bool,
}

impl ToolRequirement {
    pub fn new(name: impl Into<String>, min_version: u32) -> Self {
        Self {
            name: name.into(),
            min_version,
            hash: None,
            exclusive: false,
        }
    }

    pub fn exclusive(mut self) -> Self {
        self.exclusive = true;
        self
    }
}

/// Another skill this package depends on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillDependency {
    pub id: String,
    /// Exact required version.
    pub version: String,
    #[serde(default)]
    pub hash: Option<String>,
}

/// How a package is verified before it may go live.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationSpec {
    #[serde(default)]
    pub fixture: String,
    #[serde(default)]
    pub positive_cases: Vec<String>,
    #[serde(default)]
    pub negative_cases: Vec<String>,
}

/// Hard resource envelopes a skill must respect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceLimits {
    pub max_runtime_ms: u64,
    pub max_memory_mb: u64,
    pub max_output_bytes: u64,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            max_runtime_ms: 30_000,
            max_memory_mb: 256,
            max_output_bytes: 1_048_576,
        }
    }
}

/// The complete skill package contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillManifest {
    pub schema_version: u32,
    pub id: String,
    pub version: String,
    pub description: String,
    pub triggers: Vec<String>,
    pub input_schema: Value,
    pub output_schema: Value,
    #[serde(default)]
    pub required_tools: Vec<ToolRequirement>,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub supported_app_versions: Vec<String>,
    #[serde(default)]
    pub dependencies: Vec<SkillDependency>,
    #[serde(default)]
    pub verification: VerificationSpec,
    #[serde(default)]
    pub failure_modes: Vec<String>,
    #[serde(default)]
    pub resource_limits: ResourceLimits,
}

impl SkillManifest {
    /// Stable `id@version` binding used for pins and receipts.
    pub fn qualified_id(&self) -> String {
        format!("{}@{}", self.id, self.version)
    }

    /// `true` when `app` satisfies one of the declared supported versions.
    pub fn supports_app(&self, app: &str) -> bool {
        if self.supported_app_versions.is_empty() {
            return true;
        }
        self.supported_app_versions
            .iter()
            .any(|supported| version_satisfies(app, supported))
    }

    /// Validate the manifest before it may enter the resolver.
    pub fn validate(&self) -> Result<(), SkillError> {
        let invalid = |detail: &str| SkillError::InvalidManifest {
            skill: if self.id.is_empty() {
                "<unknown>".to_string()
            } else {
                self.id.clone()
            },
            detail: detail.to_string(),
        };
        if self.schema_version != SKILL_SCHEMA_VERSION {
            return Err(invalid("unsupported schema_version"));
        }
        if self.id.trim().is_empty() {
            return Err(invalid("id must not be empty"));
        }
        if parse_version(&self.version).is_none() {
            return Err(invalid("version must be semver `major.minor.patch`"));
        }
        if self.triggers.is_empty() {
            return Err(invalid("at least one trigger is required"));
        }
        if !is_object_schema(&self.input_schema) {
            return Err(invalid("input_schema must be an object schema"));
        }
        if !is_object_schema(&self.output_schema) {
            return Err(invalid("output_schema must be an object schema"));
        }
        for tool in &self.required_tools {
            if tool.name.trim().is_empty() {
                return Err(invalid("required tool needs a name"));
            }
        }
        if self.resource_limits.max_runtime_ms == 0
            || self.resource_limits.max_memory_mb == 0
            || self.resource_limits.max_output_bytes == 0
        {
            return Err(invalid("resource limits must be > 0"));
        }
        Ok(())
    }
}

/// `true` when a JSON schema declares an object.
pub fn is_object_schema(value: &Value) -> bool {
    value.get("type").and_then(Value::as_str) == Some("object")
}

/// Parse `major.minor.patch`.
pub fn parse_version(value: &str) -> Option<(u32, u32, u32)> {
    let mut parts = value.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// `false` when either side is malformed; callers validate manifests first.
pub fn version_at_least(available: &str, required: &str) -> bool {
    match (parse_version(available), parse_version(required)) {
        (Some(available), Some(required)) => available >= required,
        _ => false,
    }
}

/// `true` when `candidate` exactly matches `supported`.
pub fn version_satisfies(candidate: &str, supported: &str) -> bool {
    parse_version(candidate).is_some() && candidate == supported
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn base_manifest(id: &str) -> SkillManifest {
        SkillManifest {
            schema_version: SKILL_SCHEMA_VERSION,
            id: id.to_string(),
            version: "1.0.0".to_string(),
            description: "demo".to_string(),
            triggers: vec!["demo".to_string()],
            input_schema: json!({"type": "object", "properties": {}}),
            output_schema: json!({"type": "object", "properties": {}}),
            required_tools: vec![],
            permissions: vec![],
            supported_app_versions: vec![],
            dependencies: vec![],
            verification: VerificationSpec::default(),
            failure_modes: vec![],
            resource_limits: ResourceLimits::default(),
        }
    }

    #[test]
    fn a_valid_manifest_passes() {
        let manifest = base_manifest("demo");
        assert!(manifest.validate().is_ok());
        assert_eq!(manifest.qualified_id(), "demo@1.0.0");
    }

    #[test]
    fn malformed_manifests_are_rejected() {
        let mut manifest = base_manifest("demo");
        manifest.version = "one".to_string();
        assert!(matches!(
            manifest.validate(),
            Err(SkillError::InvalidManifest { .. })
        ));

        let mut manifest = base_manifest("demo");
        manifest.input_schema = json!("nonsense");
        assert!(manifest.validate().is_err());

        let mut manifest = base_manifest("demo");
        manifest.triggers.clear();
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn semver_comparison_is_total_for_parsable_versions() {
        assert!(version_at_least("1.2.0", "1.1.9"));
        assert!(!version_at_least("1.0.0", "1.0.1"));
        assert!(!version_at_least("bad", "1.0.0"));
    }
}
