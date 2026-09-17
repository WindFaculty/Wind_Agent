//! Adapters between capability ports and the concrete services wired by the
//! composition root:
//!
//! * [`AgentWorkspace`] — opaque workspace handle handed to the agent ports;
//! * [`SpillAdapter`] — large tool output spill to the artifact store;
//! * [`DispatchAdapter`] — agent tool port over the single tool pipeline.

use std::any::Any;
use std::sync::Arc;
use wind_adapters::filesystem::{ArtifactStore, WriteRequest};
use wind_adapters::messaging::EventStore;
use wind_adapters::tools::{
    DispatchOutcome, DispatchRequest, OutputSpill, ToolError, ToolPipeline,
};
use wind_agent::{ToolDispatch, ToolDispatchOutcome, WorkspaceContext};
use wind_kernel::{
    ArtifactId, CorrelationId, ErrorCode, OperationId, RuntimeError, SessionId, WorkspaceId,
};
use wind_kernel::{Clock, IdSource};
use wind_model::domain::CancelToken;
use wind_platform::messaging::EventBus;
use wind_tooling::domain::{CanonicalToolCall, SideEffectClass, ToolOperation};
use wind_workspace::ResolvedWorkspaceContext;

/// Opaque wrapper the agent forwards to the tool/verifier ports.
pub struct AgentWorkspace {
    inner: ResolvedWorkspaceContext,
}

impl AgentWorkspace {
    pub fn new(inner: ResolvedWorkspaceContext) -> Self {
        Self { inner }
    }

    /// Recover the concrete context from the opaque port handle.
    pub fn resolve(workspace: &dyn WorkspaceContext) -> Option<&ResolvedWorkspaceContext> {
        workspace
            .as_any()
            .downcast_ref::<AgentWorkspace>()
            .map(|workspace| &workspace.inner)
    }
}

impl WorkspaceContext for AgentWorkspace {
    fn workspace_id(&self) -> &WorkspaceId {
        &self.inner.workspace_id
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Spills large tool output to the artifact store.
pub struct SpillAdapter {
    pub(crate) storage: Arc<wind_platform::database::Storage>,
    pub(crate) ids: Arc<dyn IdSource>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) events: EventStore,
    pub(crate) bus: Arc<EventBus>,
    pub(crate) grace: std::time::Duration,
    /// WA01 B07: free-space floor for output spill, shared with the artifact
    /// facade through `storage.min_free_bytes`.
    pub(crate) min_free_bytes: u64,
}

impl OutputSpill for SpillAdapter {
    fn spill(
        &self,
        operation: &ToolOperation,
        attempt_id: &str,
        kind: &str,
        bytes: Vec<u8>,
    ) -> Result<ArtifactId, ToolError> {
        let correlation = CorrelationId::new("corr_tool_spill")
            .map_err(|error| ToolError::Invariant(error.to_string()))?;
        let store = ArtifactStore::new(
            Arc::clone(&self.storage),
            Arc::clone(&self.ids),
            Arc::clone(&self.clock),
            self.events.clone(),
            Arc::clone(&self.bus),
            self.grace,
        )
        .with_min_free_bytes(self.min_free_bytes);
        let view = store
            .write(WriteRequest {
                session_id: operation.session_id.clone(),
                turn_id: operation.turn_id.clone(),
                kind: kind.to_string(),
                mime_type: None,
                provenance: Some(format!(
                    "operation:{}:attempt:{}",
                    operation.operation_id, attempt_id
                )),
                correlation_id: correlation,
                bytes,
            })
            .map_err(|error| {
                if error.is_insufficient_space() {
                    ToolError::InsufficientStorage(error.to_string())
                } else {
                    ToolError::Io(error.to_string())
                }
            })?;
        Ok(view.artifact_id)
    }
}

/// Adapter from the agent loop port to the tool pipeline.
pub struct DispatchAdapter {
    pipeline: Arc<ToolPipeline>,
}

impl DispatchAdapter {
    pub fn new(pipeline: Arc<ToolPipeline>) -> Self {
        Self { pipeline }
    }

    pub fn pipeline(&self) -> &Arc<ToolPipeline> {
        &self.pipeline
    }
}

impl ToolDispatch for DispatchAdapter {
    fn tool_schemas(&self) -> Vec<wind_model::domain::ToolSchema> {
        self.pipeline.tool_schemas()
    }

    fn tool_effect_class(&self, tool_name: &str) -> Option<(SideEffectClass, bool)> {
        self.pipeline.registry().resolve(tool_name).map(|tool| {
            let definition = tool.definition();
            (definition.side_effect_class, definition.spawns_process)
        })
    }

    fn dispatch_call(
        &self,
        call: &CanonicalToolCall,
        session_id: &SessionId,
        workspace: &dyn WorkspaceContext,
        cancel: &CancelToken,
    ) -> Result<ToolDispatchOutcome, RuntimeError> {
        let workspace = AgentWorkspace::resolve(workspace).ok_or_else(workspace_handle_error)?;
        let request = DispatchRequest {
            tool_call: call.clone(),
            session_id: session_id.clone(),
            workspace: workspace.clone(),
        };
        match self.pipeline.dispatch(&request, cancel) {
            Ok(DispatchOutcome::Completed(result)) => Ok(ToolDispatchOutcome::Completed(result)),
            Ok(DispatchOutcome::WaitingApproval {
                operation_id,
                approval_id,
            }) => Ok(ToolDispatchOutcome::WaitingApproval {
                operation_id,
                approval_id,
            }),
            Err(error) => Err(error.to_runtime_error("corr_tool_dispatch")),
        }
    }

    fn resume_operation(
        &self,
        operation_id: &OperationId,
        workspace: &dyn WorkspaceContext,
        cancel: &CancelToken,
    ) -> Result<ToolDispatchOutcome, RuntimeError> {
        let workspace = AgentWorkspace::resolve(workspace).ok_or_else(workspace_handle_error)?;
        match self
            .pipeline
            .resume_after_approval(operation_id, workspace, cancel)
        {
            Ok(DispatchOutcome::Completed(result)) => Ok(ToolDispatchOutcome::Completed(result)),
            Ok(DispatchOutcome::WaitingApproval {
                operation_id,
                approval_id,
            }) => Ok(ToolDispatchOutcome::WaitingApproval {
                operation_id,
                approval_id,
            }),
            Err(error) => Err(error.to_runtime_error("corr_tool_dispatch")),
        }
    }
}

fn workspace_handle_error() -> RuntimeError {
    RuntimeError::new(
        ErrorCode::Internal,
        "agent workspace handle is not a resolved workspace context",
        "corr_tool_dispatch",
    )
}
