//! Shared protocol v3 value types and enums.

use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Largest integer that JavaScript can represent exactly (2^53 - 1).
pub const MAX_SAFE_U64: u64 = 9_007_199_254_740_991;

/// Integer DTO field restricted to the JavaScript-safe range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SafeU64(u64);

impl SafeU64 {
    pub const MAX: u64 = MAX_SAFE_U64;

    /// # Panics
    ///
    /// Panics when `value` exceeds [`SafeU64::MAX`].
    #[must_use]
    pub const fn new(value: u64) -> Self {
        assert!(value <= MAX_SAFE_U64, "integer exceeds 2^53-1");
        Self(value)
    }

    /// Returns `None` when `value` exceeds [`SafeU64::MAX`].
    #[must_use]
    pub const fn try_new(value: u64) -> Option<Self> {
        if value <= MAX_SAFE_U64 {
            Some(Self(value))
        } else {
            None
        }
    }

    /// Clamps `value` to [`SafeU64::MAX`]; use on runtime paths instead of [`SafeU64::new`].
    #[must_use]
    pub const fn saturating(value: u64) -> Self {
        if value <= MAX_SAFE_U64 {
            Self(value)
        } else {
            Self(MAX_SAFE_U64)
        }
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl Serialize for SafeU64 {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(self.0)
    }
}

impl<'de> Deserialize<'de> for SafeU64 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = u64::deserialize(deserializer)?;
        if value > MAX_SAFE_U64 {
            return Err(serde::de::Error::custom(
                "integer exceeds JavaScript safe integer range",
            ));
        }
        Ok(Self(value))
    }
}

impl JsonSchema for SafeU64 {
    fn schema_name() -> Cow<'static, str> {
        "SafeU64".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::SafeU64").into()
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "integer",
            "minimum": 0,
            "maximum": MAX_SAFE_U64
        })
    }
}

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

macro_rules! string_id {
    ($name:ident) => {
        #[derive(
            Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
        )]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            #[must_use]
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_string())
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(&self.0)
            }
        }
    };
}

string_id!(WorkspaceId);
string_id!(ScheduleId);
string_id!(RunId);
string_id!(SessionId);
string_id!(TurnId);
string_id!(ItemId);
string_id!(ToolCallId);
string_id!(ChangeSetId);
string_id!(RequestId);
string_id!(CallId);
string_id!(ProviderId);
string_id!(ModelId);
string_id!(ContentRef);
string_id!(HunkId);
string_id!(ClientRequestId);

/// Provider id of the `auto` sentinel model.
pub const AUTO_PROVIDER_ID: &str = "auto";
/// Model id of the `auto` sentinel model.
pub const AUTO_MODEL_ID: &str = "auto";

/// Provider/model pair used to select a model call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelRef {
    pub provider_id: ProviderId,
    pub model_id: ModelId,
}

impl ModelRef {
    /// Sentinel that asks the host to route each turn automatically.
    #[must_use]
    pub fn auto() -> Self {
        Self {
            provider_id: ProviderId::from(AUTO_PROVIDER_ID),
            model_id: ModelId::from(AUTO_MODEL_ID),
        }
    }

    #[must_use]
    pub fn is_auto(&self) -> bool {
        self.provider_id.as_str() == AUTO_PROVIDER_ID && self.model_id.as_str() == AUTO_MODEL_ID
    }
}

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
    fn safe_u64_rejects_values_above_the_javascript_limit() {
        let allowed: SafeU64 = serde_json::from_str("9007199254740991").unwrap();
        assert_eq!(allowed.get(), 9_007_199_254_740_991);
        assert!(serde_json::from_str::<SafeU64>("9007199254740992").is_err());
        assert_eq!(serde_json::to_string(&SafeU64::new(7)).unwrap(), "7");
    }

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
