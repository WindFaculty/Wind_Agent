//! API-G3-009 · Usage statistics, external agents and paged blobs.

use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Serialize};

use crate::v3::common::*;
pub use windagent_extension_api::AgentInfo;
pub use windagent_gateway_api::{ApiCallLogEntry, ApiCallSource, UsageGroup, UsageGroupBy};

pub const USAGE_SUMMARY: &str = "usage/summary";
pub const USAGE_CALLS: &str = "usage/calls";
pub const AGENTS_LIST: &str = "agents/list";
pub const BLOB_READ: &str = "blob/read";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UsageCallsParams {
    pub from: SafeU64,
    pub to: SafeU64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub provider_id: Option<ProviderId>,
    #[serde(default)]
    pub only_errors: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub limit: Option<SafeU64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UsageCallsResult {
    pub calls: Vec<ApiCallLogEntry>,
    pub total: SafeU64,
    pub error_count: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UsageSummaryParams {
    pub from: SafeU64,
    pub to: SafeU64,
    pub group_by: UsageGroupBy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UsageSummaryResult {
    pub groups: Vec<UsageGroup>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentsListParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AgentsListResult(pub Vec<AgentInfo>);

// Manual implementation keeps the wire shape an array while still emitting a
// named schema definition (schemars inlines transparent newtypes by default).
impl JsonSchema for AgentsListResult {
    fn schema_name() -> Cow<'static, str> {
        "AgentsListResult".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::AgentsListResult").into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        <Vec<AgentInfo>>::json_schema(generator)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BlobEncoding {
    #[default]
    Utf8,
    Base64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BlobReadParams {
    #[serde(rename = "ref")]
    pub content_ref: ContentRef,
    pub offset: SafeU64,
    pub len: SafeU64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub encoding: Option<BlobEncoding>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BlobReadResult {
    pub content: String,
    pub total_len: SafeU64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub encoding: Option<BlobEncoding>,
}
