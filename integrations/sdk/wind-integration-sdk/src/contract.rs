//! Tool definition and manifest contract (WA05.P1.T1).
//!
//! A `ToolDefinition` is the canonical integration-side descriptor: identity
//! and version, JSON schemas, effect class, the resources it needs, its
//! timeout/cancel policy, idempotency, postcondition verification, optional
//! compensation and the permissions it may exercise. Business policy remains
//! in `wind-tooling`/`wind-security`; this is the contract an integration
//! adapter publishes.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::effect::EffectClass;
use crate::error::IntegrationError;
use crate::schema::{is_usable_schema, validate_arguments};

/// Version of the integration tool-definition schema itself.
pub const TOOL_SCHEMA_VERSION: u32 = 1;

wind_kernel::string_enum!(
    /// Whether a required resource is shared or exclusively held.
    ResourceScope {
        Shared => "SHARED",
        Exclusive => "EXCLUSIVE",
    }
);

/// One resource an operation needs before it may run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceRequirement {
    /// Canonical resource kind, e.g. `browser_context` or `desktop`.
    pub kind: String,
    /// The resource instance, e.g. a profile or window identity.
    pub name: String,
    pub scope: ResourceScope,
    /// `true` when the resource is optional (best-effort lease).
    #[serde(default)]
    pub optional: bool,
}

impl ResourceRequirement {
    pub fn new(kind: impl Into<String>, name: impl Into<String>, scope: ResourceScope) -> Self {
        Self {
            kind: kind.into(),
            name: name.into(),
            scope,
            optional: false,
        }
    }

    pub fn optional(mut self) -> Self {
        self.optional = true;
        self
    }

    /// `kind:name` identity used for the lease and the grant.
    pub fn canonical(&self) -> String {
        format!("{}:{}", self.kind, self.name)
    }
}

/// Idempotency contract. For `IdempotentWrite` tools `key_field` names the
/// argument that carries the external idempotency key.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdempotencySpec {
    #[serde(default)]
    pub key_field: Option<String>,
    #[serde(default)]
    pub required: bool,
}

impl IdempotencySpec {
    pub fn none() -> Self {
        Self::default()
    }

    pub fn keyed(field: impl Into<String>) -> Self {
        Self {
            key_field: Some(field.into()),
            required: true,
        }
    }
}

wind_kernel::string_enum!(
    /// How an operation's postcondition is checked.
    VerificationKind {
        Postcondition => "POSTCONDITION",
        ServerOracle => "SERVER_ORACLE",
        DomState => "DOM_STATE",
        WindowIdentity => "WINDOW_IDENTITY",
        ArtifactReopen => "ARTIFACT_REOPEN",
    }
);

/// Verification contract: what must be observed after the effect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationSpec {
    pub kind: VerificationKind,
    /// Human-readable target, e.g. a control name or artifact path.
    pub target: String,
    #[serde(default)]
    pub expected: Option<Value>,
}

impl VerificationSpec {
    pub fn new(kind: VerificationKind, target: impl Into<String>) -> Self {
        Self {
            kind,
            target: target.into(),
            expected: None,
        }
    }

    pub fn expecting(mut self, expected: Value) -> Self {
        self.expected = Some(expected);
        self
    }
}

/// Compensation contract for a reversible effect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompensationSpec {
    /// Operation that restores the checkpointed state.
    pub operation: String,
    pub checkpoint_required: bool,
}

/// Permissions the tool may exercise. Page/UI text can never widen this set.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionSpec {
    #[serde(default)]
    pub permissions: Vec<String>,
    /// `true` for adapters whose input text is untrusted (browser pages).
    #[serde(default)]
    pub untrusted_input: bool,
}

impl PermissionSpec {
    pub fn new(permissions: &[&str]) -> Self {
        Self {
            permissions: permissions.iter().map(|entry| entry.to_string()).collect(),
            untrusted_input: false,
        }
    }

    pub fn allows(&self, permission: &str) -> bool {
        self.permissions.iter().any(|entry| entry == permission)
    }
}

/// The complete integration-side tool contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolDefinition {
    pub name: String,
    pub version: u32,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Value,
    pub effect_class: EffectClass,
    #[serde(default)]
    pub resources: Vec<ResourceRequirement>,
    pub timeout_ms: u64,
    #[serde(default)]
    pub cancelable: bool,
    #[serde(default)]
    pub idempotency: IdempotencySpec,
    pub verification: VerificationSpec,
    #[serde(default)]
    pub compensation: Option<CompensationSpec>,
    #[serde(default)]
    pub permissions: PermissionSpec,
}

impl ToolDefinition {
    /// Stable `name@version` binding used for pins and receipts.
    pub fn qualified_id(&self) -> String {
        format!("{}@{}", self.name, self.version)
    }

