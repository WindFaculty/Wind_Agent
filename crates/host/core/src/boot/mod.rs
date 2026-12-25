//! Puts the host together: opens every service, wires them and starts the
//! background loops. The only place that knows all of them.

mod gateway;
mod loops;
mod services;
mod usage;

use std::{
    collections::HashMap,
    fs, io,
    sync::{Arc, OnceLock, RwLock, atomic::AtomicBool},
};

use serde_json::json;
use tokio::sync::mpsc;
use windagent_assistant::Assistant;
use windagent_desktop_api::BrowserUpdate;
use windagent_disk::ProfileRoot;
use windagent_gateway::local::GatewayCore;
use windagent_gateway_api::BrowserSearchBackend;
use windagent_session_store::index::{IndexWriter, needs_rebuild};
use windagent_workspace::WorkspaceRegistry;

use crate::state::{HostState, RecoveryView};
use windagent_extension::{Extension, ExtensionHost, ExtensionParts, SkillManager};
use windagent_host_base::auto_routing::{auto_routing_path, load_auto_routing};
use windagent_host_base::base::Base;
use windagent_host_base::base::index::IndexAccess;
use windagent_host_base::base::paths::HostPaths;
use windagent_host_base::base::settings::{load_settings, load_workspace_records};
use windagent_host_base::models::gateway::{GatewayPort, Snapshot};
use windagent_host_base::models::{Models, gateway_settings, test_credentials_enabled};
use windagent_host_base::settings_check::validate_settings;
use windagent_host_machines::ports::memory::MemoryPort;
use windagent_host_machines::vm::Machines;
use windagent_host_orchestration::desktop::worker::{WindowsDesktop, WorkerDesktop};
use windagent_host_orchestration::orchestration::Orchestrator;
use windagent_host_orchestration::ports::assistant::AssistantPort;
use windagent_host_orchestration::runs::Runs;
use windagent_host_schedules::scheduler::Schedules;
use windagent_host_sessions::code::{CodeFiles, CodeUpdates};
use windagent_host_sessions::ports::code::forward_graph_changes;
use windagent_host_sessions::ports::extension::ExtensionPort;
use windagent_host_sessions::sessions::Sessions;
use windagent_platform::supervisor::ProcessSupervisor;

struct BrowserQueue(mpsc::UnboundedSender<BrowserUpdate>);

impl windagent_browser::BrowserUpdateSink for BrowserQueue {
    fn send(&self, update: BrowserUpdate) {
        let _ = self.0.send(update);
    }
}

