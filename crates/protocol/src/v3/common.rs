//! Shared protocol v3 value types and enums.

use schemars::{JsonSchema, Schema};
use serde::{Deserialize, Serialize};
use serde_json::Value;
pub use windagent_types::{
    CallId, ChangeSetId, ClientRequestId, ContentRef, HunkId, ItemId, ModelId, ModelRef,
    ProviderId, RequestId, RunId, SafeU64, ScheduleId, SessionId, ToolCallId, TurnId, WorkspaceId,
};

/// Largest integer that JavaScript can represent exactly (2^53 - 1).
pub const MAX_SAFE_U64: u64 = SafeU64::MAX;

/// Deserialiser for optional DTO fields: absent is allowed, `null` is not.
///
/// Use it together with `#[serde(default, skip_serializing_if = "Option::is_none",
/// deserialize_with = "optional::deserialize")]`.
pub mod optional {
    use serde::{Deserialize, Deserializer};

    pub fn deserialize<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
    where
        D: Deserializer<'de>,
        T: Deserialize<'de>,
    {
        match Option::<T>::deserialize(deserializer)? {
            Some(value) => Ok(Some(value)),
            None => Err(serde::de::Error::custom(
                "optional field must be omitted, not null",
            )),
        }
    }
}

/// Provider id of the `auto` sentinel model.
pub const AUTO_PROVIDER_ID: &str = "auto";
/// Model id of the `auto` sentinel model.
pub const AUTO_MODEL_ID: &str = "auto";

/// Version token of a file, used for optimistic concurrency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VersionToken {
    pub sha256: String,
    pub size: SafeU64,
    pub mtime_ms: SafeU64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StorageMode {
    AppData,
    Workspace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    OpenaiChat,
    OpenaiResponses,
    AnthropicMessages,
    /// Google Gemini native `streamGenerateContent` API.
    GeminiGenerateContent,
    /// Google Gemini Live API (`BidiGenerateContent` over WebSocket).
    GeminiLive,
    /// Google Gemini Decisions API (`POST /v1beta/decisions`).
    GeminiDecisions,
    /// Local or remote Ollama runtime (`/api/chat`, `/api/tags`).
    Ollama,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Read,
    Edit,
    Exec,
    Net,
    Agent,
    Search,
    Browser,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Denied,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChangeSource {
    Agent,
    Subagent,
    ExternalAgent,
    User,
    Revert,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PermissionCategory {
    BashJobOnly,
    Delete,
    InstallOrDownload,
    OutsideWorkspace,
    GitRemoteOrReset,
    SecretFile,
    ExternalAgent,
    PrivateNetwork,
    BrowserSubmit,
    BrowserCredential,
    BrowserDownload,
    Budget,
    /// Reading or acting on a Windows application for a worker.
    DesktopControl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TurnState {
    Queued,
    Running,
    CancelRequested,
    CancelAcknowledged,
    Cancelled,
    Completed,
    Failed,
    Interrupted,
    FailedCleanup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PermissionDecision {
    AllowOnce,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReviewAction {
    Keep,
    Revert,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReviewScope {
    All,
    File,
    Hunk,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    Unreviewed,
    Kept,
    Reverted,
    Partial,
    Conflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuthKind {
    Bearer,
    #[serde(rename = "x-api-key")]
    XApiKey,
    #[serde(rename = "x-goog-api-key")]
    XGoogApiKey,
    /// No key is read for this provider (local runtime).
    None,
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_fields_reject_null() {
        #[derive(Debug, Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Sample {
            #[serde(default, deserialize_with = "optional::deserialize")]
            value: Option<String>,
        }

        let absent = serde_json::from_str::<Sample>(r#"{}"#).unwrap();
        assert!(absent.value.is_none());
        let present = serde_json::from_str::<Sample>(r#"{"value":"x"}"#).unwrap();
        assert_eq!(present.value.as_deref(), Some("x"));
        assert!(serde_json::from_str::<Sample>(r#"{"value":null}"#).is_err());
    }
}
