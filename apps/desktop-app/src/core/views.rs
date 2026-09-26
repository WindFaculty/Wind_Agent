//! Renderer-facing views: the typed JSON projections the Tauri commands return.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HostStatus {
    pub reachable: bool,
    pub pid: Option<u32>,
    pub generation: Option<u64>,
    pub protocol_version: Option<u32>,
    pub schema_version: Option<u32>,
    pub emergency_stopped: bool,
    /// True while the host reports a recorded recovery or terminal-commit
    /// failure. `reachable` already says whether the values below are real.
    pub degraded: bool,
    pub degraded_reason: Option<String>,
    pub spawned_by_app: bool,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RouterStatus {
    pub configured: bool,
    pub reachable: bool,
    pub endpoint: Option<String>,
    pub pid: Option<u32>,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CredentialStatus {
    pub provider: String,
    pub present: bool,
    pub backend: String,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OnboardingSnapshot {
    pub ready: bool,
    pub state: String,
    pub workspace_root: Option<String>,
    pub workspace_valid: bool,
    pub budget_usd: f64,
    pub model: String,
    pub recording_profile: String,
    pub dependencies: DependencyReport,
    pub credential: CredentialStatus,
    pub host: HostStatus,
    pub note: String,
}

/// One approval the host is waiting on. The control API exposes the identity of
/// the request only — never the tool arguments it would authorize.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PendingGrant {
    pub approval_id: String,
    pub operation_id: String,
    pub state: String,
}

/// The renderer-facing view of `grants_get`: the approval queue plus the tool
/// policy in force. `available` is false whenever the queue could not be read
/// in full, so a queue this build cannot parse is never shown as an empty one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GrantsView {
    pub available: bool,
    pub note: String,
    pub tool_policy: String,
    pub pending: Vec<PendingGrant>,
}

/// The host's `MissionAccepted`: the durable task identity plus the accepted
/// operation. Acceptance does not mean a worker has claimed the operation.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MissionAcceptance {
    pub session_id: String,
    pub task_id: String,
    pub operation_id: String,
    pub state: String,
    pub idempotency_key: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OperationView {
    pub operation_id: String,
    pub session_id: String,
    pub turn_id: String,
    pub state: String,
    pub effect_state: String,
    pub cancel_requested: bool,
    pub failure: Option<String>,
    pub deliverable: Option<DeliverableView>,
    /// True only while the host reports the operation as queued.
    pub waiting: bool,
    /// True while the operation has not reached a terminal state.
    pub active: bool,
    pub terminal: bool,
    pub note: String,
    pub router_progress: Option<wind_runtime::facade::RouterProgressView>,
}

/// Why a run had to be resnapshotted. The three causes need different
/// messages, so they are reported separately instead of one opaque flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResyncCause {
    /// The host restarted: the old generation's events must not be folded in.
    HostGenerationChanged,
    /// The run was not open in this app instance.
    RunNotOpen,
    /// The host rejected the event tail and the run was reopened.
    SnapshotRejected,
}

impl ResyncCause {
    /// The user-facing text for this cause, kept beside the variant so the
    /// label and the note can never disagree.
    pub fn note(self) -> &'static str {
        match self {
            ResyncCause::HostGenerationChanged => {
                "host generation changed; the run was resnapshotted"
            }
            ResyncCause::RunNotOpen => "run was not open; it was opened from a fresh snapshot",
            ResyncCause::SnapshotRejected => "run required a resnapshot",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunPoll {
    pub task: TaskView,
    pub current_step: Option<String>,
    pub events: Vec<wind_desktop::EventRecord>,
    pub deliverable: Option<DeliverableView>,
    /// Tool calls and receipts observed for this run; `available` is false
    /// until a turn completes.
    pub tool_history: wind_desktop::ToolHistoryView,
    /// Per-run tool/model usage. Explicitly `unknown` when the control API
    /// exposes no usage endpoint — never inferred from the event log.
    pub tool_usage: wind_desktop::ToolUsageView,
    /// Worker task tree, budget reservations and wait reasons. `available` is
    /// false when the host has not exposed delegation data.
    pub worker_delegation: wind_desktop::DelegationView,
    /// True whenever `resync_cause` is set.
    pub resnapshot_required: bool,
    /// The distinct reason behind `resnapshot_required`; `None` when the run
    /// simply advanced.
    pub resync_cause: Option<ResyncCause>,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SettingsSnapshot {
    pub channel: String,
    pub badge: String,
    pub app_version: String,
    pub build_digest: String,
    pub workspace_root: Option<String>,
    pub budget_usd: f64,
    pub model: String,
    pub recording_profile: String,
    pub privacy_mode: PrivacyMode,
    pub config_revision: Option<String>,
    pub host: HostStatus,
    pub router: RouterStatus,
    pub tool_policy: serde_json::Value,
    pub grants: serde_json::Value,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DiagnosticBundle {
    pub app_version: String,
    pub build_digest: String,
    pub channel: String,
    pub generated_at: String,
    pub workspace_root: Option<String>,
    pub host: HostStatus,
    pub dependencies: DependencyReport,
    pub doctor: serde_json::Value,
    pub settings: serde_json::Value,
    pub host_log_tail: Vec<String>,
    pub redactions: u64,
    pub note: String,
}
