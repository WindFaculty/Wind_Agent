//! `WindRuntime`: the durable composition root (G02-04..G02-12, P12).
//!
//! Startup order: configuration → workspace resolved → storage ownership →
//! open/migrate/integrity → recovery → READY. Clients (CLI today, daemon/TUI/
//! desktop later) enter through the public facades:
//!
//! ```text
//! WindRuntime { agents, sessions, models, tools, artifacts }
//! ```
//!
//! They never receive storage, repository, provider or gateway handles.

use crate::bootstrap::app::{App, AppDependencies, AppOptions, LoggingMode};
use crate::bootstrap::error::AppError;
use crate::bootstrap::id_source::SystemIdSource;
use crate::composition::chat_commands::ChatCommandHandler;
use crate::composition::core_modules::{CommandDispatcher, RuntimeCore};
use crate::composition::delegation_service::DelegationService;
use crate::composition::health::RuntimeHealth;
use crate::composition::integrations::IntegrationRuntime;
use crate::composition::providers::{resolve_router_endpoint, ModelRuntime, RouterSettings};
use crate::composition::recovery::{classify_held_turns, RecoveryCoordinator, RecoverySummary};
use crate::composition::repositories;
use crate::composition::session_commands::SessionCommandHandler;
use crate::composition::tooling::{load_policy_config, Tooling};
use crate::facade::{AgentFacade, ArtifactFacade, ModelFacade, SessionFacade, ToolFacade};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use wind_adapters::agent::planner::IntelligencePlanner;
use wind_adapters::intelligence::index::WorkspaceIntelligence;
use wind_adapters::messaging::CommandRuntime;
use wind_adapters::messaging::EventStore;
use wind_adapters::persistence::{SqliteSessionStore, SqliteWorkspaceStore};
use wind_kernel::{Clock, IdSource, SystemClock};
use wind_kernel::{CorrelationId, PrincipalId};
use wind_platform::configuration::{load_providers, ProviderConfig, ProviderLoadOptions};
use wind_platform::messaging::EventBus;
use wind_security::{default_registry, CapabilityBroker, FilePolicy};
use wind_workspace::{local_principal_id, WorkspaceService};

/// Options for opening the durable runtime.
pub struct RuntimeOptions {
    pub workspace_root: PathBuf,
    pub profile: Option<String>,
    pub correlation_id: Option<CorrelationId>,
    pub env: Option<BTreeMap<String, String>>,
    /// Tests inject the deterministic principal; production resolves the host.
    pub principal_id: Option<PrincipalId>,
    pub id_source: Option<Arc<dyn IdSource>>,
    pub clock: Option<Arc<dyn Clock>>,
    /// Artifact orphan grace interval (tests use zero to exercise cleanup).
    pub artifact_grace: Option<Duration>,
    pub logging_mode: LoggingMode,
    /// Tests inject provider/gateway/agent configuration instead of files.
    pub provider_config: Option<ProviderConfig>,
    /// P20.5: verification mode override (tests); production reads
    /// `config/tools.toml`.
    pub verification_mode: Option<wind_agent::VerificationMode>,
    /// P20.4: verification planner override (tests); production uses the
    /// code-intelligence planner.
    pub verification_targets: Option<Arc<dyn wind_agent::VerificationTargetPort>>,
    /// P21.2: mutation gate override (tests); production uses the
    /// code-intelligence planner when `mutation_gate = "auto"`.
    pub mutation_gate: Option<Arc<dyn wind_agent::MutationGatePort>>,
    /// ADR-017 Phase 6: standalone router service base URL. When unset the
    /// process environment is consulted (`WIND_ROUTER_URL` / `WIND_ROUTER_ADDR`).
    pub router_url: Option<String>,
    /// ADR-017 Phase 6: local router auth token (`WIND_ROUTER_TOKEN`).
    pub router_token: Option<String>,
    /// ADR-017 Phase 6: secret-free progress observer attached to the router
    /// client (CLI renderer, diagnostics).
    pub router_progress: Option<Arc<dyn wind_router::RouterProgressSink>>,
    /// Path of the standalone router's SQLite DB (`WIND_ROUTER_DB`). Router
    /// telemetry reads its `provider_health.db` / `router_attempts` read-only;
    /// the router process itself owns writes.
    pub router_db: Option<PathBuf>,
    /// P03: integration plugin deployment override (tests); production reads
    /// `config/integrations.toml`, falling back to the packaged plugin.
    pub integrations: Option<crate::composition::IntegrationsConfig>,
}

