//! API-G3-005 · Permission responses.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::common::*;

pub const PERMISSION_RESPOND: &str = "permission/respond";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PermissionRespondParams {
    pub request_id: RequestId,
    pub approval_token: String,
    pub decision: PermissionDecision,
    /// SEC-G5-004: with `allow_once`, remember the approval for an MCP tool
    /// call as `(server, tool, schema_hash)`. Ignored for every other ask.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remember: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PermissionRespondResult {}