impl HostState {
    pub fn new(paths: HostPaths) -> io::Result<Arc<Self>> {
        let profile_root = Base::profile_root(&paths);
        prepare_profile(&profile_root)?;
        let settings = load_settings(&profile_root);
        let records = load_workspace_records(&profile_root);
        let base = Base::open(paths.clone(), settings.clone(), validate_settings)?;
        let events = base.events.clone();
        let audit = Arc::clone(&base.audit);
        let shutdown = base.shutdown.clone();

        let test_credentials = test_credentials_enabled();
        let (browser_tx, browser_updates) = mpsc::unbounded_channel();
        let browser_profile =
            windagent_platform::fs::strip_verbatim(&profile_root.browser_profile_dir());
        let browser = windagent_browser::BrowserManager::new(
            windagent_browser::LaunchOptions::persistent(browser_profile),
        );
        browser.set_sink(Arc::new(BrowserQueue(browser_tx)));
        browser.set_frame_store(windagent_browser::StoreFrameStore::new(
            base.objects.clone(),
        ));
        let browser_search: Arc<dyn BrowserSearchBackend> = Arc::new(
            windagent_host_sessions::ports::web_search::BrowserSearch::new(Arc::clone(&browser)),
        );
        let (usage_tx, usage_events) = mpsc::unbounded_channel();
        let gateway_settings = gateway_settings(
            &settings,
            load_auto_routing(&auto_routing_path(&profile_root)),
        );
        let snapshot = Snapshot::default();
        let local_gateway = GatewayCore::open(
            &profile_root,
            base.profile,
            &gateway_settings,
            Arc::new(gateway::GatewayCallbacks::new(
                Arc::clone(&snapshot),
                browser_search,
                shutdown.clone(),
                usage_tx,
                profile_root.logs_dir().join("gateway-events.jsonl"),
            )),
            test_credentials,
        )?;
        let port = Arc::new(GatewayPort::new(local_gateway.clone(), snapshot));
        port.accept(local_gateway.current_snapshot());
        let models = Models::open(Arc::clone(&base), port);

        let mcp_credentials: Arc<dyn windagent_extension::mcp::credentials::McpCredentialStore> =
            if test_credentials {
                Arc::new(windagent_extension::mcp::credentials::MemoryMcpCredentialStore::new())
            } else {
                Arc::new(windagent_extension::mcp::credentials::PlatformMcpCredentialStore)
            };
        let supervisor = Arc::new(
            ProcessSupervisor::with_audit(Arc::clone(&audit)).with_credential_resolver(Arc::new(
                windagent_extension::mcp::credentials::SupervisorCredentialAdapter::new(
                    Arc::clone(&mcp_credentials),
                ),
            )),
        );
        let registry = Arc::new(WorkspaceRegistry::with_audit(
            profile_root.clone(),
            Arc::clone(&audit),
        ));
        let vm_service = Arc::new(windagent_vm_service::service::VmService::from_settings(
            settings.vm.as_ref(),
            settings.agent_vm.as_ref(),
            profile_root.root(),
        ));
        let checkpoints = Arc::new(windagent_checkpoint::CheckpointManager::new(
            profile_root.clone(),
            Arc::clone(&audit),
            Arc::clone(&base.log),
            shutdown.clone(),
        ));

        let scheduler = windagent_host_schedules::scheduler::Scheduler::open(
            Arc::clone(&base.work),
            Arc::new(windagent_clock::SystemClock::new()),
            base.events.clone(),
        )
        .map_err(|error| io::Error::other(error.to_string()))?;
        // A host crash mid-decision leaves company review rows in `deciding`;
        // return them to `pending` so the owner can decide again.
        if let Ok(recovered) = base
            .work
            .with_conn(windagent_orchestration::store::recover_company_review_claims)
            && recovered > 0
        {
            base.log.log(
                "company_approval_claims_recovered",
                json!({ "count": recovered }),
            );
        }
        let removed_eval_dirs =
            windagent_host_schedules::scheduler::eval::cleanup_leftover_case_dirs(&profile_root);
        if removed_eval_dirs > 0 {
            eprintln!(
                "windagent-runtime-host: removed {removed_eval_dirs} leftover eval case dir(s)"
            );
        }
        let orchestration_events = Arc::new(
            windagent_host_orchestration::orchestration::events::OrchestrationEvents::startup(
                &base.work,
            )
            .map_err(|error| io::Error::other(error.to_string()))?,
        );
        let background_executor =
            Arc::new(windagent_host_schedules::scheduler::executor::BackgroundExecutor::new());
        let vm_activities = windagent_host_machines::vm::activity::open(
            &models.profile_root.vm_db(),
            models.objects.clone(),
        )?;

        let git = windagent_scm::Scm::open(Arc::clone(&models));
        let (lsp, lsp_updates) = mpsc::unbounded_channel();
        let (graph, graph_changes) = mpsc::unbounded_channel();
        let mut services = services::Services {
            paths,
            base: &models,
            supervisor: &supervisor,
            processes: Vec::new(),
        };
        let code = services.code(
            CodeFiles::new(
                Arc::clone(&registry),
                Arc::clone(&audit),
                Arc::clone(&git),
                CodeUpdates { lsp, graph },
            ),
            settings.lsp.clone().unwrap_or_default(),
        );
        let services = services.processes;
        let extension_port = Arc::new(ExtensionPort::default());
        let extension = Extension::open(ExtensionParts {
            db: Arc::clone(&models.library),
            profile: models.profile,
            profile_root: profile_root.clone(),
            host: Arc::clone(&extension_port) as Arc<dyn ExtensionHost>,
            skills: skill_manager(&profile_root),
            supervisor: Arc::clone(&supervisor),
            credentials: mcp_credentials,
            mcp_servers: settings.mcp_servers.clone().unwrap_or_default(),
        })
        .map_err(io::Error::other)?;
        let sessions = Arc::new(Sessions {
            models,
            registry,
            registry_records: RwLock::new(records),
            workspaces: RwLock::new(HashMap::new()),
            sessions: RwLock::new(HashMap::new()),
            subagent_lock: tokio::sync::Mutex::new(()),
            browser,
            code,
            checkpoints,
            git,
            extension,
            supervisor,
            hooks: std::sync::OnceLock::new(),
            startup: Default::default(),
        });
        extension_port.attach(&sessions);
        let machines = Arc::new(Machines {
            layer: sessions,
            vm_activities,
            vm: vm_service,
            vm_sessions: Arc::new(windagent_host_machines::vm::session::VmSessionManager::new()),
        });
        let runs = Arc::new(Runs {
            layer: machines,
            slots: scheduler.slots(),
            pump: OnceLock::new(),
            worktree_cleanup: Default::default(),
        });
        let orchestrator = Arc::new(Orchestrator {
            layer: runs,
            orchestration_events,
            orchestration_workers: Arc::new(
                windagent_host_orchestration::orchestration::workers::WorkerPool::new(),
            ),
            orchestration_wake: Arc::new(
                windagent_host_orchestration::orchestration::wake::OrchestrationWake::new(),
            ),
            orchestration_tokens: Arc::new(
                windagent_host_orchestration::orchestration::tokens::OrchTokens::new(),
            ),
            orch_bridge: tokio::sync::OnceCell::new(),
            worker_desktop: WorkerDesktop::new(Arc::new(WindowsDesktop)),
            acp: Arc::new(windagent_host_base::acp::AcpService::new(
                profile_root.clone(),
            )),
            company: OnceLock::new(),
        });
        let trigger_store =
            windagent_trigger::TriggerStore::open(Arc::clone(orchestrator.work.db()))
                .map_err(io::Error::other)?;
        let schedules = Arc::new_cyclic(|host| Schedules {
            triggers: Arc::new(windagent_trigger::TriggerService::new(
                trigger_store,
                Arc::new(windagent_host_schedules::scheduler::trigger::TriggerPort(
                    host.clone(),
                )),
                Arc::clone(&orchestrator.log),
                orchestrator.profile,
                profile_root.root().to_path_buf(),
                orchestrator.shutdown.clone(),
            )),
            layer: orchestrator,
            scheduler: Arc::clone(&scheduler),
            background_executor: Arc::clone(&background_executor),
            run_mutation_lock: tokio::sync::Mutex::new(()),
            schedule_lock: tokio::sync::Mutex::new(()),
            parallel_pump_queued: AtomicBool::new(false),
            company_lock: tokio::sync::Mutex::new(()),
        });
        schedules.plug_in();
        let memory = windagent_memory::Memory::open(
            Arc::clone(&schedules.library),
            profile_root,
            Arc::new(MemoryPort(Arc::clone(&schedules.layer.layer.layer))),
            shutdown,
        )
        .map_err(io::Error::other)?;
        let assistant = Assistant::new(windagent_assistant::Deps {
            events: schedules.events.clone(),
            log: Arc::clone(&schedules.log),
            shutdown: schedules.shutdown.clone(),
            models: Arc::clone(&schedules.gateway) as _,
            desktop: Arc::new(windagent_desktop_control::LocalDesktop),
            host: Arc::new(AssistantPort(Arc::downgrade(&schedules.layer))),
        });
        let state = Arc::new(Self {
            layer: Arc::clone(&schedules),
            memory,
            maintenance: Arc::new(windagent_host_machines::maintenance::MaintenanceService::new()),
            recovery: RwLock::new(RecoveryView::default()),
            assistant: Arc::new(assistant),
            services,
        });

        let _ = state
            .hooks
            .set(Arc::new(crate::wiring::HostWiring(Arc::downgrade(&state))));
        state.extension.mcp().set_connector_account_source(Arc::new(
            windagent_host_schedules::ports::company::ConnectorAccounts(Arc::clone(
                &state.scheduler.company,
            )),
        ));
        state.open_index_if_ready();
        state.seed_rate_limits_from_index();
        // Wire the real background executor (H2) and reconcile worktrees
        // left by a previous host against the registry (DES-G5-307).
        background_executor.attach(&schedules);
        // PH09: the event-driven orchestration wake pump.
        state
            .orchestration_wake
            .attach(Arc::downgrade(&schedules.layer));
        // PH20: GitHub poll loop + local loopback webhook listener.
        state.triggers.start();
        scheduler.set_executor(Some(background_executor));

        let sessions: &Arc<Sessions> = &state;
        tokio::spawn(usage::route(Arc::clone(sessions), usage_events));
        tokio::spawn(loops::forward(events.clone(), browser_updates));
        tokio::spawn(loops::forward(events, lsp_updates));
        tokio::spawn(forward_graph_changes(
            Arc::downgrade(sessions),
            graph_changes,
        ));
        let mcp_updates = state.extension.mcp().subscribe_status();
        tokio::spawn(loops::follow_mcp(Arc::clone(&state), mcp_updates));
        tokio::spawn(loops::report_orphan_machines(Arc::clone(&state)));
        if state.company_enabled() {
            tokio::spawn(loops::start_company_coordinators(Arc::clone(&state)));
        }
        tokio::spawn(loops::resume_orchestration(Arc::clone(&state)));
        tokio::spawn(loops::reconcile_worktrees(Arc::clone(&state)));
        tokio::spawn(loops::tick(Arc::clone(&state)));
        tokio::spawn(loops::clean_agent_machine(Arc::clone(&state)));
        state.log.log(
            "host_started",
            json!({ "profile": format!("{:?}", state.profile) }),
        );
        crate::wiring::record_commands(&state);
        Ok(state)
    }

