//! Approval persistence port (P13).
//!
//! Exactly the repository operations the approval runtime uses. Rows are owned
//! by [`crate::approval::rows`]; the adapter maps them to SQL and keeps the
//! compare-and-set semantics atomic.

use crate::approval::rows::{ApprovalDecisionRow, ApprovalRequestRow};
use crate::approval::state::ApprovalState;
use wind_kernel::{OperationId, Timestamp};
use wind_platform::database::{ReadConn, StorageError, WriteTx};
use wind_tooling::ToolOperationState;

pub trait ApprovalStore: Send + Sync {
    fn latest_request_for_operation(
        &self,
        conn: &ReadConn<'_>,
        operation_id: &OperationId,
    ) -> Result<Option<ApprovalRequestRow>, StorageError>;

    fn insert_request(
        &self,
        tx: &WriteTx<'_>,
        row: &ApprovalRequestRow,
    ) -> Result<(), StorageError>;

    /// Atomic compare-and-set; returns whether this call won the transition.
    fn transition_request(
        &self,
        tx: &WriteTx<'_>,
        approval_id: &str,
        from: ApprovalState,
        to: ApprovalState,
        at: Timestamp,
    ) -> Result<bool, StorageError>;

    fn expire_due_requests(
        &self,
        tx: &WriteTx<'_>,
        now: Timestamp,
    ) -> Result<Vec<String>, StorageError>;

    fn list_pending_requests(
        &self,
        conn: &ReadConn<'_>,
    ) -> Result<Vec<ApprovalRequestRow>, StorageError>;

    fn get_request(
        &self,
        conn: &ReadConn<'_>,
        approval_id: &str,
    ) -> Result<Option<ApprovalRequestRow>, StorageError>;

    fn insert_decision(
        &self,
        tx: &WriteTx<'_>,
        row: &ApprovalDecisionRow,
    ) -> Result<(), StorageError>;

    fn decision_for_approval(
        &self,
        conn: &ReadConn<'_>,
        approval_id: &str,
    ) -> Result<Option<ApprovalDecisionRow>, StorageError>;

    /// Atomically mark a decision consumed; returns whether this call won.
    fn consume_decision(
        &self,
        tx: &WriteTx<'_>,
        approval_id: &str,
        at: Timestamp,
    ) -> Result<bool, StorageError>;

    /// Atomic tool-operation transition paired with a denied decision.
    fn transition_tool_operation(
        &self,
        tx: &WriteTx<'_>,
        operation_id: &OperationId,
        from: ToolOperationState,
        to: ToolOperationState,
        at: Timestamp,
    ) -> Result<bool, StorageError>;
}
