//! Puts the host together: opens every service, wires them and starts the
//! background loops. The only place that knows all of them.

use std::{
    collections::HashMap,
    fs, io,
    sync::{Arc, OnceLock, RwLock, atomic::AtomicBool},
    time::Duration,
};

use serde_json::json;
use tokio::sync::mpsc;
use windagent_agent::wire::WireCode as _;
use windagent_desktop_api::BrowserUpdate;
use windagent_gateway::{
    MemoryCredentials, PlatformCredentials, UsageSource,
    credentials::CredentialSource,
    scheduler::{UsageRecord, UsageSink},
};
use windagent_gateway_api::{ApiCallLogEntry, ApiCallSource};
use windagent_store::index::{IndexWriter, needs_rebuild};
use windagent_types::SafeU64;
use windagent_workspace::WorkspaceRegistry;

use crate::desktop::worker::{WindowsDesktop, WorkerDesktop};
use crate::orchestration::Orchestrator;
use crate::ports::extension::ExtensionPort;
use crate::ports::memory::MemoryPort;
use crate::runs::Runs;
use crate::scheduler::Schedules;
use crate::sessions::Sessions;
use crate::state::{HostState, RecoveryView};
use crate::vm::Machines;
use crate::{
    base::{
        Base,
        index::IndexAccess,
        settings::{load_settings, load_workspace_records, save_settings},
    },
    hooks::HookApprovalStore,
    memory::HostPaths,
    models::{Models, test_credentials_enabled},
    settings_check::validate_settings,
    supervisor::ProcessSupervisor,
};

enum HostUsageEvent {
    Final(UsageRecord),
    Attempt(UsageRecord),
}

/// Gateway usage records are routed back to the owning session so the indexer
/// wakes promptly; the agent loop already persists the event itself.
/// Intermediate failed attempts are also forwarded so `Nhật ký gọi API`
/// updates immediately when the circuit breaker transitions to degraded/open.
struct HostUsageSink {
    tx: mpsc::UnboundedSender<HostUsageEvent>,
}

impl UsageSink for HostUsageSink {
    fn record(&self, record: UsageRecord) {
        let _ = self.tx.send(HostUsageEvent::Final(record));
    }

    fn record_attempt(&self, record: UsageRecord) {
        let _ = self.tx.send(HostUsageEvent::Attempt(record));
    }
}

struct HostBrowserSink {
    tx: mpsc::UnboundedSender<BrowserUpdate>,
}

impl windagent_browser::BrowserUpdateSink for HostBrowserSink {
    fn send(&self, update: BrowserUpdate) {
        let _ = self.tx.send(update);
    }
}