impl RuntimeOptions {
    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            profile: None,
            correlation_id: None,
            env: None,
            principal_id: None,
            id_source: None,
            clock: None,
            artifact_grace: None,
            logging_mode: LoggingMode::External,
            provider_config: None,
            verification_mode: None,
            verification_targets: None,
            mutation_gate: None,
            router_url: None,
            router_token: None,
            router_progress: None,
            router_db: None,
            integrations: None,
        }
    }
}

/// The durable runtime: storage, session/event/artifact services, the command
/// runtime and the model/agent/tool composition, all sharing one authoritative
/// storage root. Public access is facade-only.
pub struct WindRuntime {
    pub agents: AgentFacade,
    pub sessions: SessionFacade,
    pub models: ModelFacade,
    pub tools: ToolFacade,
    pub artifacts: ArtifactFacade,
    /// P03: production integration dispatch (plugin processes, durable gate).
    pub integrations: IntegrationRuntime,
    pub(crate) core: Arc<RuntimeCore>,
    app: App,
    recovery: RecoverySummary,
    interrupted_requests: u64,
    /// Router sidecar DB path for read-only telemetry, when known.
    router_db: Option<PathBuf>,
    /// P02: sticky degraded state written by recovery/worker failures.
    pub(crate) health: Arc<RuntimeHealth>,
}

