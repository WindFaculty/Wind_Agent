//! What a run starts from.

use windagent_session_api::SessionMode;
use windagent_types::{ModelRef, RunId, ScheduleId, WorkspaceId};

use crate::RunIsolation;

/// A run to put in the queue: a copy of its schedule at that moment, so later
/// edits of the schedule do not change it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRun {
    pub id: RunId,
    pub schedule_id: ScheduleId,
    pub workspace_id: WorkspaceId,
    pub due_at_ms: i64,
    /// At least one occurrence before this one was missed.
    pub catch_up: bool,
    pub queue_order_at_ms: i64,
    pub prompt: String,
    pub model_ref: Option<ModelRef>,
    pub mode: SessionMode,
    pub isolation: RunIsolation,
    pub delegate_agents: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub per_run_max_turns: Option<u64>,
    pub per_run_max_tokens: Option<u64>,
    pub per_run_timeout_secs: Option<u64>,
}