    /// Validate the manifest before it is admitted to the catalog.
    pub fn validate(&self) -> Result<(), IntegrationError> {
        if self.name.trim().is_empty() {
            return Err(IntegrationError::invalid_manifest(
                "<unknown>",
                "tool name must not be empty",
            ));
        }
        if self.version == 0 {
            return Err(IntegrationError::invalid_manifest(
                &self.name,
                "tool version must be >= 1",
            ));
        }
        if self.timeout_ms == 0 {
            return Err(IntegrationError::invalid_manifest(
                &self.name,
                "timeout_ms must be > 0",
            ));
        }
        if !is_usable_schema(&self.input_schema) {
            return Err(IntegrationError::schema_mismatch(
                &self.name,
                "input schema must be an object schema",
            ));
        }
        if !is_usable_schema(&self.output_schema) {
            return Err(IntegrationError::schema_mismatch(
                &self.name,
                "output schema must be an object schema",
            ));
        }
        match self.effect_class {
            EffectClass::IdempotentWrite
                if !self.idempotency.required || self.idempotency.key_field.is_none() =>
            {
                return Err(IntegrationError::invalid_manifest(
                    &self.name,
                    "idempotent write must declare an idempotency key field",
                ));
            }
            EffectClass::ReversibleWrite if self.compensation.is_none() => {
                return Err(IntegrationError::invalid_manifest(
                    &self.name,
                    "reversible write must declare a compensation operation",
                ));
            }
            _ => {}
        }
        for resource in &self.resources {
            if resource.kind.trim().is_empty() || resource.name.trim().is_empty() {
                return Err(IntegrationError::invalid_manifest(
                    &self.name,
                    "resource requirements need a kind and a name",
                ));
            }
        }
        Ok(())
    }

    /// Validate concrete arguments against the input schema.
    pub fn validate_arguments(&self, arguments: &Value) -> Result<(), IntegrationError> {
        validate_arguments(&self.name, &self.input_schema, arguments)?;
        if self.effect_class == EffectClass::IdempotentWrite && self.idempotency.required {
            if let Some(field) = &self.idempotency.key_field {
                let present = arguments
                    .get(field)
                    .and_then(Value::as_str)
                    .is_some_and(|value| !value.trim().is_empty());
                if !present {
                    return Err(IntegrationError::invalid_arguments(
                        &self.name,
                        format!("idempotency key field {field:?} is required"),
                    ));
                }
            }
        }
        Ok(())
    }

    /// The idempotency key carried by `arguments`, if any.
    pub fn idempotency_key<'a>(&self, arguments: &'a Value) -> Option<&'a str> {
        self.idempotency
            .key_field
            .as_deref()
            .and_then(|field| arguments.get(field))
            .and_then(Value::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn base_tool() -> ToolDefinition {
        ToolDefinition {
            name: "demo.echo".to_string(),
            version: 1,
            description: "echo".to_string(),
            input_schema: json!({"type": "object", "properties": {}}),
            output_schema: json!({"type": "object", "properties": {}}),
            effect_class: EffectClass::ReadOnly,
            resources: vec![],
            timeout_ms: 1000,
            cancelable: true,
            idempotency: IdempotencySpec::none(),
            verification: VerificationSpec::new(VerificationKind::Postcondition, "echo"),
            compensation: None,
            permissions: PermissionSpec::default(),
        }
    }

    #[test]
    fn a_valid_read_only_tool_passes() {
        assert!(base_tool().validate().is_ok());
        assert_eq!(base_tool().qualified_id(), "demo.echo@1");
    }

    #[test]
    fn invalid_manifests_are_rejected() {
        let mut tool = base_tool();
        tool.version = 0;
        assert!(matches!(
            tool.validate(),
            Err(IntegrationError::InvalidManifest { .. })
        ));

        let mut tool = base_tool();
        tool.input_schema = json!("nonsense");
        assert!(matches!(
            tool.validate(),
            Err(IntegrationError::SchemaMismatch { .. })
        ));
    }

    #[test]
    fn idempotent_write_requires_a_key_field() {
        let mut tool = base_tool();
        tool.effect_class = EffectClass::IdempotentWrite;
        assert!(tool.validate().is_err());
        tool.idempotency = IdempotencySpec::keyed("request_id");
        tool.input_schema = json!({
            "type": "object",
            "required": ["request_id"],
            "properties": {"request_id": {"type": "string"}}
        });
        assert!(tool.validate().is_ok());
        assert!(tool.validate_arguments(&json!({})).is_err());
        assert!(tool
            .validate_arguments(&json!({"request_id": "req_1"}))
            .is_ok());
        assert_eq!(
            tool.idempotency_key(&json!({"request_id": "req_1"})),
            Some("req_1")
        );
    }

    #[test]
    fn reversible_write_requires_compensation() {
        let mut tool = base_tool();
        tool.effect_class = EffectClass::ReversibleWrite;
        assert!(tool.validate().is_err());
        tool.compensation = Some(CompensationSpec {
            operation: "demo.restore".to_string(),
            checkpoint_required: true,
        });
        assert!(tool.validate().is_ok());
    }
}
