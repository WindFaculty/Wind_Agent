//! Workspace registry persistence port (P13).
//!
//! Exactly the repository operations `WorkspaceService` uses. Rows are owned
//! by [`crate::rows`]; the adapter maps them to SQL.

use crate::rows::{PrincipalRow, WorkspaceRow};
use wind_kernel::{PrincipalId, WorkspaceId};
use wind_platform::database::{ReadConn, StorageError, WriteTx};

pub trait WorkspaceStore: Send + Sync {
    fn upsert_principal(&self, tx: &WriteTx<'_>, row: &PrincipalRow) -> Result<(), StorageError>;

    fn find_workspace_by_root(
        &self,
        conn: &ReadConn<'_>,
        canonical_root: &str,
    ) -> Result<Option<WorkspaceRow>, StorageError>;

    fn insert_workspace(&self, tx: &WriteTx<'_>, row: &WorkspaceRow) -> Result<(), StorageError>;

    fn get_workspace(
        &self,
        conn: &ReadConn<'_>,
        workspace_id: &WorkspaceId,
    ) -> Result<Option<WorkspaceRow>, StorageError>;

    fn list_workspaces(
        &self,
        conn: &ReadConn<'_>,
        principal_id: &PrincipalId,
    ) -> Result<Vec<WorkspaceRow>, StorageError>;
}