impl HostState {
    pub fn new(paths: HostPaths) -> io::Result<Arc<Self>> {
        let profile_root = Base::profile_root(&paths);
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
        // PH22 follow-up: a scheduled rollback is applied before anything
        // opens the scheduler database.
        let company_restore = crate::scheduler::company_orch::apply_pending_restore(&profile_root);
        let mut settings = load_settings(&profile_root);
        if !matches!(
            company_restore,
            crate::scheduler::company_orch::PendingRestoreOutcome::None
        ) && settings
            .company
            .as_ref()
            .is_some_and(|company| company.orchestration_core)
        {
            if let Some(company) = settings.company.as_mut() {
                company.orchestration_core = false;
            }
            if let Err(error) = save_settings(&profile_root, &settings) {
                eprintln!(
                    "windagent-runtime-host: company restore: cannot persist legacy flag: {error}"
                );
            }
        }
        let records = load_workspace_records(&profile_root);
        let base = Base::open(paths, settings.clone(), validate_settings)?;
        let audit = Arc::clone(&base.audit);
        let host_log = Arc::clone(&base.log);
        let shutdown = base.shutdown.clone();
        let test_credentials =
            test_credentials_enabled().then(|| Arc::new(MemoryCredentials::new()));
        let credentials: Arc<dyn CredentialSource> = match &test_credentials {
            Some(memory) => Arc::clone(memory) as Arc<dyn CredentialSource>,
            None => Arc::new(PlatformCredentials::new(base.profile)),
        };
        let (usage_tx, mut usage_rx) = mpsc::unbounded_channel();
        let (browser_tx, mut browser_rx) = mpsc::unbounded_channel();
        let browser_profile =
            windagent_platform::fs::strip_verbatim(&profile_root.browser_profile_dir());
        let browser = windagent_browser::BrowserManager::new(
            windagent_browser::LaunchOptions::persistent(browser_profile),
        );
        browser.set_sink(Arc::new(HostBrowserSink { tx: browser_tx }));
        browser.set_frame_store(windagent_agent::tools::browser::StoreFrameStore::new(
            base.objects.clone(),
        ));
        let browser_search: Arc<dyn windagent_gateway::search::BrowserSearchBackend> = Arc::new(
            windagent_agent::tools::BrowserManagerSearchBackend::new(Arc::clone(&browser)),
        );
        let models = Models::open(
            Arc::clone(&base),
            &settings,
            credentials,
            test_credentials.clone(),
            Arc::clone(&browser_search),
            Arc::new(HostUsageSink { tx: usage_tx }),
        )?;
        let mut skill_manager =
            windagent_extension::skills::SkillManager::new(profile_root.clone());
        #[cfg(debug_assertions)]
        {
            if std::env::var("WINDAGENT_TEST_ALLOW_FILE_SKILL_URL")
                .map(|value| value == "1")
                .unwrap_or(false)
            {
                skill_manager = skill_manager.with_allow_file_urls(true);
            }
            if let Ok(raw_ms) = std::env::var("WINDAGENT_TEST_SKILL_STAGING_TTL_MS")
                && let Ok(ms) = raw_ms.trim().parse::<u64>()
            {
                skill_manager = skill_manager.with_staging_ttl(Duration::from_millis(ms));
            }
        }
        let mcp_credentials: Arc<dyn crate::mcp::credentials::McpCredentialStore> =
            if test_credentials.is_some() {
                Arc::new(crate::mcp::credentials::MemoryMcpCredentialStore::new())
            } else {
                Arc::new(crate::mcp::credentials::PlatformMcpCredentialStore)
            };
        let supervisor = Arc::new(
            ProcessSupervisor::with_audit(Arc::clone(&audit)).with_credential_resolver(Arc::new(
                crate::mcp::credentials::SupervisorCredentialAdapter::new(Arc::clone(
                    &mcp_credentials,
                )),
            )),
        );
        let mcp_approvals = Arc::new(crate::mcp::approvals::McpApprovalStore::open(
            &profile_root.config_dir(),
        ));
        let mcp = crate::mcp::McpManager::new(
            base.profile,
            Arc::clone(&supervisor),
            Arc::clone(&mcp_credentials),
            mcp_approvals,
            Some(Arc::clone(&audit)),
            settings.mcp_servers.clone().unwrap_or_default(),
        );
        let hook_approvals = Arc::new(HookApprovalStore::open(profile_root.hook_approvals_path()));
        let registry = Arc::new(WorkspaceRegistry::with_audit(
            profile_root.clone(),
            Arc::clone(&audit),
        ));
        let (lsp_tx, mut lsp_rx) = mpsc::unbounded_channel();
        let lsp = crate::lsp::LspManager::new(
            Arc::clone(&supervisor),
            Arc::clone(&registry),
            Arc::clone(&audit),
            settings.lsp.clone().unwrap_or_default(),
            lsp_tx,
        );
        let vm_service = Arc::new(crate::vm::service::VmService::from_settings(
            &settings,
            profile_root.root(),
        ));
        match &company_restore {
            crate::scheduler::company_orch::PendingRestoreOutcome::None => {}
            crate::scheduler::company_orch::PendingRestoreOutcome::Restored { backup_path } => {
                eprintln!(
                    "windagent-runtime-host: company orchestration rollback restored backup {backup_path}"
                );
                host_log.log(
                    "company_restore_applied",
                    json!({ "backup_path": backup_path }),
                );
            }
            crate::scheduler::company_orch::PendingRestoreOutcome::Failed {
                backup_path,
                error,
            } => {
                eprintln!("windagent-runtime-host: company orchestration restore failed: {error}");
                host_log.log(
                    "company_restore_failed",
                    json!({ "backup_path": backup_path, "error": error }),
                );
            }
        }
        let checkpoints = Arc::new(crate::checkpoints::CheckpointManager::new(
            profile_root.clone(),
            Arc::clone(&audit),
            Arc::clone(&host_log),
            shutdown,
        ));
        let scheduler = crate::scheduler::Scheduler::open(
            Arc::clone(&base.work),
            Arc::new(crate::base::clock::SystemClock::new()),
        )
        .map_err(|error| io::Error::other(error.to_string()))?;
        // A host crash mid-decision leaves company review rows in `deciding`;
        // return them to `pending` so the owner can decide again.
        if let Ok(recovered) = scheduler
            .store()
            .with_conn(crate::work::orchestration::recover_company_review_claims)
            && recovered > 0
        {
            host_log.log(
                "company_approval_claims_recovered",
                json!({ "count": recovered }),
            );
        }
        // PH22: run the one-way company migration when the flag is on.
        let wants_company_core = settings
            .company
            .as_ref()
            .is_some_and(|company| company.orchestration_core);
        let company_core_active = if wants_company_core {
            let fallback = records.first().map(|record| record.workspace_id.clone());
            match crate::scheduler::company_orch::ensure_migrated(
                scheduler.store(),
                &profile_root,
                fallback.as_ref(),
            ) {
                Ok(crate::scheduler::company_orch::MigrationOutcome::Applied {
                    backup_path,
                    counts,
                }) => {
                    eprintln!(
                        "windagent-runtime-host: company orchestration migration applied (backup {backup_path})"
                    );
                    host_log.log(
                        "company_migration_applied",
                        json!({ "backup_path": backup_path, "counts": counts }),
                    );
                    true
                }
                Ok(crate::scheduler::company_orch::MigrationOutcome::AlreadyApplied) => true,
                Err(error) => {
                    eprintln!(
                        "windagent-runtime-host: company migration failed, legacy path stays active: {error}"
                    );
                    host_log.log("company_migration_failed", json!({ "error": error }));
                    false
                }
            }
        } else {
            false
        };
        // PH22 follow-up: a database migrated by the previous PH22 version
        // (main marker applied, `orch_approvals` sub-marker missing) still
        // needs its one-time approvals backfill even when the flag is off.
        if !wants_company_core {
            match crate::scheduler::company_orch::ensure_approvals_migrated(
                scheduler.store(),
                &profile_root,
            ) {
                Ok(crate::scheduler::company_orch::ApprovalsMigrationOutcome::Applied {
                    backup_path,
                    migrated,
                }) => {
                    eprintln!(
                        "windagent-runtime-host: company approvals migration applied ({migrated} rows, backup {backup_path})"
                    );
                    host_log.log(
                        "company_approvals_migration_applied",
                        json!({ "backup_path": backup_path, "migrated": migrated }),
                    );
                }
                Ok(_) => {}
                Err(error) => {
                    eprintln!(
                        "windagent-runtime-host: company approvals migration failed: {error}"
                    );
                    host_log.log(
                        "company_approvals_migration_failed",
                        json!({ "error": error }),
                    );
                }
            }
        }
        let removed_eval_dirs = crate::scheduler::eval::cleanup_leftover_case_dirs(&profile_root);
        if removed_eval_dirs > 0 {
            eprintln!(
                "windagent-runtime-host: removed {removed_eval_dirs} leftover eval case dir(s)"
            );
        }
        let orchestration_events = Arc::new(
            crate::orchestration::events::OrchestrationEvents::startup(scheduler.store())
                .map_err(|error| io::Error::other(error.to_string()))?,
        );
        let background_executor = Arc::new(crate::scheduler::executor::BackgroundExecutor::new());
        let vm_activities =
            crate::vm::activity::open(models.profile_root.root(), models.objects.clone())?;
        let sessions = Arc::new(Sessions {
            models,
            registry,
            registry_records: RwLock::new(records),
            workspaces: RwLock::new(HashMap::new()),
            sessions: RwLock::new(HashMap::new()),
            subagent_lock: tokio::sync::Mutex::new(()),
            browser,
            browser_search,
            lsp,
            codegraph: Default::default(),
            checkpoints,
            git: Arc::new(crate::git::GitService::new()),
            supervisor,
            hook_approvals,
            mcp_credentials,
            mcp,
            hooks: std::sync::OnceLock::new(),
            extension_link: std::sync::OnceLock::new(),
        });
        let machines = Arc::new(Machines {
            layer: sessions,
            vm_activities,
            vm: vm_service,
            vm_sessions: Arc::new(crate::vm::session::VmSessionManager::new()),
        });
        let runs = Arc::new(Runs {
            layer: machines,
            slots: scheduler.slots(),
            pump: OnceLock::new(),
            worktree_cleanup: Default::default(),
            company_core_active: AtomicBool::new(company_core_active),
        });
        let orchestrator = Arc::new(Orchestrator {
            layer: runs,
            orchestration_events,
            orchestration_workers: Arc::new(crate::orchestration::workers::WorkerPool::new()),
            orchestration_wake: Arc::new(crate::orchestration::wake::OrchestrationWake::new()),
            orchestration_tokens: Arc::new(crate::orchestration::tokens::OrchTokens::new()),
            orch_bridge: tokio::sync::OnceCell::new(),
            worker_desktop: WorkerDesktop::new(Arc::new(WindowsDesktop)),
            acp: Arc::new(crate::acp::AcpService::new(profile_root.clone())),
            company: OnceLock::new(),
        });
        let schedules = Arc::new(Schedules {
            layer: orchestrator,
            scheduler: Arc::clone(&scheduler),
            background_executor: Arc::clone(&background_executor),
            triggers: Arc::new(crate::scheduler::trigger::TriggerService::new()),
            run_mutation_lock: tokio::sync::Mutex::new(()),
            schedule_lock: tokio::sync::Mutex::new(()),
            parallel_pump_queued: AtomicBool::new(false),
            company_lock: tokio::sync::Mutex::new(()),
        });
        schedules.plug_in();
        let machines = Arc::clone(&schedules.layer.layer.layer);
        let extension = windagent_extension::Extension::open_with_skills(
            profile_root.clone(),
            Arc::new(ExtensionPort(Arc::clone(&machines))),
            skill_manager,
        )
        .map_err(io::Error::other)?;
        let _ = machines.extension_link.set(Arc::downgrade(&extension));
        let shutdown = machines.shutdown.clone();
        let memory = windagent_memory::Memory::open(
            profile_root.clone(),
            Arc::new(MemoryPort(machines)),
            shutdown,
        )
        .map_err(io::Error::other)?;
        let state = Arc::new(Self {
            layer: Arc::clone(&schedules),
            memory,
            extension,
            maintenance: Arc::new(crate::maintenance::MaintenanceService::new()),
            journals_ready: tokio::sync::watch::channel(false).0,
            recovery: RwLock::new(RecoveryView::default()),
            recovery_started: AtomicBool::new(false),
            assistant: Arc::new(crate::assistant::AssistantService::new()),
        });
        let _ = state
            .hooks
            .set(Arc::new(crate::wiring::HostWiring(Arc::downgrade(&state))));
        state.mcp.set_connector_account_source(Arc::new(
            crate::scheduler::company::HostConnectorAccountSource::new(Arc::clone(
                &state.scheduler,
            )),
        ));
        state.open_index_if_ready();
        state.seed_rate_limits_from_index();
        // Quét máy ảo mồ côi một lần khi khởi động (chỉ liệt kê + ghi log,
        // không xóa gì tự động — dọn phải do người dùng xác nhận).
        {
            let sweep_state = Arc::clone(&state);
            tokio::spawn(async move {
                let live = crate::vm::service::live_session_ids(&sweep_state).await;
                sweep_state.vm.sweep_orphans_dry_run(&live).await;
            });
        }
        // Wire the real background executor (H2) and reconcile worktrees
        // left by a previous host against the registry (DES-G5-307).
        background_executor.attach(&schedules);
        // PH09: attach the event-driven orchestration wake pump and start the
        // restart reconciliation task (waits for journal recovery first).
        state
            .orchestration_wake
            .attach(Arc::downgrade(&schedules.layer));
        // PH20: GitHub poll loop + local loopback webhook listener.
        state.triggers.start(Arc::clone(&schedules));
        // PH22: host-owned coordinator sessions for migrated company Runs.
        if company_core_active {
            let company_state = Arc::clone(&state);
            tokio::spawn(async move {
                if let Err(error) =
                    crate::scheduler::company_orch::ensure_company_coordinators(&company_state)
                        .await
                {
                    company_state
                        .log
                        .log("company_coordinator_failed", json!({ "error": error }));
                }
            });
        }
        let restart_state = Arc::clone(&state);
        tokio::spawn(async move {
            restart_state.wait_journals().await;
            let orchestrator = Arc::clone(&restart_state.layer.layer);
            drop(restart_state);
            crate::orchestration::wake::reconcile_startup(orchestrator).await;
        });
        scheduler.set_executor(Some(
            Arc::clone(&background_executor) as Arc<dyn crate::scheduler::RunExecutor>
        ));
        let reconcile_state = Arc::clone(&state);
        tokio::spawn(async move {
            crate::scheduler::executor::reconcile_worktrees(&reconcile_state).await;
        });
        let routing_state = Arc::clone(&state);
        let routing_calls = Arc::clone(&state.usage_calls);
        tokio::spawn(async move {
            while let Some(event) = usage_rx.recv().await {
                let (record, is_final) = match event {
                    HostUsageEvent::Final(record) => (record, true),
                    HostUsageEvent::Attempt(record) => (record, false),
                };
                let mapped_session = record.session_id.clone().or_else(|| {
                    routing_calls
                        .lock()
                        .ok()
                        .and_then(|calls| calls.get(&record.call_id).cloned())
                });
                let cache_total = match (record.cache_read_tokens, record.cache_write_tokens) {
                    (Some(r), Some(w)) => Some(SafeU64::saturating(r.saturating_add(w))),
                    (Some(r), None) => Some(SafeU64::saturating(r)),
                    (None, Some(w)) => Some(SafeU64::saturating(w)),
                    (None, None) => None,
                };
                let cost_usd = if record.input_tokens.is_some() || record.output_tokens.is_some() {
                    routing_state.gateway.model_cost_usd(
                        &record.provider_id,
                        &record.model_id,
                        record.input_tokens.unwrap_or(0),
                        record.output_tokens.unwrap_or(0),
                    )
                } else {
                    None
                };
                let source = match record.source {
                    UsageSource::ExternalAgent => ApiCallSource::ExternalAgent,
                    UsageSource::Internal => {
                        if mapped_session.is_some() {
                            ApiCallSource::Internal
                        } else {
                            ApiCallSource::System
                        }
                    }
                };
                let error_code = record.error.as_ref().map(|code| code.as_str().to_string());
                let error_message = record.error_detail.clone().or_else(|| {
                    record
                        .error
                        .as_ref()
                        .map(|code| code.error_code().default_message().to_string())
                });
                routing_state.record_api_call(ApiCallLogEntry {
                    call_id: record.call_id.clone(),
                    provider_id: record.provider_id.clone(),
                    model_id: record.model_id.clone(),
                    protocol: record.protocol,
                    source,
                    session_id: mapped_session.clone(),
                    turn_id: record.turn_id.clone(),
                    started_ms: SafeU64::saturating(record.started_ms),
                    ended_ms: Some(SafeU64::saturating(record.ended_ms)),
                    duration_ms: Some(SafeU64::saturating(
                        record.ended_ms.saturating_sub(record.started_ms),
                    )),
                    first_byte_ms: record.first_byte_ms.map(SafeU64::saturating),
                    input_tokens: record.input_tokens.map(SafeU64::saturating),
                    output_tokens: record.output_tokens.map(SafeU64::saturating),
                    reasoning_tokens: record.reasoning_tokens.map(SafeU64::saturating),
                    cache_tokens: cache_total,
                    cost_usd,
                    ok: record.error.is_none(),
                    error_code,
                    error: error_message,
                });
                if is_final {
                    if record.source == UsageSource::ExternalAgent {
                        if let (Some(session_id), Some(turn_id)) =
                            (&record.session_id, &record.turn_id)
                            && let Some(actor) = routing_state.session(session_id)
                        {
                            let _ = actor
                                .session
                                .persist_external_model_call(&record, turn_id)
                                .await;
                            actor.notify_index();
                        }
                    } else if let Some(session_id) = mapped_session
                        && let Some(actor) = routing_state.session(&session_id)
                    {
                        actor.notify_index();
                    }
                }
                if let Some(notifier) = routing_state.notifier() {
                    notifier
                        .notify_host_usage(
                            windagent_protocol::v3::HostUpdate::UsageRecorded {
                                call_id: record.call_id.clone(),
                            },
                            is_final,
                        )
                        .await;
                }
            }
        });
        let browser_state = Arc::clone(&state);
        tokio::spawn(async move {
            while let Some(update) = browser_rx.recv().await {
                if let Some(notifier) = browser_state.notifier() {
                    notifier.notify_browser(update).await;
                }
            }
        });
        let lsp_state = Arc::downgrade(&state);
        tokio::spawn(async move {
            while let Some(update) = lsp_rx.recv().await {
                let Some(state) = lsp_state.upgrade() else {
                    break;
                };
                if let Some(notifier) = state.notifier() {
                    notifier.notify_lsp_status(update).await;
                }
            }
        });
        let mcp_state = Arc::clone(&state);
        let mut mcp_rx = state.mcp.subscribe_status();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = mcp_state.shutdown.cancelled() => break,
                    status = mcp_rx.recv() => match status {
                        Ok(status) => {
                            if let Some(notifier) = mcp_state.notifier() {
                                notifier.notify_mcp_status(status).await;
                            }
                            mcp_state.refresh_sessions_mcp().await;
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    }
                }
            }
        });
        // Background scheduler tick (DES-G5-305): re-read due rows at
        // least every 30 s (15 s here, first pass immediately) so wall
        // clock jumps are picked up on the next pass. No executor is
        // wired yet (phase H2), so ticks materialize durably queued runs.
        let tick_state = Arc::clone(&state);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(15));
            loop {
                tokio::select! {
                    () = tick_state.shutdown.cancelled() => break,
                    _ = interval.tick() => {
                        tick_state.pump_parallel().await;
                        if !tick_state.shutdown.is_cancelled() {
                            crate::look_around::tick(&tick_state, &tick_state.maintenance).await;
                            tick_state.memory.tick();
                        }
                    }
                }
            }
        });
        // G7 P7a (Q-G7-18): lịch định kỳ dọn thư mục `/agents/<sid>` của phiên đã
        // kết thúc trong AgentVm đang chạy (sau 7 ngày từ khi ChangeSet được áp/bỏ,
        // hoặc sớm hơn khi đĩa còn trống < 20%). Không bao giờ boot AgentVm.
        let cleanup_state = Arc::clone(&state);
        tokio::spawn(async move {
            let clock = crate::base::clock::SystemClock::new();
            let mut interval = tokio::time::interval(crate::vm::agent::AGENT_VM_CLEANUP_INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // Bỏ nhịp đầu ngay lúc khởi động để tránh ảnh hưởng tốc độ mở app/test.
            interval.tick().await;
            loop {
                tokio::select! {
                    () = cleanup_state.shutdown.cancelled() => break,
                    _ = interval.tick() => {
                        if let Err(error) =
                            crate::vm::agent::run_host_cleanup_pass(&cleanup_state, &clock).await
                        {
                            cleanup_state.log.log(
                                "agent_vm_cleanup_failed",
                                json!({ "error": error }),
                            );
                        }
                    }
                }
            }
        });
        state.log.log(
            "host_started",
            json!({ "profile": format!("{:?}", state.profile) }),
        );
        crate::wiring::record_host_commands(&state);
        Ok(state)
    }

    pub(crate) fn open_index_if_ready(&self) {
        #[cfg(debug_assertions)]
        if crate::recovery::test_index_delay_ms().is_some() {
            self.index.set_state("rebuilding", 0);
            return;
        }
        let index_path = self.profile_root.index_path();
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
