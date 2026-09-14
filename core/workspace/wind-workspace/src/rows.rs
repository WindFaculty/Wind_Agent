//! Workspace persistence rows owned by the workspace capability (P13).
//!
//! Moved from `wind-adapters::persistence`: `WorkspaceService` and the
//! composition root return these records, so the capability owns their shape.
//! The adapter keeps the SQL mapping under
//! [`crate::ports::WorkspaceStore`].

use wind_kernel::{PrincipalId, Timestamp, WorkspaceId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrincipalRow {
    pub principal_id: PrincipalId,
    pub kind: String,
    pub display_name: Option<String>,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceRow {
    pub workspace_id: WorkspaceId,
    pub principal_id: PrincipalId,
    pub canonical_root: String,
    pub created_at: Timestamp,
    pub archived_at: Option<Timestamp>,
}