impl WindRuntime {
    /// Bootstrap configuration, open storage, run recovery and become READY.
    pub fn open(options: RuntimeOptions) -> Result<Self, AppError> {
        let clock: Arc<dyn Clock> = options
            .clock
            .clone()
            .unwrap_or_else(|| Arc::new(SystemClock));
        let ids: Arc<dyn IdSource> = options
            .id_source
            .clone()
            .unwrap_or_else(|| Arc::new(SystemIdSource::new()));
        let principal_id = options
            .principal_id
            .clone()
            .unwrap_or_else(local_principal_id);

        let mut app_options = AppOptions::new(options.workspace_root.clone());
        app_options.profile = options.profile.clone();
        app_options.correlation_id = options.correlation_id.clone();
        app_options.env = options.env.clone();
        let dependencies = AppDependencies {
            clock: Some(Arc::clone(&clock)),
        };
        let app = App::bootstrap_with(app_options, dependencies, options.logging_mode)?;
        let correlation_id = app.correlation_id().clone();
        let config = app.config().clone();

        // Storage root is derived from the *resolved* workspace configuration.
        let storage = repositories::open_storage(&config)?;

        let bus = Arc::new(EventBus::new());
        let events = EventStore::new(Arc::clone(&storage), Arc::clone(&ids), Arc::clone(&clock));
        let workspace = WorkspaceService::new(
            Arc::clone(&storage),
            Arc::clone(&ids),
            Arc::clone(&clock),
            Arc::new(SqliteWorkspaceStore),
        );
        let sessions = wind_session::SessionService::new(
            Arc::clone(&storage),
            Arc::clone(&ids),
            Arc::clone(&clock),
            Arc::new(events.clone()),
            Arc::new(SqliteSessionStore),
        );
        let snapshots = wind_session::SnapshotService::new(
            Arc::clone(&storage),
            Arc::clone(&ids),
            Arc::clone(&clock),
            Arc::new(events.clone()),
            Arc::new(SqliteSessionStore),
        );
        let artifacts = wind_adapters::filesystem::ArtifactStore::new(
            Arc::clone(&storage),
            Arc::clone(&ids),
            Arc::clone(&clock),
            events.clone(),
            Arc::clone(&bus),
            options.artifact_grace.unwrap_or(Duration::from_secs(300)),
        )
        .with_min_free_bytes(config.storage.min_free_bytes);

        // G03 model runtime: provider configuration -> catalog/adapters/secrets
        // -> gateway -> direct-strategy agent runtime.
        let env_map = options
            .env
            .clone()
            .unwrap_or_else(|| std::env::vars().collect());
        // Router telemetry reads the sidecar's DB read-only (provider health,
        // physical attempts). The desktop shell exports `WIND_ROUTER_DB` to
        // both the router and this host process (`apps/desktop-app/src/core/host.rs`).
        let router_db = options
            .router_db
            .clone()
            .or_else(|| env_map.get("WIND_ROUTER_DB").map(PathBuf::from));
        let providers = match options.provider_config.clone() {
            Some(providers) => providers,
            None => load_providers(&ProviderLoadOptions {
                workspace_root: options.workspace_root.clone(),
                profile: config.profile.clone(),
                env: env_map.clone(),
            })?,
        };
        // ADR-017 Phase 6: an explicit router URL wins over the environment
        // (`WIND_ROUTER_URL`, else `WIND_ROUTER_ADDR` expanded to a base URL).
        // When resolved, the composition root injects `RouterModelPort`.
        let router = {
            let env_endpoint = resolve_router_endpoint(&env_map);
            let base_url = options
                .router_url
                .clone()
                .or_else(|| env_endpoint.as_ref().map(|(url, _)| url.clone()));
            base_url.map(|base_url| RouterSettings {
                base_url,
                token: options
                    .router_token
                    .clone()
                    .or_else(|| env_endpoint.as_ref().and_then(|(_, token)| token.clone())),
                progress: options.router_progress.clone(),
            })
        };
        let audit_dir = options.workspace_root.join(".windagent").join("audit");
        let processes = Arc::new(wind_platform::process::ProcessManager::new(format!(
            "gen-{}-broker",
            std::process::id()
        )));
        let broker = Arc::new(
            CapabilityBroker::with_persistence(
                FilePolicy::for_workspace(&options.workspace_root),
                default_registry(&options.workspace_root),
                // The provider allowlist comes from `config/policy.toml`
                // (`[network] provider_domains`), not a code constant: an
                // operator-chosen endpoint must be trustable by configuration.
                // An absent file keeps the built-in default.
                load_policy_config(&options.workspace_root)?.network,
                &audit_dir,
            )
            .map_err(|error| {
                AppError::Internal(format!(
                    "capability broker rejected the audit chain: {error}"
                ))
            })?
            .with_process_manager(Arc::clone(&processes)),
        );

        // P21: one code-intelligence index for the whole composition (tools,
        // verification planner, context planner and mutation gate). A
        // workspace that cannot host an index keeps the pre-P21 behavior.
        let intelligence = match WorkspaceIntelligence::open(&options.workspace_root) {
            Ok(intelligence) => {
                let intelligence = Arc::new(intelligence);
                // P31: a persisted index is reused verbatim at startup. The
                // full workspace scan + per-file hashing only runs when the
                // index is empty (first run, corrupt store, or version bump);
                // mutations refresh it on demand inside the tool loop.
                if intelligence.is_empty() {
                    if let Err(error) = intelligence.refresh() {
                        tracing::warn!(
                            component = "wind-runtime",
                            event = "intelligence.refresh_failed",
                            error = %error,
                            "code intelligence index could not be refreshed at startup"
                        );
                    }
                }
                Some(intelligence)
            }
            Err(error) => {
                tracing::warn!(
                    component = "wind-runtime",
                    event = "intelligence.open_failed",
                    error = %error,
                    "code intelligence index is unavailable; intelligence features are disabled"
                );
                None
            }
        };
        let planner = match &intelligence {
            Some(intelligence) => {
                match IntelligencePlanner::new(
                    Arc::clone(intelligence),
                    options.workspace_root.display().to_string(),
                ) {
                    Ok(planner) => Some(Arc::new(planner)),
                    Err(error) => {
                        tracing::warn!(
                            component = "wind-runtime",
                            event = "planner.unavailable",
                            error = %error,
                            "context planner is unavailable; context falls back to the P19 pack"
                        );
                        None
                    }
                }
            }
            None => None,
        };
        let model = ModelRuntime::build(
            Arc::clone(&storage),
            events.clone(),
            Arc::clone(&bus),
            Arc::clone(&ids),
            Arc::clone(&clock),
            providers.clone(),
            env_map.clone(),
            planner.clone(),
            router,
            Arc::clone(&broker),
            config.storage.model_attempt_retention_ms,
        )?;

        let recovery = RecoveryCoordinator::run(
            &storage,
            &sessions,
            &snapshots,
            &artifacts,
            &clock,
            &correlation_id,
        )?;

        // G03 recovery: never assume an in-flight provider request survived a
        // restart; reconcile them to INTERRUPTED with an honest event.
        let interrupt_report = model.agent().reconcile_interrupted(&correlation_id)?;

        // WA05/P03: integration plugins are real processes registered behind
        // the single execution gate. A missing backend is unavailable; no
        // fixture adapter is ever substituted. Interrupted operations are
        // reconciled from durable evidence inside `open`.
        //
        // Nothing here feeds the tool pipeline any more. Plugin descriptors used
        // to be handed to `Tooling::build` so the model could be told about
        // them, but the pipeline could not execute one - every call came back
        // `UnknownTool`. Plugin tools reach callers through
        // `IntegrationRuntime::dispatch` on the `integration_dispatch` control
        // method until a tool-loop bridge exists.
        let integrations = IntegrationRuntime::open_with(
            &options.workspace_root,
            Arc::clone(&storage),
            1,
            Arc::clone(&broker),
            options.integrations.clone(),
        )?;

        // G04 composition: one tool pipeline + coding loop over the same
        // storage/event/authority substrate.
        let tooling = Tooling::build(
            &options.workspace_root,
            Arc::clone(&broker),
            Arc::clone(&storage),
            events.clone(),
            Arc::clone(&bus),
            Arc::clone(&ids),
            Arc::clone(&clock),
            options.artifact_grace.unwrap_or(Duration::from_secs(300)),
            config.storage.min_free_bytes,
            Arc::clone(model.agent()),
            options.verification_mode,
            options.verification_targets.clone(),
            intelligence,
            planner,
            options.mutation_gate.clone(),
        )?;

        let tool_reconcile = tooling.reconcile()?;
        if tool_reconcile.unknown_operations > 0 || tool_reconcile.orphaned_processes > 0 {
            tracing::warn!(
                component = "wind-app",
                event = "tools.reconciled",
                unknown_operations = tool_reconcile.unknown_operations,
                orphaned_processes = tool_reconcile.orphaned_processes,
                "tool ledger reconciled after restart"
            );
        }

        // P02: one sticky health gate shared by the runtime, its background
        // workers and the integration reconciliation pass, so any of them can
        // surface a recovery/commit failure to the control-plane health view.
        let health = Arc::new(RuntimeHealth::default());

        // WA05/P03: integration plugins are real processes registered behind
        // the single execution gate. A missing backend is unavailable; no
        // fixture adapter is ever substituted. Interrupted operations are
        // reconciled from durable evidence inside `open`.
        if !integrations.capabilities().is_empty() {
            for capability in integrations.capabilities() {
                eprintln!(
                    "wind-runtime integration capability={} state={} detail={}",
                    capability.capability, capability.state, capability.detail
                );
            }
        }

        // WA01 B03: a held turn with an unresolved external effect cannot be
        // resumed; finalize it honestly instead of leaving a non-terminal turn
        // that blocks `session complete` forever. Resumable holds stay held.
        let turn_recovery = classify_held_turns(&storage, model.agent(), &correlation_id)?;
        if turn_recovery.failed_turns > 0 {
            tracing::warn!(
                component = "wind-app",
                event = "turns.reconciled",
                held_turns = turn_recovery.held_turns,
                resumable_turns = turn_recovery.resumable_turns,
                failed_turns = turn_recovery.failed_turns,
                "held turns with unresolved effects were finalized"
            );
        }

        // WA04: sub-agent delegation. Constructed here, after the storage,
        // tooling and model layers exist and BEFORE `RuntimeCore`, because its
        // constructor is the one place startup recovery may run: a
        // `DelegationRuntime` needs an `Arc<WindRuntime>`, and that only exists
        // after this function returns, so no worker can be live while recovery
        // requeues every leased task. A recovery failure degrades health rather
        // than taking the runtime down — see `DelegationService::open`.
        let delegation = Arc::new(DelegationService::open(
            Arc::clone(&storage),
            Arc::clone(&health),
        ));
        if let Some(reason) = delegation.recovery_error() {
            tracing::error!(
                component = "wind-app",
                event = "delegation.recovery_failed",
                reason = %reason,
                "delegation is unavailable in this process; chat, coding and control \
                 executions are unaffected"
            );
        }

        let commands = CommandRuntime::new(Arc::clone(&storage), Arc::clone(&clock));
        let session_handler =
            SessionCommandHandler::new(Arc::clone(&storage), sessions.clone(), workspace.clone());
        let handler: Arc<dyn wind_adapters::messaging::CommandHandler> =
            Arc::new(ChatCommandHandler::new(
                session_handler,
                Arc::clone(model.agent()),
                events.clone(),
                Arc::clone(&storage),
            ));
        let dispatcher = CommandDispatcher::new(
            commands,
            handler,
            Arc::clone(&bus),
            Arc::clone(&ids),
            principal_id.clone(),
            correlation_id.clone(),
        );

        tracing::info!(
            component = "wind-app",
            event = "runtime.ready",
            correlation_id = %correlation_id,
            schema_version = storage.schema_version() as u64,
            provider_instances = providers.instances.len() as u64,
            interrupted_requests = interrupt_report.interrupted_requests,
            "durable runtime ready"
        );

        let core = Arc::new(RuntimeCore {
            storage,
            bus,
            events,
            principal_id,
            correlation_id,
            workspace,
            sessions,
            snapshots,
            artifacts,
            model,
            tooling,
            providers,
            commands: dispatcher,
            delegation,
        });

        Ok(Self {
            agents: AgentFacade::new(Arc::clone(&core)),
            sessions: SessionFacade::new(Arc::clone(&core)),
            models: ModelFacade::new(Arc::clone(&core)),
            tools: ToolFacade::new(Arc::clone(&core)),
            artifacts: ArtifactFacade::new(Arc::clone(&core)),
            integrations,
            core,
            app,
            recovery,
            interrupted_requests: interrupt_report.interrupted_requests,
            router_db,
            health,
        })
    }

