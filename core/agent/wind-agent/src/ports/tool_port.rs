//! Tool interaction port.
//!
//! The agent never executes a tool itself: every call, including the synthetic
//! calls deterministic verification makes, goes through this port. The
//! workspace is an opaque handle owned by the composition root.

use std::any::Any;

use wind_contracts::dto::{CanonicalToolCall, ToolResult, ToolSchema};
use wind_contracts::model::CancelToken;
use wind_contracts::tool::SideEffectClass;
use wind_domain::{OperationId, RuntimeError, SessionId, WorkspaceId};

/// Opaque, immutable execution scope. The composition root supplies the
/// concrete value; the agent only forwards it and reads the workspace id.
pub trait WorkspaceContext: Send + Sync {
    fn workspace_id(&self) -> &WorkspaceId;

    /// Downcast support for the concrete adapter that owns the value.
    fn as_any(&self) -> &dyn Any;
}

/// Port implemented by the composition root: dispatch through the single tool
/// pipeline. The agent cannot call a tool any other way.
pub trait ToolDispatch: Send + Sync {
    fn tool_schemas(&self) -> Vec<ToolSchema>;

    /// Side-effect classification of a tool, used for completion semantics.
    /// Returns `(side_effect_class, spawns_process)`. `None` means the
    /// dispatcher cannot classify the tool; the loop then treats any dispatch
    /// as effectful and requires deterministic verification.
    fn tool_effect_class(&self, _tool_name: &str) -> Option<(SideEffectClass, bool)> {
        None
    }

    fn dispatch_call(
        &self,
        call: &CanonicalToolCall,
        session_id: &SessionId,
        workspace: &dyn WorkspaceContext,
        cancel: &CancelToken,
    ) -> Result<ToolDispatchOutcome, RuntimeError>;

    /// Resume an operation that was waiting for approval.
    fn resume_operation(
        &self,
        operation_id: &OperationId,
        workspace: &dyn WorkspaceContext,
        cancel: &CancelToken,
    ) -> Result<ToolDispatchOutcome, RuntimeError>;
}

/// Terminal or suspended outcome of one dispatch.
#[derive(Debug, Clone)]
pub enum ToolDispatchOutcome {
    Completed(ToolResult),
    WaitingApproval {
        operation_id: OperationId,
        approval_id: String,
    },
}
