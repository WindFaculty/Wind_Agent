//! Core module boundary of the composition root (P12).
//!
//! `RuntimeCore` owns every wired capability handle exactly once. It is
//! `pub(crate)`: only the public facades (`agents`, `sessions`, `models`,
//! `tools`, `artifacts`) and the transitional legacy handle may borrow it, so
//! callers can never reach storage, providers or the gateway directly.

use crate::bootstrap::error::AppError;
use crate::composition::delegation_service::DelegationService;
use crate::composition::providers::ModelRuntime;
use crate::composition::tooling::Tooling;
use serde_json::{json, Map};
use std::path::Path;
use std::sync::Arc;
use wind_adapters::filesystem::ArtifactStore;
use wind_adapters::messaging::{CommandHandler, CommandRuntime, EventStore};
use wind_kernel::{CommandId, CorrelationId, PrincipalId, SessionId};
use wind_kernel::{ErrorCode, IdKind, IdSource, RuntimeError, WorkspaceId};
use wind_platform::configuration::ProviderConfig;
use wind_platform::database::{Storage, StorageError};
use wind_platform::messaging::EventBus;
use wind_protocol::{CommandEnvelope, CommandKind, CommandReceipt, Principal, PrincipalKindValue};
use wind_protocol::{IdempotencyKey, SchemaVersion};
use wind_session::{SessionService, SnapshotService};
use wind_workspace::{
    ResolvedWorkspace, ResolvedWorkspaceContext, WorkspaceContextOptions, WorkspaceError,
    WorkspaceService,
};

/// Command path shared by every facade that mutates durable state: build a
/// canonical envelope for the local principal, execute it, publish the
/// committed events after the transaction.
pub(crate) struct CommandDispatcher {
    runtime: CommandRuntime,
    handler: Arc<dyn CommandHandler>,
    bus: Arc<EventBus>,
    ids: Arc<dyn IdSource>,
    principal_id: PrincipalId,
    correlation_id: CorrelationId,
}

impl CommandDispatcher {
    pub(crate) fn new(
        runtime: CommandRuntime,
        handler: Arc<dyn CommandHandler>,
        bus: Arc<EventBus>,
        ids: Arc<dyn IdSource>,
        principal_id: PrincipalId,
        correlation_id: CorrelationId,
    ) -> Self {
        Self {
            runtime,
            handler,
            bus,
            ids,
            principal_id,
            correlation_id,
        }
    }

    /// Build a canonical command envelope for the local principal.
    pub(crate) fn build_command(
        &self,
        kind: CommandKind,
        payload: Map<String, serde_json::Value>,
        idempotency_key: Option<&str>,
    ) -> Result<CommandEnvelope, AppError> {
        let command_id = CommandId::new(self.ids.next_id(IdKind::Command))
            .map_err(|error| AppError::Internal(error.to_string()))?;
        let key = match idempotency_key {
            Some(value) => {
                IdempotencyKey::new(value).map_err(|error| AppError::Internal(error.to_string()))?
            }
            None => IdempotencyKey::new(format!("ik_{}", command_id.as_str()))
                .map_err(|error| AppError::Internal(error.to_string()))?,
        };
        Ok(CommandEnvelope {
            command_id,
            kind,
            schema_version: SchemaVersion::CURRENT,
            correlation_id: self.correlation_id.clone(),
            causation_id: None,
            idempotency_key: key,
            expected_version: None,
            principal: Principal {
                principal_id: self.principal_id.clone(),
                kind: PrincipalKindValue::LocalUser,
            },
            payload,
        })
    }

    /// Execute a command and publish committed events after the transaction.
    pub(crate) fn execute(&self, envelope: &CommandEnvelope) -> Result<CommandReceipt, AppError> {
        let execution = self
            .runtime
            .execute(envelope, Arc::clone(&self.handler))
            .map_err(AppError::Rejected)?;
        if !execution.events.is_empty() {
            self.bus.publish(&execution.events);
        }
        Ok(execution.receipt)
    }
}

