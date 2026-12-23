//! Connection, host health, blobs and the overview page.

use windagent_api_macros::dto;

use crate::value::{ApprovalId, BlobId, Empty, RunId, SafeU64, SessionId, WorkspaceId};

crate::methods! {
    group A;
    /// First call on every connection. Tells which methods this host can serve.
    query "system.handshake" SystemHandshake(HandshakeParams) -> HandshakeResult, v3 ["initialize"];
    /// Cheap liveness check.
    query "system.health" SystemHealth(Empty) -> Empty, v3 ["health"];
    /// State of the host and its services.
    query "system.status" SystemStatus(Empty) -> SystemStatusResult, v3 ["host/status"];
    /// Finishes running commits, then stops the host.
    command "system.shutdown" SystemShutdown(Empty) -> Empty, v3 ["shutdown"];
    /// Everything the home page needs in one call.
    query "overview.get" OverviewGet(OverviewGetParams) -> OverviewGetResult, v3 ["manager/summary"];
    /// Reads part of a large content.
    query "blob.read" BlobRead(BlobReadParams) -> BlobReadResult, v3 ["blob/read"];
}

crate::topics! {
    /// State of the host and its services, and notices for the user.
    single "system" SystemTopic => SystemEvent;
}

#[dto]
pub struct ClientInfo {
    pub name: String,
    pub version: String,
}

#[dto]
pub struct HandshakeParams {
    /// Always 4 for this contract.
    pub api_version: u32,
    pub client: ClientInfo,
}

#[dto]
pub struct HandshakeResult {
    pub api_version: u32,
    /// Changes with every build; a new value means generated code may be stale.
    pub build_id: String,
    pub host_version: String,
    /// Methods this host serves now. Hide what is not listed.
    pub methods: Vec<String>,
    pub max_frame_bytes: SafeU64,
    pub services: Vec<ServiceStatus>,
}

#[dto]
pub enum ServiceName {
    Vm,
    Code,
    Desktop,
    Gateway,
}

#[dto]
pub enum ServiceState {
    Starting,
    Ready,
    Restarting,
    Failed,
    /// Not installed, or switched off in the settings.
    Disabled,
}

#[dto]
pub struct ServiceStatus {
    pub name: ServiceName,
    pub state: ServiceState,
    /// Why the service is not ready, in Vietnamese.
    pub reason: Option<String>,
}

#[dto]
pub enum HostPhase {
    /// Rolling back or finishing work left by a previous run.
    Recovering,
    Indexing,
    Ready,
    ShuttingDown,
}

#[dto]
pub struct SystemStatusResult {
    pub phase: HostPhase,
    /// Set while recovering or indexing.
    pub progress: Option<Progress>,
    pub host_version: String,
    pub services: Vec<ServiceStatus>,
}

#[dto]
pub struct Progress {
    pub done: SafeU64,
    /// Omitted while the total is unknown.
    pub total: Option<SafeU64>,
    /// What is being done, in Vietnamese.
    pub label: Option<String>,
}

#[dto]
pub struct OverviewGetParams {
    /// Limits the overview to one workspace.
    pub workspace_id: Option<WorkspaceId>,
}

#[dto]
pub struct OverviewGetResult {
    pub running_sessions: Vec<SessionId>,
    pub running_runs: Vec<RunId>,
    pub pending_approvals: Vec<ApprovalId>,
    pub open_attention: SafeU64,
    /// Decimal string in US dollars, such as `"0.42"`.
    pub cost_today_usd: String,
}

#[dto]
pub struct BlobReadParams {
    pub blob_id: BlobId,
    pub offset: Option<SafeU64>,
    pub max_bytes: Option<SafeU64>,
}

#[dto]
pub enum BlobEncoding {
    Utf8,
    Base64,
}

#[dto]
pub struct BlobReadResult {
    pub encoding: BlobEncoding,
    pub data: String,
    pub total_bytes: SafeU64,
    /// Omitted at the end.
    pub next_offset: Option<SafeU64>,
    pub media_type: Option<String>,
}

#[dto]
pub enum NoticeLevel {
    Info,
    Warning,
    Error,
}

#[dto(tag = "type", content = "data")]
pub enum SystemEvent {
    #[serde(rename = "status.changed")]
    StatusChanged(SystemStatusResult),
    #[serde(rename = "service.changed")]
    ServiceChanged(ServiceStatus),
    #[serde(rename = "notice")]
    Notice { level: NoticeLevel, message: String },
}