    /// Convenience constructor for CLI/tests that want defaults plus config.
    pub fn open_workspace(workspace_root: impl Into<PathBuf>) -> Result<Self, AppError> {
        let mut options = RuntimeOptions::new(workspace_root);
        options.logging_mode = LoggingMode::External;
        Self::open(options)
    }

    pub fn principal_id(&self) -> &PrincipalId {
        &self.core.principal_id
    }

    /// P03: the capability + policy + execution broker wired into this runtime.
    /// Callers reach the one authority for file/process/network effects here.
    pub fn broker(&self) -> Arc<wind_security::CapabilityBroker> {
        self.tools.broker()
    }

    /// Build a canonical command envelope for the local principal (protocol
    /// entry point; the facades call this internally).
    pub fn build_command(
        &self,
        kind: wind_protocol::CommandKind,
        payload: serde_json::Map<String, serde_json::Value>,
        idempotency_key: Option<&str>,
    ) -> Result<wind_protocol::CommandEnvelope, AppError> {
        self.core
            .commands
            .build_command(kind, payload, idempotency_key)
    }

    /// Execute a command envelope with scoped idempotency semantics.
    pub fn execute(
        &self,
        envelope: &wind_protocol::CommandEnvelope,
    ) -> Result<wind_protocol::CommandReceipt, AppError> {
        self.core.commands.execute(envelope)
    }

