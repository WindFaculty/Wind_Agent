//! EVT-G3-001..003 · Host-to-UI notification streams.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::common::*;
pub use windagent_gateway_api::SearchCitation;
pub use windagent_gateway_api::VerdictKind;
pub use windagent_gateway_api::{ModelEffective, ModelTier, RoutingCause, RoutingSource};
pub use windagent_policy_api::{PermissionExpiry, PermissionResolvedBy};
pub use windagent_session_api::{SessionUpdate, SessionUpdateNotification, TodoItem, TokenUsage};
pub use windagent_workspace_api::{WorkspaceUpdate, WorkspaceUpdateNotification};

pub const SESSION_UPDATE: &str = "session/update";
pub const WORKSPACE_UPDATE: &str = "workspace/update";
pub const HOST_UPDATE: &str = "host/update";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum HostUpdate {
    RecoveryProgress {
        phase: String,
        done: SafeU64,
        total: SafeU64,
    },
    IndexRebuild {
        state: String,
        progress: SafeU64,
    },
    CatalogChanged,
    CredentialChanged {
        provider_id: ProviderId,
        has_key: bool,
    },
    UsageRecorded {
        call_id: CallId,
    },
    OllamaPull {
        model: String,
        completed: SafeU64,
        total: SafeU64,
        status: String,
    },
    /// PH21: a new Look around report was stored or dismissed.
    LookAroundChanged {
        report_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HostUpdateNotification {
    pub seq: SafeU64,
    pub update: HostUpdate,
}
