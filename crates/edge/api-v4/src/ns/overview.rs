//! The few numbers that are visible on every page.

use windagent_api_macros::dto;

use crate::value::{OrchestrationRunId, SafeU64, SessionId, VmId, Watermark, WorkspaceId};

crate::methods! {
    group A;
    /// Snapshot for the status bar. Changes arrive on topic `overview`.
    query "overview.get" OverviewGet(OverviewGetParams) -> OverviewGetResult, v3 ["manager/summary"];
}

crate::topics! {
    /// The overview, sent whole and at most once a second.
    single "overview" OverviewTopic => OverviewEvent;
}

#[dto]
pub struct OverviewGetParams {}

#[dto]
pub struct OverviewGetResult {
    pub overview: Overview,
    pub watermark: Watermark,
}

#[dto]
pub struct Overview {
    /// Sessions with a turn that is queued or running.
    pub running_sessions: Vec<SessionId>,
    pub pending_approvals: u32,
    pub unread_notifications: u32,
    /// Work that has been handed to workers and is not finished.
    pub orchestrations: Vec<OrchestrationOverview>,
    /// Machines that are switched on, the user's own computer first.
    pub machines: Vec<MachineLoad>,
    pub providers_enabled: u32,
    pub providers_healthy: u32,
    /// Since midnight local time.
    pub tokens_today: SafeU64,
    /// Decimal string in US dollars, such as `"0.42"`.
    pub cost_today_usd: String,
}

#[dto]
pub struct OrchestrationOverview {
    pub orchestration_run_id: OrchestrationRunId,
    pub session_id: SessionId,
    pub workspace_id: WorkspaceId,
    pub title: String,
    /// From 0 to 1.
    pub progress: Option<f64>,
    pub workers_running: u32,
    /// Waiting for an answer of the user.
    pub workers_waiting: u32,
    pub workers_queued: u32,
}

#[dto]
pub struct MachineLoad {
    /// Omitted for the user's own computer.
    pub vm_id: Option<VmId>,
    pub name: String,
    /// Share of all cores, from 0 to 1.
    pub cpu_ratio: f64,
    pub memory_used_mib: SafeU64,
    pub memory_total_mib: SafeU64,
}

#[dto(tag = "type", content = "data")]
pub enum OverviewEvent {
    #[serde(rename = "overview.updated")]
    Updated(Overview),
}