    pub fn open_index_if_ready(&self) {
        #[cfg(debug_assertions)]
        if crate::recovery::test_index_delay_ms().is_some() {
            self.index.set_state("rebuilding", 0);
            return;
        }
        let index_path = self.profile_root.session_db();
        // A leftover shutdown marker means the previous shutdown could not
        // finish projecting the session logs: keep the index pending so
        // recovery rebuilds it before any reader sees the stale projection.
        let needs = crate::recovery::shutdown_marker_path(&index_path).exists()
            || needs_rebuild(&index_path).unwrap_or(true);
        if needs {
            self.index.set_state("rebuilding", 0);
            return;
        }
        match IndexWriter::open(&index_path) {
            Ok(writer) => self.index.set_ready(Arc::new(IndexAccess {
                writer: Arc::new(writer),
                path: index_path,
            })),
            Err(error) => {
                eprintln!("windagent-runtime-host: cannot open index: {error}");
                self.index.set_state("rebuilding", 0);
            }
        }
    }
}

/// The folders of the profile, without what a crashed run left behind.
fn prepare_profile(profile_root: &ProfileRoot) -> io::Result<()> {
    for directory in [
        profile_root.config_dir(),
        profile_root.catalog_dir(),
        profile_root.logs_dir(),
        profile_root.audit_dir(),
        profile_root.cache_dir(),
    ] {
        fs::create_dir_all(&directory)?;
    }
    // DES-G4-071: a crashed run can leave its per-run ACE behind.
    match windagent_platform::sandbox::sweep_dangling(profile_root.root()) {
        Ok(0) => {}
        Ok(count) => {
            eprintln!("windagent-runtime-host: revoked {count} dangling sandbox grant(s)");
        }
        Err(error) => {
            eprintln!("windagent-runtime-host: sandbox grant sweep failed: {error}");
        }
    }
    Ok(())
}

fn skill_manager(profile_root: &ProfileRoot) -> SkillManager {
    #[cfg_attr(not(debug_assertions), expect(unused_mut))]
    let mut manager = SkillManager::new(profile_root.clone());
    #[cfg(debug_assertions)]
    {
        if std::env::var("WINDAGENT_TEST_ALLOW_FILE_SKILL_URL")
            .map(|value| value == "1")
            .unwrap_or(false)
        {
            manager = manager.with_allow_file_urls(true);
        }
        if let Ok(raw_ms) = std::env::var("WINDAGENT_TEST_SKILL_STAGING_TTL_MS")
            && let Ok(ms) = raw_ms.trim().parse::<u64>()
        {
            manager = manager.with_staging_ttl(std::time::Duration::from_millis(ms));
        }
    }
    manager
}
