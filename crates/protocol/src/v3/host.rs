//! API-G3-001 · Initialisation and host lifecycle.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::Profile;
use crate::v3::common::*;

pub const INITIALIZE: &str = "initialize";
pub const SHUTDOWN: &str = "shutdown";
/// Kept for the v2 probe only.
pub const HEALTH: &str = "health";
pub const HOST_STATUS: &str = "host/status";

pub const PROTOCOL_VERSION_V3: SafeU64 = SafeU64::new(3);
pub const DEFAULT_MAX_FRAME_BYTES: SafeU64 = SafeU64::new(1_048_576);

pub const CAPABILITIES: &[&str] = &[
    "workspace",
    "fs",
    "session",
    "permission",
    "changeset",
    "models",
    "credentials",
    "usage",
    "settings",
    "agents",
    "blob",
    "browser",
    "skills",
    "mcp",
    "hooks",
    "memory",
    "checkpoint",
    "lsp",
    "schedules",
    "runs",
    "acp",
    "vm",
    "assistant",
    "orch",
    "codegraph",
];

/// Capability that is always available and therefore not negotiated.
pub const IMPLICIT_CAPABILITY: &str = "host";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientInfo {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HostInfo {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InitializeParams {
    pub protocol_versions: Vec<SafeU64>,
    pub client_info: ClientInfo,
    pub requested_capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InitializeResult {
    pub protocol_version: SafeU64,
    pub max_frame_bytes: SafeU64,
    pub capabilities: Vec<String>,
    pub host_info: HostInfo,
    pub profile: Profile,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShutdownParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShutdownResult {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HealthParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HealthResult {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecoveryProgress {
    pub phase: String,
    pub done: SafeU64,
    pub total: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IndexState {
    pub state: String,
    pub progress: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HostStatusParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HostStatusResult {
    pub recovery: RecoveryProgress,
    pub index: IndexState,
    pub version: String,
    pub profile: Profile,
}
