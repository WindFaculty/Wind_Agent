//! Host-wide state: profile layout, settings, index, audit, catalog and
//! background recovery (DES-G3-002/006, F4c).
//!
//! One [`HostState`] is built per v3 connection and owns every long-lived
//! service. `HostRuntime` keeps the G2 engine for the legacy v2 probe; both
//! share the same profile layout.

use std::{
    collections::{HashMap, HashSet},
    fs, io,
    ops::Deref,
    path::{Path, PathBuf},
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use serde_json::json;
use tokio::sync::mpsc;
use windagent_agent::wire::WireCode as _;
use windagent_gateway::{
    MemoryCredentials, PlatformCredentials, UsageSource,
    credentials::CredentialSource,
    scheduler::{UsageRecord, UsageSink},
};
use windagent_protocol::v3::{
    ApiCallLogEntry, ApiCallSource, BrowserUpdate, ErrorCode, OrchDispatch, OrchDispatchId,
    OrchIsolation, OrchMessageKind, SafeU64, SessionId, StorageMode, WorkspaceId,
};
use windagent_store::{
    ProfileRoot, Sha256Hex,
    index::{IndexReader, IndexWriter, needs_rebuild, rebuild},
    retention,
};
use windagent_workspace::{Workspace, WorkspaceRegistry, changeset::cleanup_terminal_journals};

use crate::{
    actors::{SessionActor, WorkspaceActor},
    base::{
        Base,
        index::IndexAccess,
        notify::Notifier,
        settings::{
            WorkspaceRecord, load_settings, load_workspace_records, save_settings,
            save_workspace_records,
        },
    },
    hooks::HookApprovalStore,
    memory::HostPaths,
    memory_service::MemoryExtractor,
    models::{Models, test_credentials_enabled},
    settings_check::validate_settings,
    supervisor::ProcessSupervisor,
};

/// Period before terminal journals are deleted (F2 note: 7 days).
pub const JOURNAL_RETENTION_DAYS: u64 = 7;

/// Current recovery progress reported by `host/status`.
#[derive(Debug, Clone)]
pub struct RecoveryView {
    pub phase: String,
    pub done: u64,
    pub total: u64,
}

impl Default for RecoveryView {
    fn default() -> Self {
        Self {
            phase: "idle".to_string(),
            done: 0,
            total: 0,
        }
    }
}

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

/// The host side of one v3 connection.
pub struct HostState {
    models: Arc<Models>,
    pub registry: Arc<WorkspaceRegistry>,
    pub registry_records: RwLock<Vec<WorkspaceRecord>>,
    pub workspaces: RwLock<HashMap<WorkspaceId, Arc<WorkspaceActor>>>,
    pub sessions: RwLock<HashMap<SessionId, Arc<SessionActor>>>,
    /// Serialises worktree merges across sub-agent children.
    pub subagent_lock: tokio::sync::Mutex<()>,
    /// Serializes attempt finalization with manager rollback and cancellation.
    pub(crate) run_mutation_lock: tokio::sync::Mutex<()>,
    pub browser: Arc<windagent_browser::BrowserManager>,
    pub browser_search: Arc<dyn windagent_gateway::search::BrowserSearchBackend>,
    pub(crate) lsp: Arc<crate::lsp::LspManager>,
    pub codegraph: crate::codegraph::CodegraphService,
    pub skills: Arc<crate::skills::SkillManager>,
    pub checkpoints: Arc<crate::checkpoints::CheckpointManager>,
    pub scheduler: Arc<crate::scheduler::Scheduler>,
    /// Change-log cursor and flush lock for `orch/update` notifications (PH14).
    pub orchestration_events: Arc<crate::orchestration::events::OrchestrationEvents>,
    /// One-shot preview tokens for `worktree/cleanup_apply` (PH17).
    pub worktree_cleanup: crate::worktree_cleanup::WorktreeCleanupState,
    pub background_executor: Arc<crate::scheduler::executor::BackgroundExecutor>,
    /// In-memory executors of orchestration workers (PH08); empty right after
    /// host startup (PH09 reconciles durable state against `live_executors`).
    pub orchestration_workers: Arc<crate::orchestration::workers::WorkerPool>,
    /// Event-driven wake pump for orchestration mailboxes (PH09).
    pub orchestration_wake: Arc<crate::orchestration::wake::OrchestrationWake>,
    /// Host-side Git coordination: per-root mutation locks and last commit
    /// failure cache for Fix with AI (PH19).
    pub git: Arc<crate::git::GitService>,
    /// GitHub poll loop and local loopback webhook listener (PH20).
    pub triggers: Arc<crate::scheduler::trigger::TriggerService>,
    /// Serializes the global parallel-slot arbiter (PH10).
    pub(crate) schedule_lock: tokio::sync::Mutex<()>,
    /// True while a parallel pump task is scheduled/running (coalesces events).
    parallel_pump_queued: AtomicBool,
    /// In-memory raw worker tokens for the MCP bridge (PH12); DB stores only
    /// sha256 hashes.
    pub orchestration_tokens: Arc<crate::orchestration::tokens::OrchTokens>,
    /// PH22: true when the company core migration marker is applied and
    /// `company.orchestration_core` is enabled.
    company_core_active: AtomicBool,
    /// Serializes company coordinator creation / migration-related work.
    pub company_lock: tokio::sync::Mutex<()>,
    /// Lazily started loopback HTTP bridge for `--mcp-orch` children (PH12).
    pub orch_bridge: tokio::sync::OnceCell<Arc<crate::orchestration::bridge::OrchBridge>>,
    pub supervisor: Arc<ProcessSupervisor>,
    pub hook_approvals: Arc<HookApprovalStore>,
    pub mcp_credentials: Arc<dyn crate::mcp::credentials::McpCredentialStore>,
    pub mcp: Arc<crate::mcp::McpManager>,
    pub acp: Arc<crate::acp::AcpService>,
    pub memory_extractor: Arc<MemoryExtractor>,
    /// PH21: Look around + memory upkeep scheduler/locks and employee docs.
    pub maintenance: Arc<crate::maintenance::MaintenanceService>,
    journals_ready: tokio::sync::watch::Sender<bool>,
    recovery: RwLock<RecoveryView>,
    recovery_started: AtomicBool,
    /// Dịch vụ máy ảo agent (G6, ADR-G6-001).
    pub vm: Arc<crate::vm::VmService>,
    /// Proxy phía host cho các phiên chạy trong máy ảo dùng chung (G7 P5).
    pub vm_sessions: Arc<crate::vm_session::VmSessionManager>,
    /// Trợ lý ảo Gemini 4 Live.
    pub assistant: Arc<crate::assistant::AssistantService>,
    /// Quyền đọc/thao tác ứng dụng Windows cho worker orchestration (FW6).
    pub worker_desktop: Arc<crate::assistant::worker_desktop::WorkerDesktop>,
}

impl Deref for HostState {
    type Target = Models;

    fn deref(&self) -> &Models {
        &self.models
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
        let mut skill_manager = crate::skills::SkillManager::new(profile_root.clone());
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
        let skills = Arc::new(skill_manager);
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
        let vm_service = Arc::new(crate::vm::VmService::from_settings(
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
            &profile_root.schedules_path(),
            Arc::new(crate::scheduler::SystemClock::new()),
        )
        .map_err(|error| io::Error::other(error.to_string()))?;
        // A host crash mid-decision leaves company review rows in `deciding`;
        // return them to `pending` so the owner can decide again.
        if let Ok(recovered) = scheduler
            .store()
            .with_conn(crate::orchestration::store::recover_company_review_claims)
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
        let state = Arc::new(Self {
            models,
            registry,
            registry_records: RwLock::new(records),
            workspaces: RwLock::new(HashMap::new()),
            sessions: RwLock::new(HashMap::new()),
            subagent_lock: tokio::sync::Mutex::new(()),
            run_mutation_lock: tokio::sync::Mutex::new(()),
            browser,
            browser_search,
            lsp,
            codegraph: Default::default(),
            skills,
            checkpoints,
            scheduler: Arc::clone(&scheduler),
            orchestration_events,
            worktree_cleanup: crate::worktree_cleanup::WorktreeCleanupState::default(),
            background_executor: Arc::clone(&background_executor),
            orchestration_workers: Arc::new(crate::orchestration::workers::WorkerPool::new()),
            orchestration_wake: Arc::new(crate::orchestration::wake::OrchestrationWake::new()),
            git: Arc::new(crate::git::GitService::new()),
            triggers: Arc::new(crate::scheduler::trigger::TriggerService::new()),
            schedule_lock: tokio::sync::Mutex::new(()),
            parallel_pump_queued: AtomicBool::new(false),
            orchestration_tokens: Arc::new(crate::orchestration::tokens::OrchTokens::new()),
            company_core_active: AtomicBool::new(company_core_active),
            company_lock: tokio::sync::Mutex::new(()),
            orch_bridge: tokio::sync::OnceCell::new(),
            supervisor,
            hook_approvals,
            mcp_credentials,
            mcp,
            acp: Arc::new(crate::acp::AcpService::new(profile_root.clone())),
            memory_extractor: Arc::new(MemoryExtractor::new()),
            maintenance: Arc::new(crate::maintenance::MaintenanceService::new()),
            journals_ready: tokio::sync::watch::channel(false).0,
            recovery: RwLock::new(RecoveryView::default()),
            recovery_started: AtomicBool::new(false),
            vm: vm_service,
            vm_sessions: Arc::new(crate::vm_session::VmSessionManager::new()),
            assistant: Arc::new(crate::assistant::AssistantService::new()),
            worker_desktop: crate::assistant::worker_desktop::WorkerDesktop::new(Arc::new(
                crate::assistant::worker_desktop::WindowsDesktop,
            )),
        });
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
                let live = crate::vm::live_session_ids(&sweep_state).await;
                sweep_state.vm.sweep_orphans_dry_run(&live).await;
            });
        }
        // Wire the real background executor (H2) and reconcile worktrees
        // left by a previous host against the registry (DES-G5-307).
        background_executor.attach(&state);
        // PH09: attach the event-driven orchestration wake pump and start the
        // restart reconciliation task (waits for journal recovery first).
        state.orchestration_wake.attach(Arc::downgrade(&state));
        // PH20: GitHub poll loop + local loopback webhook listener.
        state.triggers.start(Arc::clone(&state));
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
        // PH10: a freed parallel slot (bound SlotGuard dropped) wakes the
        // global pump to refill the shared cap.
        let slot_state = Arc::downgrade(&state);
        state.scheduler.slots().set_on_release(Arc::new(move || {
            if let Some(state) = slot_state.upgrade() {
                state.on_parallel_slot_freed();
            }
        }));
        let restart_state = Arc::clone(&state);
        tokio::spawn(async move {
            crate::orchestration::wake::reconcile_startup(restart_state).await;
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
                        tick_state.maintenance.tick(&tick_state).await;
                    }
                }
            }
        });
        // G7 P7a (Q-G7-18): lịch định kỳ dọn thư mục `/agents/<sid>` của phiên đã
        // kết thúc trong AgentVm đang chạy (sau 7 ngày từ khi ChangeSet được áp/bỏ,
        // hoặc sớm hơn khi đĩa còn trống < 20%). Không bao giờ boot AgentVm.
        let cleanup_state = Arc::clone(&state);
        tokio::spawn(async move {
            let clock = crate::scheduler::SystemClock::new();
            let mut interval = tokio::time::interval(crate::agent_vm::AGENT_VM_CLEANUP_INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // Bỏ nhịp đầu ngay lúc khởi động để tránh ảnh hưởng tốc độ mở app/test.
            interval.tick().await;
            loop {
                tokio::select! {
                    () = cleanup_state.shutdown.cancelled() => break,
                    _ = interval.tick() => {
                        if let Err(error) =
                            crate::agent_vm::run_host_cleanup_pass(&cleanup_state, &clock).await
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
        Ok(state)
    }

    fn open_index_if_ready(&self) {
        #[cfg(debug_assertions)]
        if test_index_delay_ms().is_some() {
            self.index.set_state("rebuilding", 0);
            return;
        }
        let index_path = self.profile_root.index_path();
        // A leftover shutdown marker means the previous shutdown could not
        // finish projecting the session logs: keep the index pending so
        // recovery rebuilds it before any reader sees the stale projection.
        let needs = shutdown_marker_path(&index_path).exists()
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

    pub fn attach_notifier(&self, notifier: Notifier) {
        self.scheduler.attach_notifier(notifier.clone());
        self.set_notifier(notifier);
    }

    /// Runs the parallel pump promptly (materialize + global FIFO slot grant)
    /// outside the 15 s loop, e.g. after `schedule/run_now`, an approvals
    /// decision or `orch_start`.
    pub fn drive_scheduler_tick(self: &Arc<Self>) {
        self.on_parallel_slot_freed();
    }

    /// Schedules one coalesced parallel pump pass (PH10). Safe to call from
    /// sync code (slot release hook, tool handlers); no-op without a runtime.
    pub fn on_parallel_slot_freed(self: &Arc<Self>) {
        if self.parallel_pump_queued.swap(true, Ordering::SeqCst) {
            return;
        }
        let state = Arc::clone(self);
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.parallel_pump_queued.store(false, Ordering::SeqCst);
            return;
        };
        handle.spawn(async move {
            loop {
                state.pump_parallel().await;
                if !state.parallel_pump_queued.swap(false, Ordering::SeqCst) {
                    break;
                }
            }
        });
    }

    /// Global parallel-slot arbiter for background runs and orchestration
    /// workers (PH10, chốt #3): both queues compete by enqueue time
    /// (background `queue_order_at_ms`, worker `dispatch.created_ms`; ties put
    /// the worker first) under the shared cap `effective_parallel_cap`.
    pub async fn pump_parallel(self: &Arc<Self>) {
        let _guard = self.schedule_lock.lock().await;
        let settings = self.settings_snapshot();
        let slots = self.scheduler.slots();
        slots.set_cap(crate::scheduler::effective_parallel_cap(&settings));
        let background_enabled = settings.background.clone().unwrap_or_default().enabled;
        let busy = |workspace_id: &WorkspaceId| {
            self.workspace(workspace_id)
                .is_some_and(|actor| actor.busy_for_shared())
        };
        if background_enabled && let Err(error) = self.scheduler.maintain(true, &busy) {
            self.log.log(
                "scheduler_tick_failed",
                json!({ "error": error.to_string() }),
            );
        }
        let orchestration_enabled = self.orchestration_runtime_enabled();
        let min_free_gb = settings.effective_orchestration_min_free_disk_gb();
        loop {
            if slots.available() == 0 {
                break;
            }
            let worker = if orchestration_enabled {
                self.next_pending_worker(min_free_gb)
            } else {
                None
            };
            let run_ms = if background_enabled {
                match self.scheduler.next_eligible_enqueue_ms(&busy) {
                    Ok(value) => value,
                    Err(error) => {
                        self.log.log(
                            "scheduler_tick_failed",
                            json!({ "error": error.to_string() }),
                        );
                        None
                    }
                }
            } else {
                None
            };
            match (worker, run_ms) {
                (None, None) => break,
                (Some((dispatch, holder)), None) => self.launch_worker_slot(dispatch, holder),
                (None, Some(_)) => {
                    if !self.claim_run_slot(&busy) {
                        break;
                    }
                }
                (Some((dispatch, holder)), Some(run_ms)) => {
                    let worker_ms = i64::try_from(dispatch.created_ms.get()).unwrap_or(i64::MAX);
                    if crate::scheduler::fifo_worker_wins(worker_ms, run_ms) {
                        self.launch_worker_slot(dispatch, holder);
                    } else {
                        drop(holder);
                        if !self.claim_run_slot(&busy) {
                            break;
                        }
                    }
                }
            }
        }
    }

    /// Picks the oldest `pending` worker that may start now: not already
    /// scheduled, coordinator session open, workspace free for shared
    /// isolation and enough free disk. Disk-blocked workers keep `pending`,
    /// receive one `status` mail per blocked episode and are skipped so other
    /// workspaces can still start.
    fn next_pending_worker(
        &self,
        min_free_disk_gb: u64,
    ) -> Option<(OrchDispatch, Option<crate::actors::ExclusiveHolderGuard>)> {
        let store = self.scheduler.store();
        let pending = match store.list_pending_orch_dispatches() {
            Ok(pending) => pending,
            Err(error) => {
                self.log.log(
                    "orch_worker_queue_failed",
                    json!({ "error": error.to_string() }),
                );
                return None;
            }
        };
        let pending_ids: HashSet<OrchDispatchId> =
            pending.iter().map(|dispatch| dispatch.id.clone()).collect();
        self.orchestration_workers.retain_disk_blocked(&pending_ids);
        let threshold = crate::orchestration::limits::disk_threshold_bytes(min_free_disk_gb);
        for dispatch in pending {
            if self.orchestration_workers.is_scheduled(&dispatch.id) {
                continue;
            }
            let Some(run) = store.get_orch_run(&dispatch.run_id).ok().flatten() else {
                continue;
            };
            let Some(coordinator) = self.session(&run.coordinator_session_id) else {
                // Coordinator session not loaded yet (host still restoring or
                // seeded rows): leave the dispatch pending.
                continue;
            };
            if coordinator
                .config()
                .max_workers
                .is_some_and(|limit| self.running_workers_of(coordinator.session.id()) >= limit)
            {
                continue;
            }
            // PH10 waiting rule: a shared worker keeps the exclusive
            // workspace claim while waiting (holder stays set), but yields
            // the write lock. Only the shared helper of the worker holding
            // that claim may start while it is held; the helper waits for the
            // write lock in the runner. A top-level shared worker starts only
            // when the workspace is free and takes the claim itself.
            let mut shared_holder_needed = false;
            if dispatch.worker.isolation == OrchIsolation::Shared {
                let Some(actor) = self.workspace(&coordinator.workspace_id) else {
                    continue;
                };
                if actor.busy_turn().is_some() {
                    continue;
                }
                match actor.exclusive_holder_owner() {
                    Some(owner) => {
                        let owned_by_ancestor = owner
                            .strip_prefix("worker:")
                            .map(OrchDispatchId::from)
                            .is_some_and(|ancestor| {
                                self.orchestration_workers
                                    .has_ancestor(&dispatch.id, &ancestor)
                            });
                        if !owned_by_ancestor {
                            continue;
                        }
                    }
                    None => shared_holder_needed = true,
                }
            }
            if min_free_disk_gb > 0 {
                let workspace_root = coordinator.session.workspace().display_root().to_path_buf();
                let free =
                    crate::orchestration::limits::worker_free_disk_bytes(self, &workspace_root);
                if !free.is_some_and(|bytes| bytes >= threshold) {
                    self.report_disk_blocked(
                        &dispatch,
                        free,
                        threshold,
                        min_free_disk_gb,
                        &workspace_root,
                    );
                    continue;
                }
            }
            if self.orchestration_workers.clear_disk_blocked(&dispatch.id) {
                self.log.log(
                    "orch_worker_disk_ok",
                    json!({ "dispatch_id": dispatch.id.as_str() }),
                );
            }
            let holder = if shared_holder_needed {
                self.workspace(&coordinator.workspace_id)
                    .map(|actor| actor.acquire_exclusive_holder(format!("worker:{}", dispatch.id)))
            } else {
                None
            };
            return Some((dispatch, holder));
        }
        None
    }

    /// Workers of every run this session coordinates that hold a slot.
    fn running_workers_of(&self, coordinator: &SessionId) -> u32 {
        let store = self.scheduler.store();
        let of_session = |id: &OrchDispatchId| {
            let dispatch = store.get_orch_dispatch(id).ok().flatten()?;
            let run = store.get_orch_run(&dispatch.run_id).ok().flatten()?;
            (run.coordinator_session_id == *coordinator).then_some(())
        };
        let workers = self.scheduler.slots().workers();
        let count = workers.iter().filter_map(of_session).count();
        u32::try_from(count).unwrap_or(u32::MAX)
    }

    fn report_disk_blocked(
        &self,
        dispatch: &OrchDispatch,
        free: Option<u64>,
        threshold: u64,
        min_free_disk_gb: u64,
        workspace_root: &Path,
    ) {
        if !self.orchestration_workers.mark_disk_blocked(&dispatch.id) {
            return;
        }
        self.log.log(
            "orch_worker_disk_blocked",
            json!({
                "dispatch_id": dispatch.id.as_str(),
                "task_id": dispatch.task_id.as_str(),
                "free_bytes": free,
                "threshold_bytes": threshold,
            }),
        );
        if free.is_none() {
            self.log.log(
                "worker_disk_probe_failed",
                json!({ "dispatch_id": dispatch.id.as_str() }),
            );
        }
        let free_text = free.map_or_else(
            || "unknown (probe failed)".to_string(),
            |bytes| format!("{:.1}", bytes as f64 / (1024.0 * 1024.0 * 1024.0)),
        );
        let probe = format!(
            "{}, {}",
            self.profile_root.root().display(),
            workspace_root.display()
        );
        let draft = crate::orchestration::mailbox::SendMessage {
            run_id: dispatch.run_id.clone(),
            from: "system".to_string(),
            sender_dispatch_id: Some(dispatch.id.clone()),
            to: format!("run:{}", dispatch.run_id.as_str()),
            kind: OrchMessageKind::Status,
            subject: "worker waiting for free disk".to_string(),
            body: format!(
                "dispatch {} for task {} stays pending: free disk {} GB < threshold {} GB \
                 (probe: {}). It will start automatically when disk space is available; \
                 no retry is needed.",
                dispatch.id, dispatch.task_id, free_text, min_free_disk_gb, probe
            ),
            thread_id: None,
        };
        match crate::orchestration::mailbox::send_message(
            self.scheduler.store(),
            &draft,
            &crate::orchestration::mailbox::SendOptions::default(),
            SafeU64::new(u64::try_from(windagent_store::now_ms().max(0)).unwrap_or(0)),
        ) {
            Ok(message) => self.orchestration_wake.notify_message(&message),
            Err(error) => self.log.log(
                "orch_worker_disk_mail_failed",
                json!({
                    "dispatch_id": dispatch.id.as_str(),
                    "error": error.to_string(),
                }),
            ),
        }
    }

    fn launch_worker_slot(
        self: &Arc<Self>,
        dispatch: OrchDispatch,
        holder: Option<crate::actors::ExclusiveHolderGuard>,
    ) {
        let dispatch_id = dispatch.id.clone();
        if !self.orchestration_workers.try_reserve(&dispatch_id) {
            drop(holder);
            return;
        }
        let parent = self.orchestration_workers.parent_of(&dispatch_id);
        let slots = self.scheduler.slots();
        let Some(mut guard) = slots.try_acquire() else {
            drop(holder);
            self.orchestration_workers.release_scheduled(&dispatch_id);
            return;
        };
        crate::scheduler::ParallelSlots::bind(
            &mut guard,
            crate::scheduler::SlotKey::Worker(dispatch_id.clone()),
        );
        self.orchestration_workers.clear_disk_blocked(&dispatch_id);
        let state = Arc::clone(self);
        tokio::spawn(async move {
            crate::orchestration::workers::launch_reserved(
                &state,
                dispatch_id,
                parent,
                guard,
                holder,
            )
            .await;
        });
    }

    fn claim_run_slot(&self, workspace_busy: &(dyn Fn(&WorkspaceId) -> bool + Sync)) -> bool {
        let slots = self.scheduler.slots();
        let Some(mut guard) = slots.try_acquire() else {
            return false;
        };
        match self.scheduler.claim_next(workspace_busy) {
            Ok(Some(claimed)) => {
                let run_id = claimed.run.id.clone();
                crate::scheduler::ParallelSlots::bind(
                    &mut guard,
                    crate::scheduler::SlotKey::Run(run_id),
                );
                self.scheduler.spawn_executor(claimed, Some(guard));
                true
            }
            Ok(None) => false,
            Err(error) => {
                self.log.log(
                    "scheduler_tick_failed",
                    json!({ "error": error.to_string() }),
                );
                false
            }
        }
    }

    /// PH22: `company.enabled && company.orchestration_core` and the
    /// one-way migration marker is applied.
    #[must_use]
    pub fn company_core_enabled(&self) -> bool {
        let enabled = self
            .settings_snapshot()
            .company
            .as_ref()
            .is_some_and(|company| company.enabled && company.orchestration_core);
        enabled && self.company_core_active.load(Ordering::SeqCst)
    }

    /// PH22: true when the migration marker is applied (regardless of the
    /// current flag); used to block the legacy path until a backup restore.
    #[must_use]
    pub fn company_migration_applied(&self) -> bool {
        self.company_core_active.load(Ordering::SeqCst)
            || crate::scheduler::company_orch::old_path_blocked(self.scheduler.store())
                .unwrap_or(false)
    }

    pub fn set_company_core_active(&self, active: bool) {
        self.company_core_active.store(active, Ordering::SeqCst);
    }

    /// Orchestration workers/pump/wake are active when either the
    /// orchestration core is enabled or company runs on the core.
    #[must_use]
    pub fn orchestration_runtime_enabled(&self) -> bool {
        self.settings_snapshot().effective_orchestration_enabled() || self.company_core_enabled()
    }

    pub fn recovery_view(&self) -> RecoveryView {
        self.recovery
            .read()
            .map(|view| view.clone())
            .unwrap_or_default()
    }

    fn set_recovery(&self, phase: &str, done: u64, total: u64) {
        if let Ok(mut view) = self.recovery.write() {
            *view = RecoveryView {
                phase: phase.to_string(),
                done,
                total,
            };
        }
    }

    pub fn workspace(&self, id: &WorkspaceId) -> Option<Arc<WorkspaceActor>> {
        self.workspaces
            .read()
            .ok()
            .and_then(|workspaces| workspaces.get(id).cloned())
    }

    pub fn session(&self, id: &SessionId) -> Option<Arc<SessionActor>> {
        self.sessions
            .read()
            .ok()
            .and_then(|sessions| sessions.get(id).cloned())
    }

    pub fn register_session(&self, actor: Arc<SessionActor>) {
        if let Ok(mut sessions) = self.sessions.write() {
            sessions.insert(actor.session.id().clone(), actor);
        }
    }

    pub fn unregister_session(&self, id: &SessionId) {
        if let Ok(mut sessions) = self.sessions.write() {
            sessions.remove(id);
        }
    }

    /// Refreshes registered MCP tools and policy rules on every loaded session.
    pub async fn refresh_sessions_mcp(&self) {
        let sessions: Vec<Arc<SessionActor>> = self
            .sessions
            .read()
            .map(|sessions| sessions.values().cloned().collect())
            .unwrap_or_default();
        for actor in sessions {
            self.mcp.refresh_session(&actor.session).await;
        }
    }

    pub fn records(&self) -> Vec<WorkspaceRecord> {
        self.registry_records
            .read()
            .map(|records| records.clone())
            .unwrap_or_default()
    }

    pub fn record(&self, id: &WorkspaceId) -> Option<WorkspaceRecord> {
        self.records()
            .into_iter()
            .find(|record| &record.workspace_id == id)
    }

    pub fn set_storage_mode(&self, id: &WorkspaceId, mode: StorageMode) -> io::Result<()> {
        let mut records = self
            .registry_records
            .write()
            .map_err(|_| io::Error::other("workspace registry is poisoned"))?;
        if let Some(record) = records.iter_mut().find(|record| &record.workspace_id == id) {
            record.storage_mode = mode;
        }
        save_workspace_records(&self.profile_root, &records)
    }

    /// Upserts a workspace in `config/workspaces.json` and (when ready) the
    /// index.
    pub async fn upsert_workspace_record(&self, record: WorkspaceRecord) -> io::Result<()> {
        {
            let mut records = self
                .registry_records
                .write()
                .map_err(|_| io::Error::other("workspace registry is poisoned"))?;
            match records
                .iter_mut()
                .find(|existing| existing.workspace_id == record.workspace_id)
            {
                Some(existing) => *existing = record.clone(),
                None => records.push(record.clone()),
            }
            save_workspace_records(&self.profile_root, &records)?;
        }
        if let Some(access) = self.index.try_access().await {
            let info = windagent_store::WorkspaceInfo {
                id: record.workspace_id.clone(),
                root: record.root.clone(),
                name: record.name.clone(),
                storage_mode: record.storage_mode,
                last_opened: record.last_opened,
            };
            access
                .writer
                .upsert_workspace(info)
                .map_err(io::Error::other)?;
        }
        Ok(())
    }

    pub fn open_workspace_from_registry(
        &self,
        id: &WorkspaceId,
    ) -> Result<Arc<Workspace>, windagent_workspace::WorkspaceError> {
        let record = self
            .record(id)
            .ok_or_else(|| windagent_workspace::WorkspaceError::NotFound(id.to_string()))?;
        self.registry.open(record.root)
    }

    pub async fn ensure_workspace(
        self: &Arc<Self>,
        id: &WorkspaceId,
    ) -> Result<Arc<WorkspaceActor>, ErrorCode> {
        if let Some(actor) = self.workspace(id) {
            return Ok(actor);
        }
        let record = self.record(id).ok_or(ErrorCode::NotFound)?;
        let workspace = self
            .registry
            .open(&record.root)
            .map_err(|error| error.error_code())?;
        let actor = WorkspaceActor::open(Arc::clone(self), workspace, record.storage_mode).await?;
        let mut workspaces = self.workspaces.write().map_err(|_| ErrorCode::Internal)?;
        Ok(Arc::clone(workspaces.entry(id.clone()).or_insert(actor)))
    }

    pub async fn ensure_session(
        self: &Arc<Self>,
        id: &SessionId,
    ) -> Result<Arc<SessionActor>, ErrorCode> {
        if let Some(actor) = self.session(id) {
            return Ok(actor);
        }
        let row = {
            let id = id.clone();
            self.index
                .reader(move |reader| reader.session(&id))
                .await?
                .ok_or(ErrorCode::NotFound)?
        };
        let workspace = self.ensure_workspace(&row.workspace_id).await?;
        let is_shared_vm = crate::vm_session::has_proxy_metadata(Path::new(&row.log_path));
        let actor =
            SessionActor::load_with_options(Arc::clone(self), workspace, row, is_shared_vm).await?;
        let actor = {
            let mut sessions = self.sessions.write().map_err(|_| ErrorCode::Internal)?;
            match sessions.get(id) {
                Some(existing) => return Ok(Arc::clone(existing)),
                None => {
                    sessions.insert(id.clone(), Arc::clone(&actor));
                    actor
                }
            }
        };
        actor.start_indexer();
        if is_shared_vm {
            // G7 P5: phiên máy ảo dùng chung — gắn lại proxy + bù sự kiện (không hủy lượt).
            if let Err(error) = self.vm_sessions.reattach_session(self, &actor).await {
                eprintln!(
                    "windagent-runtime-host: gắn lại proxy máy ảo dùng chung cho phiên {} lỗi: {error}",
                    actor.session.id().as_str()
                );
            }
        } else {
            // G6: phiên cũ có máy ảo riêng thì gắn lại backend (không boot lại VM).
            self.vm.attach_loaded_session(self, &actor).await;
        }
        Ok(actor)
    }

    pub async fn wait_journals(&self) {
        // Recovery only starts on `initialize`. Without it there is nothing to
        // wait for, so don't stall the caller until the timeout.
        if !self.recovery_started.load(Ordering::SeqCst) {
            return;
        }
        let mut receiver = self.journals_ready.subscribe();
        if *receiver.borrow() {
            return;
        }
        let wait = async {
            while !*receiver.borrow() {
                if receiver.changed().await.is_err() {
                    return;
                }
            }
        };
        tokio::select! {
            biased;
            () = self.shutdown.cancelled() => {}
            _ = tokio::time::timeout(Duration::from_secs(120), wait) => {}
        }
    }

    /// Starts the one startup recovery pass. Idempotent.
    pub fn start_recovery(self: &Arc<Self>) {
        if self
            .recovery_started
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let state = Arc::clone(self);
        tokio::spawn(async move { state.run_recovery().await });
    }

    async fn notify_recovery(&self, phase: &str, done: u64, total: u64) {
        self.set_recovery(phase, done, total);
        self.notify_host_update(windagent_protocol::v3::HostUpdate::RecoveryProgress {
            phase: phase.to_string(),
            done: SafeU64::saturating(done),
            total: SafeU64::saturating(total),
        })
        .await;
    }

    async fn run_recovery(self: Arc<Self>) {
        self.log.log("recovery_started", json!({}));
        // (a) ChangeSet journals before any workspace request.
        self.notify_recovery("journals", 0, 0).await;
        let profile_root = self.profile_root.clone();
        let report =
            tokio::task::spawn_blocking(move || windagent_workspace::recover_all(&profile_root))
                .await;
        match report {
            Ok(Ok(report)) => {
                if !report.errors.is_empty() {
                    self.log.log(
                        "recovery_journal_errors",
                        json!({ "errors": report.errors }),
                    );
                }
                self.notify_recovery("journals", report.journals, report.journals)
                    .await;
            }
            Ok(Err(error)) => {
                self.log.log(
                    "recovery_journals_failed",
                    json!({ "error": error.to_string() }),
                );
            }
            Err(error) => {
                self.log.log(
                    "recovery_journals_failed",
                    json!({ "error": error.to_string() }),
                );
            }
        }
        let profile_root = self.profile_root.clone();
        let _ = tokio::task::spawn_blocking(move || {
            cleanup_terminal_journals(&profile_root, JOURNAL_RETENTION_DAYS)
        })
        .await;
        self.journals_ready.send_replace(true);

        // (b) index check and background rebuild.
        #[cfg(debug_assertions)]
        if let Some(delay_ms) = test_index_delay_ms() {
            self.index.set_state("rebuilding", 0);
            self.notify_host_update(windagent_protocol::v3::HostUpdate::IndexRebuild {
                state: "running".to_string(),
                progress: SafeU64::new(0),
            })
            .await;
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        }
        let index_path = self.profile_root.index_path();
        let dirty_marker = shutdown_marker_path(&index_path);
        let needs = dirty_marker.exists() || needs_rebuild(&index_path).unwrap_or(true);
        let log_dirs = self.log_dirs();
        if needs {
            self.index.set_state("rebuilding", 0);
            self.notify_host_update(windagent_protocol::v3::HostUpdate::IndexRebuild {
                state: "running".to_string(),
                progress: SafeU64::new(0),
            })
            .await;
            let (progress_tx, mut progress_rx) =
                mpsc::unbounded_channel::<windagent_store::index::RebuildProgress>();
            let forward_state = Arc::clone(&self);
            let forward = tokio::spawn(async move {
                while let Some(progress) = progress_rx.recv().await {
                    let percent = if progress.total == 0 {
                        0
                    } else {
                        progress
                            .done
                            .saturating_mul(100)
                            .checked_div(progress.total)
                            .unwrap_or(0)
                            .min(100) as u64
                    };
                    forward_state.index.set_state("rebuilding", percent);
                    forward_state
                        .notify_host_update(windagent_protocol::v3::HostUpdate::IndexRebuild {
                            state: "running".to_string(),
                            progress: SafeU64::saturating(percent),
                        })
                        .await;
                }
            });
            let rebuild_path = index_path.clone();
            let result = tokio::task::spawn_blocking(move || {
                let job = rebuild(&rebuild_path, &log_dirs, move |progress| {
                    let _ = progress_tx.send(progress);
                })?;
                job.wait()
            })
            .await;
            let _ = forward.await;
            match result {
                Ok(Ok(())) => match IndexWriter::open(&index_path) {
                    Ok(writer) => self.index.set_ready(Arc::new(IndexAccess {
                        writer: Arc::new(writer),
                        path: index_path.clone(),
                    })),
                    Err(error) => self.index.set_failed(error.to_string()),
                },
                Ok(Err(error)) => {
                    self.log.log(
                        "index_rebuild_failed",
                        json!({ "error": error.to_string() }),
                    );
                    self.index.set_failed(error.to_string());
                }
                Err(error) => {
                    self.log.log(
                        "index_rebuild_failed",
                        json!({ "error": error.to_string() }),
                    );
                    self.index.set_failed(error.to_string());
                }
            }
        } else if self.index.try_access().await.is_none() {
            match IndexWriter::open(&index_path) {
                Ok(writer) => self.index.set_ready(Arc::new(IndexAccess {
                    writer: Arc::new(writer),
                    path: index_path.clone(),
                })),
                Err(error) => self.index.set_failed(error.to_string()),
            }
        }
        if self.index.try_access().await.is_some() {
            // The index is ready and caught up (rebuilt if the previous
            // shutdown could not finish projecting); the marker is no longer
            // needed.
            let _ = std::fs::remove_file(&dirty_marker);
        }
        if let Some(access) = self.index.try_access().await {
            // A rebuild is a pure log projection; the workspace registry is
            // host metadata and must be restored afterwards.
            for record in self.records() {
                let info = windagent_store::WorkspaceInfo {
                    id: record.workspace_id.clone(),
                    root: record.root.clone(),
                    name: record.name.clone(),
                    storage_mode: record.storage_mode,
                    last_opened: record.last_opened,
                };
                if let Err(error) = access.writer.upsert_workspace(info) {
                    self.log.log(
                        "workspace_upsert_failed",
                        json!({ "error": error.to_string() }),
                    );
                }
            }
            let _ = access.writer.flush();
        }
        self.notify_host_update(windagent_protocol::v3::HostUpdate::IndexRebuild {
            state: "ready".to_string(),
            progress: SafeU64::new(100),
        })
        .await;

        // (d) CAS garbage collection, pinned by unreviewed ChangeSets.
        self.collect_garbage().await;
        if !test_credentials_enabled() {
            let gateway = Arc::clone(&self.gateway);
            tokio::spawn(async move {
                let _ = gateway.refresh_openrouter_prices(false).await;
            });
        }
        self.notify_recovery("done", 0, 0).await;
        self.log.log("recovery_done", json!({}));
    }

    fn log_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = vec![self.profile_root.sessions_dir()];
        for record in self.records() {
            if record.storage_mode == StorageMode::Workspace {
                dirs.push(ProfileRoot::workspace_local(Path::new(&record.root)).sessions_dir());
            }
        }
        dirs
    }

    async fn collect_garbage(&self) {
        let Some(index) = self.index.try_access().await else {
            return;
        };
        let path = index.path.clone();
        let objects = self.objects.clone();
        let pinned = tokio::task::spawn_blocking(move || {
            let reader = IndexReader::open(&path).ok()?;
            let mut pinned = HashSet::new();
            for workspace in reader.workspaces().ok()? {
                for changeset in reader.changesets_for_workspace(&workspace.id).ok()? {
                    if matches!(changeset.review_state.as_str(), "kept" | "reverted") {
                        continue;
                    }
                    for file in reader.changeset_files(&changeset.id).ok()? {
                        for hash in [file.pre_hash, file.post_hash].into_iter().flatten() {
                            if let Ok(hash) = Sha256Hex::parse(&hash) {
                                pinned.insert(hash);
                            }
                        }
                    }
                }
            }
            Some(pinned)
        })
        .await
        .ok()
        .flatten();
        let Some(pinned) = pinned else {
            return;
        };
        let _ = tokio::task::spawn_blocking(move || {
            retention::gc(
                &objects,
                &pinned,
                retention::DEFAULT_MAX_AGE_DAYS,
                retention::DEFAULT_MAX_BYTES,
            )
        })
        .await;
    }

    /// Cancels running turns, flushes logs and audit and checkpoints SQLite.
    pub async fn shutdown(&self) {
        self.log.log("shutdown_started", json!({}));
        // Mark the index as possibly behind the logs for the duration of the
        // shutdown. If this process exits before the projection below is
        // committed (deadline, crash or kill), the next start rebuilds the
        // index from the flushed session logs instead of serving a stale
        // projection that misses sessions created just before exit.
        let dirty_marker = shutdown_marker_path(&self.profile_root.index_path());
        if let Some(parent) = dirty_marker.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&dirty_marker, b"shutdown");
        self.shutdown.cancel();
        self.orchestration_tokens.clear();
        self.triggers.stop().await;
        self.assistant.stop(None).await;
        self.loopback.shutdown_all();
        let sessions: Vec<Arc<SessionActor>> = self
            .sessions
            .read()
            .map(|sessions| sessions.values().cloned().collect())
            .unwrap_or_default();
        // G7 P5: ngắt proxy máy ảo dùng chung mà KHÔNG dừng lượt đang chạy trong guest.
        let mut shared_ids = HashSet::new();
        for session in &sessions {
            if self.vm_sessions.is_loaded(session.session.id()).await {
                shared_ids.insert(session.session.id().clone());
            }
        }
        self.vm_sessions.detach_all_host_only().await;
        let mut cancels = Vec::new();
        for session in &sessions {
            if !shared_ids.contains(session.session.id()) {
                cancels.push(session.interrupt_running());
            }
        }
        // DES-G3-002: turns get up to ~1.8 s to stop (killing child process
        // trees included) so they finish as interrupted; the rest of the 2 s
        // budget flushes logs. The bridge waits 3 s before killing the host.
        // SessionEnd hooks run concurrently with the turn-cancellation wait
        // (DES-G5-109) so both timeouts fit inside the 2 s budget and the
        // log/audit flushes below still run.
        let session_ends: Vec<_> = sessions
            .iter()
            .map(|session| session.session.fire_session_end_hook())
            .collect();
        let (turns, hooks) = tokio::join!(
            tokio::time::timeout(
                Duration::from_millis(1800),
                futures_util::future::join_all(cancels),
            ),
            tokio::time::timeout(
                Duration::from_millis(1200),
                futures_util::future::join_all(session_ends),
            ),
        );
        let _ = turns;
        let _ = hooks;
        // Durability first, before the best-effort cleanups below (terminal
        // teardown, VM/browser/LSP/MCP shutdown...) that can consume the rest
        // of the shutdown deadline: flush every session log (the source of
        // truth) and project the new events into the index. Wait briefly when
        // the index is still pending/rebuilding (startup rebuild) so a session
        // created during that window is not lost on restart.
        let flushes: Vec<_> = sessions.iter().map(|session| session.flush()).collect();
        let _ = tokio::time::timeout(
            Duration::from_millis(500),
            futures_util::future::join_all(flushes),
        )
        .await;
        let index_deadline = tokio::time::Instant::now() + Duration::from_millis(700);
        let mut index_ok = false;
        if let Ok(Ok(access)) = tokio::time::timeout_at(index_deadline, self.index.access()).await {
            let mut projected = true;
            for session in &sessions {
                let remaining =
                    index_deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    projected = false;
                    break;
                }
                if !tokio::time::timeout(remaining, session.index_now())
                    .await
                    .unwrap_or(false)
                {
                    projected = false;
                    break;
                }
            }
            if projected && access.writer.flush().is_ok() && access.writer.checkpoint().is_ok() {
                index_ok = true;
            }
        }
        // Terminal PTY của mọi phiên phải được đóng trước khi host thoát (tổng
        // hạn ngắn, best-effort; terminal sót trong guest sẽ bị dọn khi nối lại).
        let _ = tokio::time::timeout(
            Duration::from_millis(1000),
            self.vm.close_all_terminals_all_sessions(),
        )
        .await;
        // Nhả cổng listener guestd + cầu gateway của AgentVm mà không dừng OpenVMM.
        let _ = tokio::time::timeout(
            Duration::from_millis(1000),
            self.vm.agent_vm().disconnect_all(),
        )
        .await;
        let _ = tokio::time::timeout(Duration::from_millis(500), self.browser.shutdown()).await;
        self.lsp.shutdown().await;
        let _ = tokio::time::timeout(Duration::from_millis(500), self.mcp.shutdown()).await;
        let _ =
            tokio::time::timeout(Duration::from_millis(500), self.checkpoints.shutdown_all()).await;
        self.supervisor.shutdown();
        let _ = tokio::time::timeout(Duration::from_millis(200), self.audit.flush()).await;
        if let Some(access) = self.index.try_access().await
            && index_ok
            && access.writer.flush().is_ok()
            && access.writer.checkpoint().is_ok()
        {
            // Only drop the marker once the whole shutdown completed and the
            // index projection was flushed and checkpointed; a deadline cut
            // before this point leaves the marker so the next start rebuilds.
            let _ = std::fs::remove_file(&dirty_marker);
        }
        self.log.log("shutdown_done", json!({}));
    }
}

/// Marker written at the start of a graceful shutdown and removed once the
/// index projection has been flushed and checkpointed. A leftover marker
/// forces an index rebuild from the session logs on the next start.
fn shutdown_marker_path(index_path: &std::path::Path) -> std::path::PathBuf {
    index_path.with_file_name("shutdown-pending")
}

#[cfg(debug_assertions)]
fn test_index_delay_ms() -> Option<u64> {
    std::env::var("WINDAGENT_TEST_INDEX_DELAY_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
}
