//! API-G3-008 · Windows credential dialog integration.

use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Serialize};

use crate::v3::common::*;

pub const CREDENTIALS_PROMPT: &str = "credentials/prompt";
pub const CREDENTIALS_DELETE: &str = "credentials/delete";
pub const CREDENTIALS_STATUS: &str = "credentials/status";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CredentialsPromptParams {
    pub provider_id: ProviderId,
    pub parent_hwnd: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CredentialsPromptResult {
    pub stored: bool,
    /// `doubled_paste` or `bad_format` when the host rejected and deleted the
    /// entered value (SEC-G4-013).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub error_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CredentialsDeleteParams {
    pub provider_id: ProviderId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CredentialsDeleteResult {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CredentialsStatusParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CredentialStatus {
    pub provider_id: ProviderId,
    pub has_key: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CredentialsStatusResult(pub Vec<CredentialStatus>);

// Manual implementation keeps the wire shape an array while still emitting a
// named schema definition (schemars inlines transparent newtypes by default).
impl JsonSchema for CredentialsStatusResult {
    fn schema_name() -> Cow<'static, str> {
        "CredentialsStatusResult".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::CredentialsStatusResult").into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        <Vec<CredentialStatus>>::json_schema(generator)
    }
}
