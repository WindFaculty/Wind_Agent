//! Shared protocol v3 value types and enums.

use schemars::Schema;
use serde_json::Value;
pub use windagent_gateway_api::{AuthKind, Protocol};
pub use windagent_policy_api::{PermissionCategory, PermissionDecision};
pub use windagent_session_api::{ToolKind, ToolStatus, TurnState};
pub use windagent_types::{
    CallId, ChangeSetId, ClientRequestId, ContentRef, HunkId, ItemId, ModelId, ModelRef,
    ProviderId, RequestId, RunId, SafeU64, ScheduleId, SessionId, ToolCallId, TurnId, WorkspaceId,
    optional,
};
pub use windagent_workspace_api::{
    ChangeSource, ReviewAction, ReviewScope, ReviewState, StorageMode, VersionToken,
};

/// Largest integer that JavaScript can represent exactly (2^53 - 1).
pub const MAX_SAFE_U64: u64 = SafeU64::MAX;

/// Provider id of the `auto` sentinel model.
pub const AUTO_PROVIDER_ID: &str = "auto";
/// Model id of the `auto` sentinel model.
pub const AUTO_MODEL_ID: &str = "auto";

/// Schema transform that turns `Option<T>` schemas into optional non-nullable fields.
#[derive(Debug, Clone)]
pub struct OptionalNotNull;

impl schemars::transform::Transform for OptionalNotNull {
    fn transform(&mut self, schema: &mut Schema) {
        let replacement = {
            let Some(object) = schema.as_object_mut() else {
                return;
            };

            let replacement = object
                .get("anyOf")
                .and_then(|value| value.as_array())
                .and_then(|branches| {
                    let mut non_null = branches.iter().filter(|branch| {
                        branch.get("type").and_then(Value::as_str) != Some("null")
                    });
                    let only = non_null.next()?.clone();
                    non_null
                        .next()
                        .is_none()
                        .then(|| Schema::try_from(only).ok())
                        .flatten()
                });

            let single_type = if let Some(Value::Array(types)) = object.get_mut("type") {
                types.retain(|value| value.as_str() != Some("null"));
                if types.len() == 1 {
                    types.first().cloned()
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(single_type) = single_type {
                object.insert("type".to_string(), single_type);
            }

            if let Some(Value::Array(values)) = object.get_mut("enum") {
                values.retain(|value| !value.is_null());
            }

            replacement
        };

        if let Some(replacement) = replacement {
            *schema = replacement;
        }

        schemars::transform::transform_subschemas(self, schema);
    }
}