/// The wired composition root internals. Fields are crate-visible only; the
/// facades expose typed operations, never the handles themselves.
pub(crate) struct RuntimeCore {
    pub(crate) storage: Arc<Storage>,
    pub(crate) bus: Arc<EventBus>,
    pub(crate) events: EventStore,
    pub(crate) principal_id: PrincipalId,
    pub(crate) correlation_id: CorrelationId,
    pub(crate) workspace: WorkspaceService,
    pub(crate) sessions: SessionService,
    pub(crate) snapshots: SnapshotService,
    pub(crate) artifacts: ArtifactStore,
    pub(crate) model: ModelRuntime,
    pub(crate) tooling: Tooling,
    pub(crate) providers: ProviderConfig,
    pub(crate) commands: CommandDispatcher,
    /// Sub-agent delegation: startup recovery already ran, live runtimes are
    /// registered here, and the driver loop pumps them. `Arc` because the driver
    /// thread and the facade both hold it and neither owns the other.
    pub(crate) delegation: Arc<DelegationService>,
}

impl RuntimeCore {
    /// Register or resolve the workspace for a canonical root path.
    ///
    /// A path that cannot be canonicalized is `WORKSPACE_UNRESOLVED`, not an
    /// internal error: no task may ever fall back to another root.
    pub(crate) fn ensure_workspace(&self, root: &Path) -> Result<ResolvedWorkspace, AppError> {
        let resolved = self
            .workspace
            .ensure_workspace(&self.principal_id, root)
            .map_err(|error| match error {
                WorkspaceError::InvalidRoot(reason) => self.workspace_unresolved(format!(
                    "workspace root {} could not be resolved: {reason}",
                    root.display()
                )),
                other => AppError::Workspace(other),
            })?;
        // The storage root itself must live under the configured runtime root;
        // a workspace never overrides storage authority.
        if resolved.canonical_root.is_empty() {
            return Err(AppError::Internal(
                "resolved workspace root must not be empty".to_string(),
            ));
        }
        Ok(resolved)
    }

    /// P02: resolve a workspace by its durable identity and canonicalize it
    /// again. A missing registry row, a root that no longer exists, or a root
    /// that resolves to a different identity is a typed
    /// `WORKSPACE_UNRESOLVED` failure — never a fallback root.
    pub(crate) fn resolve_workspace(
        &self,
        workspace_id: &WorkspaceId,
    ) -> Result<ResolvedWorkspace, AppError> {
        let resolved = self
            .workspace
            .resolve(&self.principal_id, workspace_id)
            .map_err(|error| match error {
                WorkspaceError::Storage(StorageError::NotFound { .. }) => self
                    .workspace_unresolved(format!(
                        "workspace {workspace_id} is not registered in durable state"
                    )),
                other => AppError::Workspace(other),
            })?;
        let canonical = std::fs::canonicalize(&resolved.canonical_root).map_err(|error| {
            self.workspace_unresolved(format!(
                "workspace {workspace_id} root {} is no longer resolvable: {error}",
                resolved.canonical_root
            ))
        })?;
        if !canonical.is_dir() {
            return Err(self.workspace_unresolved(format!(
                "workspace {workspace_id} root {} is not a directory",
                resolved.canonical_root
            )));
        }
        if canonical != Path::new(&resolved.canonical_root) {
            return Err(self.workspace_unresolved(format!(
                "workspace {workspace_id} root now resolves to {} instead of {}",
                canonical.display(),
                resolved.canonical_root
            )));
        }
        Ok(resolved)
    }

    fn workspace_unresolved(&self, message: String) -> AppError {
        AppError::Rejected(RuntimeError::new(
            ErrorCode::WorkspaceUnresolved,
            message,
            self.correlation_id.as_str(),
        ))
    }

    /// Resolve the immutable execution scope for a workspace root.
    pub(crate) fn resolve_workspace_context(
        &self,
        root: &Path,
    ) -> Result<ResolvedWorkspaceContext, AppError> {
        let resolved = self.ensure_workspace(root)?;
        let capabilities = self.tooling.config.capabilities.iter().cloned();
        wind_workspace::authority::resolve_context(
            &resolved,
            WorkspaceContextOptions::default().with_capabilities(capabilities),
            1,
        )
        .map_err(|error| AppError::Internal(error.to_string()))
    }
}

/// Canonical JSON payload map helper for command payloads.
pub(crate) fn map<const N: usize>(
    entries: [(&str, serde_json::Value); N],
) -> Map<String, serde_json::Value> {
    let mut map = Map::new();
    for (key, value) in entries {
        map.insert(key.to_string(), value);
    }
    map
}

/// Session-id payload used by lifecycle commands.
pub(crate) fn session_payload(session_id: &SessionId) -> Map<String, serde_json::Value> {
    map([("session_id", json!(session_id.as_str()))])
}
