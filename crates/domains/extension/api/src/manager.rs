use crate::{AcpAgentSource, AcpInstallMethod};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::{SafeU64, optional};

/// One ACP Registry catalogue entry (DES-G5-315): declares an install
/// method and parameters only; it never carries an executable shell string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RegistryAgent {
    pub id: String,
    pub name: String,
    pub install_method: AcpInstallMethod,
    pub command: String,
    pub args: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub description: Option<String>,
}

/// Merged preset/registry/user ACP agent view (DES-G5-315); `probed` is
/// derived from the durable probe key, never from `resolved_command`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AcpAgentInfo {
    pub id: String,
    pub name: String,
    pub source: AcpAgentSource,
    pub command: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub resolved_command: Option<String>,
    pub enabled: bool,
    pub probed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AcpAgentsProbeResult {
    pub agent_id: String,
    pub reachable: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub protocol_version: Option<SafeU64>,
    pub capabilities: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub error: Option<String>,
}