    pub fn correlation_id(&self) -> &CorrelationId {
        &self.core.correlation_id
    }

    pub fn recovery(&self) -> &RecoverySummary {
        &self.recovery
    }

    /// P02: record a recovery/terminal-commit failure. The health view then
    /// reports `DEGRADED` instead of `READY`; nothing pretends the failure did
    /// not happen.
    pub fn mark_degraded(&self, reason: impl Into<String>) {
        self.health.mark_degraded(reason);
    }

    /// P02: the first degradation cause, if the runtime is unhealthy.
    pub fn degraded_reason(&self) -> Option<String> {
        self.health.degraded_reason()
    }

    pub fn config(&self) -> &wind_platform::configuration::EffectiveConfig {
        self.app.config()
    }

    pub fn interrupted_requests(&self) -> u64 {
        self.interrupted_requests
    }

    /// Path of the standalone router's DB when this process was told where it
    /// is (`WIND_ROUTER_DB`, or an explicit `RuntimeOptions::router_db`).
    /// Router telemetry reads it read-only; it is never opened for writing.
    pub(crate) fn router_db(&self) -> Option<&Path> {
        self.router_db.as_deref()
    }

    /// Stop the delegation driver loop without consuming the runtime.
    ///
    /// `shutdown` takes `self`, which an embedder holding an `Arc<WindRuntime>`
    /// — the host, the CLI, every test harness here — can never call. Without
    /// this the loop would only ever end with the process, which is exactly the
    /// "nothing owns this thread" state the loop was built to avoid. Returns
    /// once the tick in flight has finished.
    pub fn stop_delegation_driver(&self) {
        self.core.delegation.stop_driver_loop();
    }

    /// Graceful shutdown: stop the delegation driver loop, drain the writer and
    /// release ownership.
    ///
    /// The driver loop is stopped first and joined, so no tick can touch storage
    /// after `shutdown` closes it. Sub-agent worker threads are NOT joined: they
    /// belong to a `DelegationRuntime` that outlives the composition root, and
    /// blocking shutdown on a long turn would be a worse lie than letting the
    /// process exit (the same choice `spawn_execution_worker` already makes).
    pub fn shutdown(mut self) -> Result<(), AppError> {
        self.core.delegation.stop_driver_loop();
        self.core.storage.shutdown();
        self.app.shutdown()
    }
}

impl std::fmt::Debug for WindRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindRuntime")
            .field("principal_id", &self.core.principal_id)
            .field("correlation_id", &self.core.correlation_id)
            .field("runtime_root", &self.core.storage.paths().runtime_root())
            .field("schema_version", &self.core.storage.schema_version())
            .field("provider_instances", &self.core.providers.instances.len())
            .field("interrupted_requests", &self.interrupted_requests)
            .field("recovery", &self.recovery)
            .finish_non_exhaustive()
    }
}
