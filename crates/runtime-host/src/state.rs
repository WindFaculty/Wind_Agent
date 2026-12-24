//! Host-wide state: profile layout, settings, index, audit, catalog and
//! background recovery (DES-G3-002/006, F4c).
//!
//! One [`HostState`] is built per v3 connection and owns every long-lived
//! service. `HostRuntime` keeps the G2 engine for the legacy v2 probe; both
//! share the same profile layout.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;
use windagent_gateway::{
    AutoRoutingConfig, Gateway, GatewayConfig, GatewayPolicy, LoopbackGateway, MemoryCredentials,
    PlatformCredentials, UsageSource,
    catalog::ModelCatalogEntry,
    credentials::CredentialSource,
    providers::is_secure_base_url,
    scheduler::{UsageRecord, UsageSink},
    search::{SearchClient, SearchClientConfig},
};
use windagent_protocol::{
    Profile,
    redaction::{redact_secrets, register_secret},
    v3::{
        ApiCallLogEntry, ApiCallSource, BrowserUpdate, Budget, BudgetScope, CallId, ErrorCode,
        HostSettings, ModelRef, OrchDispatch, OrchDispatchId, OrchIsolation, OrchMessageKind,
        ProviderId, ProvidersTestResult, SafeU64, SessionId, StorageMode, WorkspaceId,
    },
};
use windagent_store::{
    AuditLog, ObjectStore, ProfileRoot, Sha256Hex,
    eventlog::{ModelCallAttempt, ModelCallCaller},
    index::{IndexReader, IndexWriter, ModelCallRow, needs_rebuild, rebuild},
    retention,
};
use windagent_workspace::{Workspace, WorkspaceRegistry, changeset::cleanup_terminal_journals};

use crate::{
    actors::{SessionActor, WorkspaceActor},
    hooks::HookApprovalStore,
    memory::HostPaths,
    memory_service::MemoryExtractor,
    supervisor::ProcessSupervisor,
};

/// Period before terminal journals are deleted (F2 note: 7 days).
pub const JOURNAL_RETENTION_DAYS: u64 = 7;
/// Upper bound for `settings.max_steps`.
pub const MAX_STEPS_LIMIT: u64 = 10_000;
/// Upper bound for `settings.command_timeout_s`.
pub const COMMAND_TIMEOUT_LIMIT_S: u64 = 1800;
/// Upper bound for `settings.ui_layout` (64 KiB).
pub const UI_LAYOUT_LIMIT_BYTES: usize = 64 * 1024;
const AUTO_MODEL_DEADLINE_MS_RANGE: std::ops::RangeInclusive<u64> = 50..=5000;
const BROWSER_MAX_STEPS_RANGE: std::ops::RangeInclusive<u64> = 1..=200;
const MAX_HOST_LOG_BYTES: u64 = 10 * 1024 * 1024;
const HOST_LOG_BACKUPS: usize = 6;
const MAX_RECENT_API_CALLS: usize = 500;
/// Default first-byte timeout for interactive host model calls (headers + first
/// stream chunk combined) so a stalled endpoint does not hang for 200+ seconds.
const DEFAULT_HOST_FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(35);
/// Per-candidate attempt cap aligned with ADR-G4-002 (2 attempts before failing
/// or failing over to the next candidate).
const DEFAULT_HOST_MAX_ATTEMPTS: u32 = 2;
const SETTINGS_FILE: &str = "settings.json";
const WORKSPACES_FILE: &str = "workspaces.json";

/// One workspace as persisted in `config/workspaces.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceRecord {
    pub workspace_id: WorkspaceId,
    pub root: String,
    pub name: String,
    pub storage_mode: StorageMode,
    pub last_opened: i64,
}

/// Redacted rotating host log (`logs/host-<date>.log`, 7 × 10 MB).
pub struct HostLog {
    directory: PathBuf,
    state: Mutex<LogState>,
}

#[derive(Default)]
struct LogState {
    file: Option<fs::File>,
    name: String,
    size: u64,
}

impl HostLog {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            state: Mutex::new(LogState::default()),
        }
    }

    /// Appends one redacted JSON line. Logging never fails the caller.
    pub fn log(&self, event: &str, fields: serde_json::Value) {
        let mut entry = json!({ "ts": windagent_store::now_ms(), "event": event });
        if let (Some(target), Some(source)) = (entry.as_object_mut(), fields.as_object()) {
            for (key, value) in source {
                target.insert(key.clone(), value.clone());
            }
        }
        let Ok(serialized) = serde_json::to_string(&entry) else {
            return;
        };
        let (redacted, _) = redact_secrets(&serialized);
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let today = date_stamp();
        if state.file.is_none() || state.name != today {
            drop(state.file.take());
            let mut size = state.size;
            let file = open_log_file(&self.directory, &today, &mut size);
            state.size = size;
            state.file = file;
            state.name = today;
        }
        if state.size >= MAX_HOST_LOG_BYTES {
            drop(state.file.take());
            rotate_logs(&self.directory, &state.name);
            let mut size = state.size;
            let file = open_log_file(&self.directory, &state.name, &mut size);
            state.size = size;
            state.file = file;
        }
        let Some(file) = state.file.as_mut() else {
            return;
        };
        if writeln_line(file, &redacted).is_ok() {
            state.size = state
                .size
                .saturating_add(redacted.len() as u64)
                .saturating_add(1);
        }
    }
}

fn writeln_line(file: &mut fs::File, line: &str) -> io::Result<()> {
    file.write_all(line.as_bytes())?;
    file.write_all(b"\n")?;
    file.flush()
}

/// UTC `YYYY-MM-DD` from days since the Unix epoch.
fn date_stamp() -> String {
    let days = windagent_store::now_ms().max(0) as u64 / 86_400_000;
    civil_date(days)
}

fn civil_date(days_since_epoch: u64) -> String {
    // Howard Hinnant's civil_from_days.
    let z = days_since_epoch as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

fn open_log_file(directory: &Path, name: &str, size: &mut u64) -> Option<fs::File> {
    fs::create_dir_all(directory).ok()?;
    let path = directory.join(format!("host-{name}.log"));
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok()?;
    *size = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    Some(file)
}

fn rotate_logs(directory: &Path, name: &str) {
    let base = format!("host-{name}");
    let _ = fs::remove_file(directory.join(format!("{base}.{HOST_LOG_BACKUPS}.log")));
    for index in (1..HOST_LOG_BACKUPS).rev() {
        let from = directory.join(format!("{base}.{index}.log"));
        let to = directory.join(format!("{base}.{}.log", index + 1));
        if from.exists() {
            let _ = fs::rename(from, to);
        }
    }
    let current = directory.join(format!("{base}.log"));
    let _ = fs::rename(current, directory.join(format!("{base}.1.log")));
}

enum IndexStatus {
    Pending,
    Ready(Arc<IndexAccess>),
    Failed(String),
}

/// One open index writer plus the path readers should open.
pub struct IndexAccess {
    pub writer: Arc<IndexWriter>,
    pub path: PathBuf,
}

/// Lazily available index. Recovery opens it after a rebuild; handlers wait.
pub struct IndexHandle {
    status: RwLock<IndexStatus>,
    notify: Notify,
    state: RwLock<String>,
    progress: AtomicU64,
}

impl Default for IndexHandle {
    fn default() -> Self {
        Self {
            status: RwLock::new(IndexStatus::Pending),
            notify: Notify::new(),
            state: RwLock::new("unknown".to_string()),
            progress: AtomicU64::new(0),
        }
    }
}

impl IndexHandle {
    pub fn set_ready(&self, access: Arc<IndexAccess>) {
        if let Ok(mut status) = self.status.write() {
            *status = IndexStatus::Ready(access);
        }
        self.set_state("ready", 100);
        self.notify.notify_waiters();
    }

    pub fn set_failed(&self, reason: String) {
        if let Ok(mut status) = self.status.write() {
            *status = IndexStatus::Failed(reason);
        }
        self.set_state("error", 0);
        self.notify.notify_waiters();
    }

    pub fn set_state(&self, state: &str, progress: u64) {
        if let Ok(mut current) = self.state.write() {
            *current = state.to_string();
        }
        self.progress.store(progress, Ordering::SeqCst);
    }

    pub fn state(&self) -> (String, u64) {
        (
            self.state
                .read()
                .map(|state| state.clone())
                .unwrap_or_else(|_| "unknown".to_string()),
            self.progress.load(Ordering::SeqCst),
        )
    }

    /// Returns the ready index, waiting for a background rebuild when needed.
    pub async fn access(&self) -> Result<Arc<IndexAccess>, ErrorCode> {
        loop {
            {
                let status = self.status.read().map_err(|_| ErrorCode::Internal)?;
                match &*status {
                    IndexStatus::Ready(access) => return Ok(Arc::clone(access)),
                    IndexStatus::Failed(reason) => {
                        eprintln!("windagent-runtime-host: index unavailable: {reason}");
                        return Err(ErrorCode::Internal);
                    }
                    IndexStatus::Pending => {}
                }
            }
            self.notify.notified().await;
        }
    }

    pub async fn try_access(&self) -> Option<Arc<IndexAccess>> {
        match &*self.status.read().ok()? {
            IndexStatus::Ready(access) => Some(Arc::clone(access)),
            _ => None,
        }
    }

    pub async fn reader<T, F>(&self, query: F) -> Result<T, ErrorCode>
    where
        T: Send + 'static,
        F: FnOnce(&IndexReader) -> Result<T, windagent_store::StoreError> + Send + 'static,
    {
        let access = self.access().await?;
        let path = access.path.clone();
        tokio::task::spawn_blocking(move || {
            let reader = IndexReader::open(&path).map_err(|error| {
                eprintln!("windagent-runtime-host: cannot open index reader: {error}");
                ErrorCode::Internal
            })?;
            query(&reader).map_err(|error| {
                eprintln!("windagent-runtime-host: index query failed: {error}");
                ErrorCode::Internal
            })
        })
        .await
        .map_err(|_| ErrorCode::Internal)?
    }
}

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
    pub profile: Profile,
    pub paths: HostPaths,
    pub profile_root: ProfileRoot,
    pub objects: ObjectStore,
    /// Nhật ký hoạt động của máy chủ và các máy ảo trong hồ sơ này.
    pub vm_activities: Arc<windagent_vm_activity::ActivityStore>,
    pub audit: Arc<AuditLog>,
    pub gateway: Arc<Gateway>,
    pub loopback: Arc<LoopbackGateway>,
    pub credentials: Arc<dyn CredentialSource>,
    pub test_credentials: Option<Arc<MemoryCredentials>>,
    pub registry: Arc<WorkspaceRegistry>,
    pub registry_records: RwLock<Vec<WorkspaceRecord>>,
    pub workspaces: RwLock<HashMap<WorkspaceId, Arc<WorkspaceActor>>>,
    pub sessions: RwLock<HashMap<SessionId, Arc<SessionActor>>>,
    pub settings: RwLock<HostSettings>,
    pub settings_lock: tokio::sync::Mutex<()>,
    /// Serialises worktree merges across sub-agent children.
    pub subagent_lock: tokio::sync::Mutex<()>,
    /// Serializes attempt finalization with manager rollback and cancellation.
    pub(crate) run_mutation_lock: tokio::sync::Mutex<()>,
    pub index: Arc<IndexHandle>,
    pub log: Arc<HostLog>,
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
    pub shutdown: CancellationToken,
    notifier: RwLock<Option<crate::rpc::Notifier>>,
    journals_ready: tokio::sync::watch::Sender<bool>,
    recovery: RwLock<RecoveryView>,
    recovery_started: AtomicBool,
    /// `call_id → session_id`, filled from `model_call_started` notifications.
    pub usage_calls: Arc<Mutex<HashMap<CallId, SessionId>>>,
    /// In-memory ring buffer of recent provider API calls (model calls, probes,
    /// catalog refreshes and non-session calls) for real-time log inspection.
    pub recent_api_calls: Mutex<VecDeque<ApiCallLogEntry>>,
    /// Last `provider.test` result per provider, kept across restarts.
    pub provider_probes: crate::provider_probes::ProviderProbeStore,
    /// Opt-in per-step stream retry budget for agent sessions
    /// (`WINDAGENT_AGENT_STREAM_RETRY_BUDGET_SECS`).
    pub agent_stream_retry_budget: Option<Duration>,
    /// Dịch vụ máy ảo agent (G6, ADR-G6-001).
    pub vm: Arc<crate::vm::VmService>,
    /// Proxy phía host cho các phiên chạy trong máy ảo dùng chung (G7 P5).
    pub vm_sessions: Arc<crate::vm_session::VmSessionManager>,
    /// Trợ lý ảo Gemini 4 Live.
    pub assistant: Arc<crate::assistant::AssistantService>,
    /// Quyền đọc/thao tác ứng dụng Windows cho worker orchestration (FW6).
    pub worker_desktop: Arc<crate::assistant::worker_desktop::WorkerDesktop>,
}

impl HostState {
    pub fn new(paths: HostPaths) -> io::Result<Arc<Self>> {
        let profile_root = ProfileRoot::new(
            paths
                .config_dir
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| paths.config_dir.clone()),
        );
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
        let audit = Arc::new(
            AuditLog::open(profile_root.clone())
                .map_err(|error| io::Error::other(error.to_string()))?,
        );
        let objects = ObjectStore::new(&profile_root);
        let test_credentials =
            test_credentials_enabled().then(|| Arc::new(MemoryCredentials::new()));
        let credentials: Arc<dyn CredentialSource> = match &test_credentials {
            Some(memory) => Arc::clone(memory) as Arc<dyn CredentialSource>,
            None => Arc::new(PlatformCredentials::new(paths.profile)),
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
            objects.clone(),
        ));
        let ledger = crate::budget::HostBudgetLedger::open(&profile_root.budget_ledger_path())?;
        let mut gateway_config = GatewayConfig::new(
            profile_root.catalog_dir().join("models.user.json"),
            paths.profile,
        )
        .with_ledger(ledger)
        .with_routing(settings.routing.clone())
        .with_policy(gateway_policy(&settings))
        .with_event_sink(Arc::new(HostDiagnosticEventSink::new(
            profile_root.logs_dir().join("gateway-events.jsonl"),
        )))
        .with_auto_model(settings.auto_model.clone())
        .with_auto_routing(crate::auto_routing::load_auto_routing(
            &crate::auto_routing::auto_routing_path(&profile_root),
        ))
        .with_budgets(settings.budgets.clone())
        .with_price_cache_path(profile_root.cache_dir().join("openrouter-prices.json"))
        .with_rate_limits_path(profile_root.root().join("usage").join("rate_limits.json"));
        let idle_timeout_env = read_env_duration_secs(ENV_GATEWAY_IDLE_TIMEOUT_SECS, false);
        if let Some(idle_timeout) = idle_timeout_env {
            gateway_config = gateway_config.with_idle_timeout(idle_timeout);
        }
        let default_first_byte = idle_timeout_env.map_or(DEFAULT_HOST_FIRST_BYTE_TIMEOUT, |idle| {
            DEFAULT_HOST_FIRST_BYTE_TIMEOUT.min(idle)
        });
        let first_byte_timeout = read_env_duration_secs(ENV_GATEWAY_FIRST_BYTE_TIMEOUT_SECS, false)
            .unwrap_or(default_first_byte);
        gateway_config = gateway_config
            .with_first_byte_timeout(first_byte_timeout)
            .with_max_attempts(DEFAULT_HOST_MAX_ATTEMPTS);
        if let Some(retry_budget) = read_env_duration_secs(ENV_GATEWAY_RETRY_BUDGET_SECS, true) {
            gateway_config = gateway_config.with_retry_budget(retry_budget);
        }
        let agent_stream_retry_budget =
            read_env_duration_secs(ENV_AGENT_STREAM_RETRY_BUDGET_SECS, true);
        #[cfg(debug_assertions)]
        {
            if let Ok(base) = std::env::var("WINDAGENT_TEST_OLLAMA_BASE")
                && !base.trim().is_empty()
                && is_secure_base_url(base.trim())
            {
                gateway_config = gateway_config.with_ollama_base_url(base.trim());
            }
            if let Ok(url) = std::env::var("WINDAGENT_TEST_OPENROUTER_PRICES_URL")
                && !url.trim().is_empty()
                && is_secure_base_url(url.trim())
            {
                gateway_config = gateway_config.with_openrouter_prices_url(url.trim());
            }
            if std::env::var("WINDAGENT_TEST_DISABLE_GPU_PROBE")
                .map(|value| value == "1")
                .unwrap_or(false)
            {
                gateway_config = gateway_config.with_gpu_probe(false);
            }
        }
        let gateway = Gateway::new(
            gateway_config,
            Arc::clone(&credentials),
            Arc::new(HostUsageSink { tx: usage_tx }),
        )
        .map_err(|error| io::Error::other(error.to_string()))?;
        // Apply persisted exclusions and manual rate limits before any session can start.
        apply_model_selection(&gateway, &settings);
        gateway.configure_rate_limits(&settings.rate_limits);
        if let Some(driver) = settings
            .browser
            .as_ref()
            .and_then(|browser| browser.driver_decision.as_ref())
            && driver.backend == windagent_protocol::v3::DecisionBackend::Ollama
        {
            gateway.track_decision_model(&driver.model);
        }
        let gateway = Arc::new(gateway);
        let browser_search: Arc<dyn windagent_gateway::search::BrowserSearchBackend> = Arc::new(
            windagent_agent::tools::BrowserManagerSearchBackend::new(Arc::clone(&browser)),
        );
        let search_config = SearchClientConfig::default()
            .with_gemini_state_path(
                profile_root
                    .root()
                    .join("usage")
                    .join("gemini_search_quota.json"),
            )
            .with_browser(Arc::clone(&browser_search));
        let search_client = Arc::new(SearchClient::with_config(
            Arc::clone(&credentials),
            search_config,
        ));
        let loopback = Arc::new(LoopbackGateway::with_search(
            Arc::clone(&gateway),
            search_client,
            settings.web_search.clone(),
        ));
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
            paths.profile,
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
        let usage_calls = Arc::new(Mutex::new(HashMap::new()));
        let vm_service = Arc::new(crate::vm::VmService::from_settings(
            &settings,
            profile_root.root(),
        ));
        let host_log = Arc::new(HostLog::new(profile_root.logs_dir()));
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
        let shutdown = CancellationToken::new();
        let checkpoints = Arc::new(crate::checkpoints::CheckpointManager::new(
            profile_root.clone(),
            Arc::clone(&audit),
            Arc::clone(&host_log),
            shutdown.clone(),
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
        let vm_activities = crate::vm_activity::open(profile_root.root(), objects.clone())?;
        let state = Arc::new(Self {
            profile: paths.profile,
            paths,
            profile_root: profile_root.clone(),
            objects,
            vm_activities,
            audit: Arc::clone(&audit),
            gateway,
            loopback,
            credentials,
            test_credentials,
            registry,
            registry_records: RwLock::new(records),
            workspaces: RwLock::new(HashMap::new()),
            sessions: RwLock::new(HashMap::new()),
            settings: RwLock::new(settings),
            settings_lock: tokio::sync::Mutex::new(()),
            subagent_lock: tokio::sync::Mutex::new(()),
            run_mutation_lock: tokio::sync::Mutex::new(()),
            index: Arc::new(IndexHandle::default()),
            log: host_log,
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
            shutdown,
            notifier: RwLock::new(None),
            journals_ready: tokio::sync::watch::channel(false).0,
            recovery: RwLock::new(RecoveryView::default()),
            recovery_started: AtomicBool::new(false),
            usage_calls: Arc::clone(&usage_calls),
            recent_api_calls: Mutex::new(VecDeque::new()),
            provider_probes: crate::provider_probes::ProviderProbeStore::load(
                profile_root.root().join("provider_probes.json"),
            ),
            agent_stream_retry_budget,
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
        let routing_calls = Arc::clone(&usage_calls);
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
                        .map(|code| code.default_message().to_string())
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
        let worker_host = Arc::downgrade(&state);
        let resolve_worker = Arc::new(move |session_id: &str, session_title: Option<&str>| {
            worker_host
                .upgrade()
                .and_then(|state| state.host_activity_worker(session_id, session_title))
        }) as crate::vm_activity::WorkerResolver;
        state.audit.add_sink(crate::vm_activity::sink(
            Arc::clone(&state.vm_activities),
            resolve_worker,
        ));
        Ok(state)
    }

    /// Tên việc ghi kèm hoạt động của một lệnh host: tên task của worker điều
    /// phối, nếu không có thì tên phiên.
    fn host_activity_worker(
        &self,
        session_id: &str,
        session_title: Option<&str>,
    ) -> Option<String> {
        let sid: SessionId = session_id.to_owned().into();
        if let Some(executor) = self.orchestration_workers.lookup_session(&sid) {
            let store = self.scheduler.store();
            if let Ok(Some(dispatch)) = store.get_orch_dispatch(&executor.dispatch_id)
                && let Ok(Some(task)) = store.get_orch_task(&dispatch.task_id)
            {
                let title = task.title.trim();
                if !title.is_empty() {
                    return Some(redact_secrets(title).0);
                }
            }
        }
        let title = self
            .session(&sid)
            .and_then(|actor| actor.session.title().ok())
            .or_else(|| session_title.map(str::to_owned))?;
        let title = strip_worker_prefix(title.trim());
        (!title.is_empty()).then(|| redact_secrets(title).0)
    }

    pub fn record_api_call(&self, entry: ApiCallLogEntry) {
        let Ok(mut calls) = self.recent_api_calls.lock() else {
            return;
        };
        if let Some(existing) = calls.iter_mut().find(|item| item.call_id == entry.call_id) {
            *existing = entry;
            return;
        }
        calls.push_front(entry);
        while calls.len() > MAX_RECENT_API_CALLS {
            calls.pop_back();
        }
    }

    pub fn recent_api_calls_snapshot(&self) -> Vec<ApiCallLogEntry> {
        self.recent_api_calls
            .lock()
            .map(|calls| calls.iter().cloned().collect())
            .unwrap_or_default()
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

    pub fn notifier(&self) -> Option<crate::rpc::Notifier> {
        self.notifier.read().ok().and_then(|slot| slot.clone())
    }

    pub fn attach_notifier(&self, notifier: crate::rpc::Notifier) {
        self.scheduler.attach_notifier(notifier.clone());
        if let Ok(mut slot) = self.notifier.write() {
            *slot = Some(notifier);
        }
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

    pub fn seed_rate_limits_from_index(&self) {
        let index_path = self.profile_root.index_path();
        if !index_path.exists() {
            return;
        }
        let Ok(reader) = windagent_store::IndexReader::open(&index_path) else {
            return;
        };
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let day_key = windagent_gateway::pacific_day_key(now_ms);
        let day_start = windagent_gateway::pacific_day_start_ms(now_ms) as i64;
        let Ok(rows) = reader.usage_cost_rows(day_start, i64::MAX) else {
            return;
        };
        let mut by_model: HashMap<(String, String), (u64, u64)> = HashMap::new();
        for row in rows {
            let entry = by_model
                .entry((row.provider_id, row.model_id))
                .or_insert((0, 0));
            entry.0 = entry.0.saturating_add(row.calls);
            entry.1 = entry
                .1
                .saturating_add(row.input_tokens.saturating_add(row.output_tokens));
        }
        let seeded: Vec<_> = by_model
            .into_iter()
            .map(|((p, m), (calls, tokens))| {
                (
                    windagent_protocol::v3::ProviderId::from(p),
                    windagent_protocol::v3::ModelId::from(m),
                    calls,
                    tokens,
                )
            })
            .collect();
        self.gateway.seed_daily_rate_limit_usage(&day_key, &seeded);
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

    pub fn settings_snapshot(&self) -> HostSettings {
        self.settings
            .read()
            .map(|settings| settings.clone())
            .unwrap_or_else(|_| default_settings())
    }

    /// Validates, saves (revision-guarded) and applies the automatic-model
    /// routing config (`model.auto.set`).
    pub fn save_auto_routing(
        &self,
        expected_revision: Option<u64>,
        next: AutoRoutingConfig,
    ) -> Result<AutoRoutingConfig, crate::auto_routing::AutoRoutingError> {
        let saved = crate::auto_routing::save_auto_routing(
            &crate::auto_routing::auto_routing_path(&self.profile_root),
            expected_revision,
            next,
        )?;
        self.gateway.configure_auto_routing(Some(saved.clone()));
        Ok(saved)
    }

    /// The saved automatic-model routing config, if any.
    #[must_use]
    pub fn auto_routing(&self) -> Option<AutoRoutingConfig> {
        self.gateway.auto_routing()
    }

    /// Switches one provider on or off in settings and applies it to the
    /// gateway at once. Disabled providers are skipped by auto, failover and
    /// the model catalogue, and direct calls to them fail with a clear error.
    pub async fn set_provider_enabled(
        &self,
        provider_id: &ProviderId,
        enabled: bool,
    ) -> Result<(), ErrorCode> {
        let _guard = self.settings_lock.lock().await;
        let mut next = self.settings_snapshot();
        next.disabled_providers.retain(|id| id != provider_id);
        if !enabled {
            next.disabled_providers.push(provider_id.clone());
        }
        save_settings(&self.profile_root, &next).map_err(|_| ErrorCode::Internal)?;
        if let Ok(mut slot) = self.settings.write() {
            *slot = next.clone();
        }
        self.gateway
            .configure_disabled_providers(&next.disabled_providers);
        Ok(())
    }

    /// Changes settings under the lock, saves them and applies the model
    /// selection to the gateway (commands that only touch model switches).
    pub async fn update_model_settings(
        &self,
        change: impl FnOnce(&mut HostSettings),
    ) -> Result<HostSettings, ErrorCode> {
        let _guard = self.settings_lock.lock().await;
        let mut next = self.settings_snapshot();
        change(&mut next);
        validate_settings(&next).map_err(|_| ErrorCode::InvalidParams)?;
        save_settings(&self.profile_root, &next).map_err(|_| ErrorCode::Internal)?;
        if let Ok(mut slot) = self.settings.write() {
            *slot = next.clone();
        }
        apply_model_selection(&self.gateway, &next);
        Ok(next)
    }

    /// Writes a host-level API call (provider test, catalogue refresh) into
    /// the usage ledger with `caller = system`.
    pub async fn persist_host_call(&self, entry: &ApiCallLogEntry) {
        let Some(access) = self.index.try_access().await else {
            return;
        };
        let _ = access.writer.insert_model_call(host_call_row(entry));
    }

    /// Stores the outcome of one `provider.test` so it survives a restart.
    pub fn record_provider_probe(
        &self,
        provider_id: &ProviderId,
        result: &ProvidersTestResult,
        error: Option<&str>,
    ) {
        let now = windagent_store::now_ms().max(0) as u64;
        let probe = crate::provider_probes::ProviderProbe {
            provider_id: provider_id.clone(),
            ok: result.ok,
            latency_ms: result.latency_ms.unwrap_or_else(|| SafeU64::new(0)),
            tested_at_ms: SafeU64::saturating(now),
            error: error.map(str::to_string),
            error_code: result.error_code.clone(),
        };
        if let Err(failure) = self.provider_probes.record(probe) {
            self.log
                .log("provider_probe_save_failed", json!({ "error": failure }));
        }
    }

    /// Last probe result of one provider, if it was tested before.
    pub fn provider_probe(
        &self,
        provider_id: &ProviderId,
    ) -> Option<crate::provider_probes::ProviderProbe> {
        self.provider_probes.get(provider_id)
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

    pub(crate) async fn notify_host_update(&self, update: windagent_protocol::v3::HostUpdate) {
        if let Some(notifier) = self.notifier() {
            notifier.notify_host(update).await;
        }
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

pub fn test_credentials_enabled() -> bool {
    cfg!(debug_assertions)
        && std::env::var("WINDAGENT_TEST_CREDENTIALS")
            .map(|value| value == "memory")
            .unwrap_or(false)
}

#[cfg(debug_assertions)]
fn test_index_delay_ms() -> Option<u64> {
    std::env::var("WINDAGENT_TEST_INDEX_DELAY_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
}

/// Ghi sự kiện chẩn đoán gateway (`gw.*`) dạng JSONL có cấu trúc vào thư mục
/// logs của profile; xoay tệp khi vượt 2 MiB để tránh phình ổ đĩa.
struct HostDiagnosticEventSink {
    path: PathBuf,
    write_lock: std::sync::Mutex<()>,
}

impl HostDiagnosticEventSink {
    const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

    fn new(path: PathBuf) -> Self {
        Self {
            path,
            write_lock: std::sync::Mutex::new(()),
        }
    }
}

impl windagent_gateway::DiagnosticEventSink for HostDiagnosticEventSink {
    fn on_event(&self, event: &windagent_gateway::DiagnosticEvent) {
        let Ok(mut line) = serde_json::to_string(event) else {
            return;
        };
        line.push('\n');
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Ok(meta) = std::fs::metadata(&self.path)
            && meta.len() >= Self::MAX_LOG_BYTES
        {
            let rotated = self.path.with_extension("jsonl.1");
            let _ = std::fs::rename(&self.path, rotated);
        }
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            use std::io::Write;
            let _ = file.write_all(line.as_bytes());
        }
    }
}

/// Ánh xạ `HostSettings.routing.policy` sang `GatewayPolicy`; trường vắng mặt
/// giữ mặc định của gateway.
pub(crate) fn gateway_policy(settings: &HostSettings) -> GatewayPolicy {
    let Some(policy) = settings
        .routing
        .as_ref()
        .and_then(|routing| routing.policy.as_ref())
    else {
        return GatewayPolicy::default();
    };
    let defaults = GatewayPolicy::default();
    GatewayPolicy {
        auth_quarantine_cooldown: policy
            .auth_quarantine_cooldown_s
            .map_or(defaults.auth_quarantine_cooldown, |seconds| {
                Duration::from_secs(seconds.get())
            }),
        quota_quarantine_cooldown: policy
            .quota_quarantine_cooldown_s
            .map_or(defaults.quota_quarantine_cooldown, |seconds| {
                Duration::from_secs(seconds.get())
            }),
        max_derived_candidates: policy
            .max_derived_candidates
            .map_or(defaults.max_derived_candidates, |value| {
                usize::try_from(value.get()).unwrap_or(usize::MAX)
            }),
        all_blocked_wait: policy
            .all_blocked_wait_ms
            .map_or(defaults.all_blocked_wait, |millis| {
                Duration::from_millis(millis.get())
            }),
        adaptive_pacing: policy.adaptive_pacing.unwrap_or(defaults.adaptive_pacing),
        pacing_interval: policy
            .pacing_interval_ms
            .map_or(defaults.pacing_interval, |millis| {
                Duration::from_millis(millis.get())
            }),
        max_inflight_per_provider: policy
            .max_inflight_per_provider
            .map_or(defaults.max_inflight_per_provider, |value| {
                usize::try_from(value.get()).unwrap_or(usize::MAX)
            }),
        quality_guard: policy.quality_guard.unwrap_or(defaults.quality_guard),
    }
    .validated()
}

/// Applies the model selection of `settings` to the gateway: exclusions, paid
/// opt-ins (models named by other settings count as opt-in) and disabled
/// providers.
pub(crate) fn apply_model_selection(gateway: &Gateway, settings: &HostSettings) {
    let mut effective_paid = settings.enabled_paid_models.clone();
    if let Some(model) = settings
        .git_ai
        .as_ref()
        .and_then(|git_ai| git_ai.model_ref.as_ref())
        && !effective_paid.contains(model)
    {
        effective_paid.push(model.clone());
    }
    for model in [
        settings
            .look_around
            .as_ref()
            .and_then(|value| value.model.as_ref()),
        settings
            .memory
            .as_ref()
            .and_then(|value| value.upkeep.model.as_ref()),
    ]
    .into_iter()
    .flatten()
    {
        if !effective_paid.contains(model) {
            effective_paid.push(model.clone());
        }
    }
    gateway.configure_model_selection(&settings.disabled_models, &effective_paid);
    gateway.configure_disabled_providers(&settings.disabled_providers);
}

/// Tên phiên worker điều phối có dạng `Worker disp_…: <tên việc>`; chỉ lấy
/// phần tên việc.
fn strip_worker_prefix(title: &str) -> &str {
    if let Some(rest) = title.strip_prefix("Worker disp_")
        && let Some((_, task)) = rest.split_once(": ")
    {
        return task.trim();
    }
    title
}

fn host_call_row(entry: &ApiCallLogEntry) -> ModelCallRow {
    let protocol = match entry.protocol {
        Some(windagent_protocol::v3::Protocol::OpenaiChat) => "openai_chat",
        Some(windagent_protocol::v3::Protocol::OpenaiResponses) => "openai_responses",
        Some(windagent_protocol::v3::Protocol::AnthropicMessages) => "anthropic_messages",
        Some(windagent_protocol::v3::Protocol::GeminiGenerateContent) => "gemini_generate_content",
        Some(windagent_protocol::v3::Protocol::GeminiLive) => "gemini_live",
        Some(windagent_protocol::v3::Protocol::GeminiDecisions) => "gemini_decisions",
        Some(windagent_protocol::v3::Protocol::Ollama) => "ollama",
        None => "openai_chat",
    };
    let source = match entry.source {
        ApiCallSource::ExternalAgent => "external_agent",
        ApiCallSource::Probe => "probe",
        ApiCallSource::Catalog => "catalog",
        ApiCallSource::System => "system",
        ApiCallSource::Internal => "internal",
    };
    let to_i64 = |value: SafeU64| i64::try_from(value.get()).unwrap_or(i64::MAX);
    ModelCallRow {
        call_id: entry.call_id.0.clone(),
        session_id: entry
            .session_id
            .as_ref()
            .map(|id| id.0.clone())
            .unwrap_or_default(),
        turn_id: entry.turn_id.as_ref().map(|id| id.0.clone()),
        provider_id: entry.provider_id.0.clone(),
        model_id: entry.model_id.0.clone(),
        protocol: protocol.to_string(),
        started: to_i64(entry.started_ms),
        first_byte_ms: entry.first_byte_ms.map(|value| value.get()),
        ended: entry.ended_ms.map(to_i64),
        input_tokens: entry.input_tokens.map(|value| value.get()),
        output_tokens: entry.output_tokens.map(|value| value.get()),
        reasoning_tokens: entry.reasoning_tokens.map(|value| value.get()),
        cache_read_tokens: entry.cache_tokens.map(|value| value.get()),
        cache_write_tokens: None,
        error: entry.error.clone(),
        source: source.to_string(),
        caller: Some(ModelCallCaller {
            kind: "system".to_string(),
            name: None,
        }),
        task_kind: None,
        routing: None,
        attempts: Vec::<ModelCallAttempt>::new(),
    }
}

pub fn default_settings() -> HostSettings {
    HostSettings {
        default_execution: None,
        host_permission_mode: None,
        safety_judge: None,
        disabled_models: Vec::new(),
        disabled_providers: Vec::new(),
        enabled_paid_models: Vec::new(),
        default_model: None,
        summary_model: None,
        max_steps: SafeU64::new(windagent_agent::DEFAULT_MAX_STEPS as u64),
        command_timeout_s: SafeU64::new(120),
        deny_path_globs: Vec::new(),
        deny_command_prefixes: Vec::new(),
        worktree_check_command: None,
        external_agents: Vec::new(),
        acp_agents: Vec::new(),
        budgets: Vec::new(),
        rate_limits: Vec::new(),
        routing: None,
        auto_model: None,
        web_search: None,
        browser: None,
        sandbox: None,
        vm: None,
        agent_vm: None,
        ui_layout: None,
        skills: None,
        mcp_servers: None,
        hooks: None,
        memory: None,
        lsp: None,
        checkpoints: None,
        background: None,
        tray: None,
        context: None,
        company: None,
        orchestration: None,
        git_ai: None,
        look_around: None,
        code_graph: None,
        voice: None,
    }
}

fn settings_path(root: &ProfileRoot) -> PathBuf {
    root.config_dir().join(SETTINGS_FILE)
}

fn workspaces_path(root: &ProfileRoot) -> PathBuf {
    root.config_dir().join(WORKSPACES_FILE)
}

/// A scoped budget without `scope_id` cannot match any spend scope.
fn scoped_budget_without_scope_id(budget: &Budget) -> bool {
    matches!(
        budget.scope,
        BudgetScope::Department | BudgetScope::Project | BudgetScope::Employee | BudgetScope::Task
    ) && budget
        .scope_id
        .as_deref()
        .is_none_or(|scope_id| scope_id.trim().is_empty())
}

/// Top-level keys of [`HostSettings`]. Keys outside this list in
/// `settings.json` are ignored when reading and kept when saving.
const SETTINGS_KEYS: &[&str] = &[
    "default_execution",
    "host_permission_mode",
    "safety_judge",
    "disabled_models",
    "disabled_providers",
    "enabled_paid_models",
    "default_model",
    "summary_model",
    "max_steps",
    "command_timeout_s",
    "deny_path_globs",
    "deny_command_prefixes",
    "worktree_check_command",
    "external_agents",
    "acp_agents",
    "budgets",
    "rate_limits",
    "routing",
    "auto_model",
    "web_search",
    "browser",
    "sandbox",
    "vm",
    "agent_vm",
    "ui_layout",
    "skills",
    "mcp_servers",
    "hooks",
    "memory",
    "lsp",
    "checkpoints",
    "code_graph",
    "background",
    "tray",
    "context",
    "company",
    "orchestration",
    "git_ai",
    "look_around",
    "voice",
];

/// The raw settings file as a JSON object; a missing or unreadable file reads as empty.
#[must_use]
pub fn load_settings_raw(root: &ProfileRoot) -> serde_json::Map<String, serde_json::Value> {
    fs::read_to_string(settings_path(root))
        .ok()
        .and_then(
            |raw| match serde_json::from_str::<serde_json::Value>(&raw) {
                Ok(serde_json::Value::Object(object)) => Some(object),
                _ => None,
            },
        )
        .unwrap_or_default()
}

pub fn load_settings(root: &ProfileRoot) -> HostSettings {
    let path = settings_path(root);
    match fs::read_to_string(&path) {
        Ok(raw) => {
            let known: serde_json::Map<String, serde_json::Value> =
                match serde_json::from_str::<serde_json::Value>(&raw) {
                    Ok(serde_json::Value::Object(object)) => object
                        .into_iter()
                        .filter(|(key, _)| SETTINGS_KEYS.contains(&key.as_str()))
                        .collect(),
                    _ => Default::default(),
                };
            match serde_json::from_value::<HostSettings>(serde_json::Value::Object(known)) {
                Ok(mut settings) => {
                    settings.budgets.retain(|budget| {
                        if scoped_budget_without_scope_id(budget) {
                            eprintln!(
                                "windagent-runtime-host: ignoring budget '{}': scope {:?} requires scope_id",
                                budget.id, budget.scope
                            );
                            false
                        } else {
                            true
                        }
                    });
                    settings
                }
                Err(error) => {
                    eprintln!(
                        "windagent-runtime-host: settings file is invalid ({error}); using defaults"
                    );
                    default_settings()
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => default_settings(),
        Err(error) => {
            eprintln!("windagent-runtime-host: cannot read settings: {error}");
            default_settings()
        }
    }
}

pub fn validate_settings(settings: &HostSettings) -> Result<(), String> {
    if let Some(judge) = &settings.safety_judge {
        if !judge
            .block_threshold
            .parse::<f64>()
            .is_ok_and(|p| (0.0..=1.0).contains(&p))
        {
            return Err("Ngưỡng chặn phải nằm trong khoảng từ 0 đến 1.".into());
        }
        if judge.enabled && (judge.model.trim().is_empty() || judge.deadline_ms.get() == 0) {
            return Err("Cần tên model và thời hạn phán xét lớn hơn 0 ms.".into());
        }
    }
    if !(1..=MAX_STEPS_LIMIT).contains(&settings.max_steps.get()) {
        return Err(format!("max_steps phải từ 1 đến {MAX_STEPS_LIMIT}"));
    }
    if !(1..=COMMAND_TIMEOUT_LIMIT_S).contains(&settings.command_timeout_s.get()) {
        return Err(format!(
            "command_timeout_s phải từ 1 đến {COMMAND_TIMEOUT_LIMIT_S}"
        ));
    }
    for agent in &settings.external_agents {
        if agent.agent.trim().is_empty() {
            return Err("external_agents.agent không được rỗng".to_string());
        }
    }
    let mut names = HashSet::new();
    let mut ids = HashSet::new();
    for agent in &settings.acp_agents {
        if agent.name.trim().is_empty() || agent.command.trim().is_empty() {
            return Err("ACP agent cần name và command".to_string());
        }
        if !names.insert(agent.name.trim()) {
            return Err(format!("ACP agent trùng tên: {}", agent.name));
        }
        if let Some(id) = agent.id.as_deref().map(str::trim) {
            if id.is_empty() {
                return Err("ACP agent id không được rỗng".to_string());
            }
            if !ids.insert(id) {
                return Err(format!("ACP agent trùng id: {id}"));
            }
        }
        for var in &agent.env {
            if var.name.trim().is_empty() {
                return Err(format!("ACP agent '{}' có biến env rỗng", agent.name));
            }
            // SEC-G5-106: exactly one of plain value / credential reference;
            // secret-shaped names may only use the credential form.
            match (&var.value, &var.credential) {
                (Some(_), None) => {
                    if windagent_agent::exec::is_scrubbed_variable(std::ffi::OsStr::new(
                        var.name.trim(),
                    )) {
                        return Err(format!(
                            "ACP agent '{}' biến env '{}' có tên dạng bí mật: chỉ được dùng credential",
                            agent.name, var.name
                        ));
                    }
                }
                (None, Some(target)) => {
                    crate::mcp::naming::validate_credential_target(target)?;
                }
                _ => {
                    return Err(format!(
                        "ACP agent '{}' biến env '{}' cần đúng một giá trị value hoặc credential",
                        agent.name, var.name
                    ));
                }
            }
        }
    }
    if settings
        .ui_layout
        .as_ref()
        .is_some_and(|layout| layout.len() > UI_LAYOUT_LIMIT_BYTES)
    {
        return Err(format!("ui_layout vượt quá {UI_LAYOUT_LIMIT_BYTES} byte"));
    }
    if let Some(orchestration) = &settings.orchestration {
        let triggers = &orchestration.triggers;
        crate::scheduler::trigger::webhook::parse_webhook_bind(&triggers.webhook_bind)?;
        if triggers.webhook_port.get() > 65535 {
            return Err("webhook_port phải từ 0 đến 65535".to_string());
        }
        if !(1..=600).contains(&triggers.webhook_rate_limit_per_min.get()) {
            return Err("webhook_rate_limit_per_min phải từ 1 đến 600".to_string());
        }
        if !(1..=3600).contains(&triggers.default_poll_interval_secs.get()) {
            return Err("default_poll_interval_secs phải từ 1 đến 3600".to_string());
        }
    }
    if let Some(git_ai) = &settings.git_ai {
        const GIT_AI_TEMPLATE_LIMIT_BYTES: usize = 16 * 1024;
        if git_ai.commit_message_template.len() > GIT_AI_TEMPLATE_LIMIT_BYTES
            || git_ai.pull_request_template.len() > GIT_AI_TEMPLATE_LIMIT_BYTES
        {
            return Err(format!(
                "git_ai template vượt quá {GIT_AI_TEMPLATE_LIMIT_BYTES} byte"
            ));
        }
    }
    for budget in &settings.budgets {
        if budget.id.trim().is_empty() {
            return Err("budget.id không được rỗng".to_string());
        }
        if scoped_budget_without_scope_id(budget) {
            return Err(format!(
                "budget {} thiếu scope_id cho phạm vi {:?}",
                budget.id, budget.scope
            ));
        }
        if !non_negative_decimal(&budget.limit_usd) {
            return Err(format!("budget {} limit_usd không hợp lệ", budget.id));
        }
    }
    if let Some(auto_model) = &settings.auto_model
        && !(AUTO_MODEL_DEADLINE_MS_RANGE).contains(&auto_model.deadline_ms.get())
    {
        return Err("auto_model.deadline_ms phải từ 50 đến 5000".to_string());
    }
    if let Some(browser) = &settings.browser
        && !(BROWSER_MAX_STEPS_RANGE).contains(&browser.max_steps.get())
    {
        return Err("browser.max_steps phải từ 1 đến 200".to_string());
    }
    if let Some(web_search) = &settings.web_search
        && !(1..=20).contains(&web_search.max_results.get())
    {
        return Err("web_search.max_results phải từ 1 đến 20".to_string());
    }
    if let Some(mcp_servers) = &settings.mcp_servers {
        let mut ids = HashSet::new();
        for server in mcp_servers {
            let valid_id = crate::mcp::naming::validate_server_id(&server.id)?;
            if !ids.insert(valid_id) {
                return Err(format!("MCP server trùng id: {}", server.id));
            }
            match &server.transport {
                windagent_protocol::v3::McpTransport::Stdio { command, env, .. } => {
                    if command.trim().is_empty() {
                        return Err(format!("MCP server '{}' thiếu command", server.id));
                    }
                    for var in env {
                        if var.name.trim().is_empty() {
                            return Err(format!("MCP server '{}' có biến env rỗng", server.id));
                        }
                        crate::mcp::naming::validate_credential_target(&var.credential)?;
                    }
                }
                windagent_protocol::v3::McpTransport::Http { url, headers } => {
                    crate::mcp::net::validate_mcp_url_syntax(url)?;
                    for header in headers {
                        if header.name.trim().is_empty() {
                            return Err(format!("MCP server '{}' có tên header rỗng", server.id));
                        }
                        crate::mcp::naming::validate_credential_target(&header.credential)?;
                    }
                }
            }
        }
    }
    if let Some(memory) = &settings.memory {
        if memory.idle_after_s.get() > 86_400 {
            return Err("memory.idle_after_s phải từ 0 đến 86400".to_string());
        }
        crate::maintenance::validate_schedule(
            &memory.upkeep.schedule,
            memory.upkeep.timezone.as_deref(),
            "memory.upkeep",
        )?;
        if !(1..=50).contains(&memory.upkeep.max_loss_percent.get()) {
            return Err("memory.upkeep.max_loss_percent phải từ 1 đến 50".to_string());
        }
    }
    if let Some(look_around) = &settings.look_around {
        crate::maintenance::validate_schedule(
            &look_around.schedule,
            look_around.timezone.as_deref(),
            "look_around",
        )?;
        if !(1..=20).contains(&look_around.max_items.get()) {
            return Err("look_around.max_items phải từ 1 đến 20".to_string());
        }
    }
    if let Some(background) = &settings.background {
        // DES-G5-316: the parallel cap is 1..=6 and every per-run ceiling
        // must be positive.
        if !(1..=6).contains(&background.max_parallel_runs.get()) {
            return Err("background.max_parallel_runs phải từ 1 đến 6".to_string());
        }
        if background.per_run_max_turns.get() == 0 {
            return Err("background.per_run_max_turns phải dương".to_string());
        }
        if background.per_run_max_tokens.get() == 0 {
            return Err("background.per_run_max_tokens phải dương".to_string());
        }
        if background.per_run_timeout_secs.get() == 0 {
            return Err("background.per_run_timeout_secs phải dương".to_string());
        }
    }
    if let Some(orchestration) = &settings.orchestration {
        if !(1..=6).contains(&orchestration.max_parallel_workers.get()) {
            return Err("orchestration.max_parallel_workers phải từ 1 đến 6".to_string());
        }
        if orchestration.min_free_disk_gb.get() > 1_000_000 {
            return Err("orchestration.min_free_disk_gb phải từ 0 đến 1000000".to_string());
        }
    }
    if let Some(voice) = &settings.voice
        && voice.voice.trim().is_empty()
    {
        return Err("voice.voice không được để trống".to_string());
    }
    if let Some(agent_vm) = &settings.agent_vm {
        let processors = u32::try_from(agent_vm.processors.get())
            .map_err(|_| "agent_vm.processors quá lớn".to_string())?;
        windagent_vm::AgentVmSpec {
            processors,
            memory_mib: agent_vm.memory_mib.get(),
            disk_gib: agent_vm.disk_gib.get(),
        }
        .validate()
        .map_err(|error| format!("agent_vm không hợp lệ: {error}"))?;
    }
    Ok(())
}

/// Plain decimal USD amount; negative and non-numeric values are rejected.
fn non_negative_decimal(value: &str) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty()
        && trimmed
            .parse::<f64>()
            .is_ok_and(|amount| amount.is_finite() && amount >= 0.0)
}

pub fn save_settings(root: &ProfileRoot, settings: &HostSettings) -> io::Result<()> {
    fs::create_dir_all(root.config_dir())?;
    let encoded_settings = serde_json::to_value(settings).map_err(io::Error::other)?;
    let mut object = load_settings_raw(root);
    object.retain(|key, _| !SETTINGS_KEYS.contains(&key.as_str()));
    if let serde_json::Value::Object(known) = encoded_settings {
        object.extend(known);
    }
    let encoded = serde_json::to_string_pretty(&serde_json::Value::Object(object))
        .map_err(io::Error::other)?;
    let path = settings_path(root);
    let temp = path.with_extension("json.tmp");
    fs::write(&temp, encoded)?;
    fs::rename(temp, path)
}

fn load_workspace_records(root: &ProfileRoot) -> Vec<WorkspaceRecord> {
    let path = workspaces_path(root);
    match fs::read_to_string(&path) {
        Ok(raw) => match serde_json::from_str::<Vec<WorkspaceRecord>>(&raw) {
            Ok(records) => records,
            Err(error) => {
                eprintln!("windagent-runtime-host: workspaces file is invalid: {error}");
                Vec::new()
            }
        },
        Err(_) => Vec::new(),
    }
}

pub fn save_workspace_records(root: &ProfileRoot, records: &[WorkspaceRecord]) -> io::Result<()> {
    fs::create_dir_all(root.config_dir())?;
    let encoded = serde_json::to_string_pretty(records).map_err(io::Error::other)?;
    let path = workspaces_path(root);
    let temp = path.with_extension("json.tmp");
    fs::write(&temp, encoded)?;
    fs::rename(temp, path)
}

/// Catalog helpers shared by handlers.
pub fn catalog_entry(state: &HostState, reference: &ModelRef) -> Option<ModelCatalogEntry> {
    state.gateway.list().into_iter().find(|entry| {
        entry.provider_id == reference.provider_id && entry.model_id == reference.model_id
    })
}

pub fn protocol_of(
    state: &HostState,
    reference: &ModelRef,
) -> Option<windagent_protocol::v3::Protocol> {
    if let Some(entry) = catalog_entry(state, reference) {
        return Some(entry.protocol);
    }
    state
        .gateway
        .providers()
        .into_iter()
        .find(|provider| provider.id == reference.provider_id)
        .map(|provider| provider.protocol)
}

pub fn context_window_of(state: &HostState, reference: &ModelRef) -> u64 {
    catalog_entry(state, reference)
        .and_then(|entry| entry.context_window)
        .unwrap_or(windagent_gateway::DEFAULT_CONTEXT_WINDOW)
}

/// Registers a key with the redactor right before it can appear in a request.
pub fn register_key(value: &str) {
    register_secret(value);
}

/// Parses `provider/model` from an index row.
pub fn parse_model_ref(value: &str) -> Option<ModelRef> {
    let (provider, model) = value.split_once('/')?;
    Some(ModelRef {
        provider_id: ProviderId::from(provider),
        model_id: windagent_protocol::v3::ModelId::from(model),
    })
}

/// True when a provider base URL is allowed by SEC-G3-009.
pub fn secure_base_url(base_url: &str) -> bool {
    is_secure_base_url(base_url)
}

const ENV_GATEWAY_FIRST_BYTE_TIMEOUT_SECS: &str = "WINDAGENT_GATEWAY_FIRST_BYTE_TIMEOUT_SECS";
const ENV_GATEWAY_IDLE_TIMEOUT_SECS: &str = "WINDAGENT_GATEWAY_IDLE_TIMEOUT_SECS";
const ENV_GATEWAY_RETRY_BUDGET_SECS: &str = "WINDAGENT_GATEWAY_RETRY_BUDGET_SECS";
const ENV_AGENT_STREAM_RETRY_BUDGET_SECS: &str = "WINDAGENT_AGENT_STREAM_RETRY_BUDGET_SECS";

fn parse_env_duration_secs(name: &str, raw: &str, allow_zero: bool) -> Option<Duration> {
    let trimmed = raw.trim();
    match trimmed.parse::<u64>() {
        Ok(0) if allow_zero => None,
        // Cap at 7 days: larger values overflow Instant arithmetic.
        Ok(secs) if secs > 0 && secs <= 7 * 86_400 => Some(Duration::from_secs(secs)),
        _ => {
            eprintln!(
                "windagent-runtime-host: ignoring invalid {name}={raw:?} (expected {}integer seconds)",
                if allow_zero {
                    "non-negative "
                } else {
                    "positive "
                }
            );
            None
        }
    }
}

fn read_env_duration_secs(name: &str, allow_zero: bool) -> Option<Duration> {
    match std::env::var(name) {
        Ok(raw) => parse_env_duration_secs(name, &raw, allow_zero),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => {
            eprintln!("windagent-runtime-host: ignoring non-UTF-8 {name}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_protocol::v3::{
        AutoModelSettings, BrowserSettings, Budget, BudgetPeriod, BudgetScope, ModelTiers,
    };

    #[test]
    fn log_dates_are_real_utc_dates() {
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(19_723), "2024-01-01");
        assert_eq!(civil_date(20_818), "2026-12-31");
    }

    #[test]
    fn gateway_policy_maps_routing_settings_with_gateway_defaults() {
        use windagent_protocol::v3::{BreakerSettings, GatewayPolicySettings, RoutingSettings};

        // Không có routing hoặc không có policy: giữ mặc định của gateway.
        let mut settings = default_settings();
        assert_eq!(gateway_policy(&settings), GatewayPolicy::default());
        settings.routing = Some(RoutingSettings {
            free_first: true,
            fallback_chain: Vec::new(),
            breaker: BreakerSettings {
                failures: SafeU64::new(5),
                window_s: SafeU64::new(60),
                cooldown_s: SafeU64::new(60),
            },
            policy: None,
        });
        assert_eq!(gateway_policy(&settings), GatewayPolicy::default());

        // Policy một phần: trường vắng giữ mặc định, giây/mili giây đổi đúng đơn vị.
        settings.routing.as_mut().expect("routing").policy = Some(GatewayPolicySettings {
            auth_quarantine_cooldown_s: Some(SafeU64::new(120)),
            all_blocked_wait_ms: Some(SafeU64::new(250)),
            adaptive_pacing: Some(false),
            pacing_interval_ms: Some(SafeU64::new(75)),
            max_inflight_per_provider: Some(SafeU64::new(2)),
            ..GatewayPolicySettings::default()
        });
        let policy = gateway_policy(&settings);
        let defaults = GatewayPolicy::default();
        assert_eq!(policy.auth_quarantine_cooldown, Duration::from_secs(120));
        assert_eq!(
            policy.quota_quarantine_cooldown,
            defaults.quota_quarantine_cooldown
        );
        assert_eq!(
            policy.max_derived_candidates,
            defaults.max_derived_candidates
        );
        assert_eq!(policy.all_blocked_wait, Duration::from_millis(250));
        assert!(!policy.adaptive_pacing);
        assert_eq!(policy.pacing_interval, Duration::from_millis(75));
        assert_eq!(policy.max_inflight_per_provider, 2);
        assert!(policy.quality_guard);

        // Giá trị 0 được `validated()` kẹp về miền hợp lệ.
        settings.routing.as_mut().expect("routing").policy = Some(GatewayPolicySettings {
            auth_quarantine_cooldown_s: Some(SafeU64::new(0)),
            quota_quarantine_cooldown_s: Some(SafeU64::new(0)),
            max_derived_candidates: Some(SafeU64::new(0)),
            quality_guard: Some(false),
            ..GatewayPolicySettings::default()
        });
        let policy = gateway_policy(&settings);
        assert_eq!(policy.auth_quarantine_cooldown, Duration::from_millis(1));
        assert_eq!(policy.quota_quarantine_cooldown, Duration::from_millis(1));
        assert_eq!(policy.max_derived_candidates, 1);
        assert!(!policy.quality_guard);
    }

    #[test]
    fn settings_validation_accepts_defaults_and_rejects_out_of_range() {
        let defaults = default_settings();
        assert!(validate_settings(&defaults).is_ok());
        let mut too_many_steps = defaults.clone();
        too_many_steps.max_steps = SafeU64::new(0);
        assert!(validate_settings(&too_many_steps).is_err());
        let mut long_timeout = defaults;
        long_timeout.command_timeout_s = SafeU64::new(1801);
        assert!(validate_settings(&long_timeout).is_err());
    }

    #[test]
    fn settings_validation_covers_the_m2_fields() {
        let mut settings = default_settings();
        settings.ui_layout = Some("x".repeat(UI_LAYOUT_LIMIT_BYTES + 1));
        assert!(validate_settings(&settings).is_err());
        settings.ui_layout = Some("x".repeat(UI_LAYOUT_LIMIT_BYTES));
        assert!(validate_settings(&settings).is_ok());

        settings.budgets = vec![Budget {
            id: "daily".to_string(),
            scope: BudgetScope::Total,
            provider_id: None,
            scope_id: None,
            period: BudgetPeriod::Day,
            limit_usd: "-0.01".to_string(),
        }];
        assert!(validate_settings(&settings).is_err());
        settings.budgets[0].limit_usd = "0".to_string();
        assert!(validate_settings(&settings).is_ok());
        settings.budgets[0].limit_usd = "not money".to_string();
        assert!(validate_settings(&settings).is_err());
        settings.budgets.clear();

        settings.auto_model = Some(AutoModelSettings {
            classifier: None,
            deadline_ms: SafeU64::new(49),
            tiers: ModelTiers {
                light: Vec::new(),
                standard: Vec::new(),
                strong: Vec::new(),
            },
        });
        assert!(validate_settings(&settings).is_err());
        settings
            .auto_model
            .as_mut()
            .expect("auto model")
            .deadline_ms = SafeU64::new(50);
        assert!(validate_settings(&settings).is_ok());

        settings.browser = Some(BrowserSettings {
            enabled: true,
            driver_decision: None,
            max_steps: SafeU64::new(201),
        });
        assert!(validate_settings(&settings).is_err());
        settings.browser.as_mut().expect("browser").max_steps = SafeU64::new(200);
        assert!(validate_settings(&settings).is_ok());

        settings.web_search = Some(windagent_protocol::v3::WebSearchSettings {
            backends: vec![
                windagent_protocol::v3::SearchBackend::GeminiGrounding,
                windagent_protocol::v3::SearchBackend::Exa,
            ],
            max_results: SafeU64::new(21),
        });
        assert!(validate_settings(&settings).is_err());
        settings
            .web_search
            .as_mut()
            .expect("web_search")
            .max_results = SafeU64::new(8);
        assert!(validate_settings(&settings).is_ok());
    }

    #[test]
    fn settings_validation_rejects_scoped_budgets_without_scope_id() {
        let mut settings = default_settings();
        for scope in [
            BudgetScope::Department,
            BudgetScope::Project,
            BudgetScope::Employee,
            BudgetScope::Task,
        ] {
            settings.budgets = vec![Budget {
                id: "scoped".to_string(),
                scope,
                provider_id: None,
                scope_id: None,
                period: BudgetPeriod::Day,
                limit_usd: "5".to_string(),
            }];
            let error = validate_settings(&settings).expect_err("missing scope_id must reject");
            assert!(error.contains("scope_id"), "{scope:?}: {error}");
            settings.budgets[0].scope_id = Some("  ".to_string());
            assert!(validate_settings(&settings).is_err(), "{scope:?}");
            settings.budgets[0].scope_id = Some("eng".to_string());
            assert!(validate_settings(&settings).is_ok(), "{scope:?}");
        }
    }

    #[test]
    fn load_settings_ignores_legacy_scoped_budgets_without_scope_id() {
        let dir = tempfile::tempdir().unwrap();
        let root = ProfileRoot::new(dir.path().join("profile"));
        fs::create_dir_all(root.config_dir()).unwrap();
        let mut settings = default_settings();
        settings.budgets = vec![
            Budget {
                id: "legacy".to_string(),
                scope: BudgetScope::Department,
                provider_id: None,
                scope_id: None,
                period: BudgetPeriod::Day,
                limit_usd: "5".to_string(),
            },
            Budget {
                id: "kept".to_string(),
                scope: BudgetScope::Total,
                provider_id: None,
                scope_id: None,
                period: BudgetPeriod::Day,
                limit_usd: "10".to_string(),
            },
        ];
        fs::write(
            settings_path(&root),
            serde_json::to_string(&settings).unwrap(),
        )
        .unwrap();
        let loaded = load_settings(&root);
        assert_eq!(loaded.budgets.len(), 1);
        assert_eq!(loaded.budgets[0].id, "kept");
    }

    #[test]
    fn settings_validation_covers_the_m3b_background_fields() {
        use windagent_protocol::v3::{BackgroundSettings, TraySettings};

        let mut settings = default_settings();
        // Absent sections mean the DES-G5-316 defaults and are valid.
        assert!(settings.background.is_none());
        assert!(settings.tray.is_none());
        settings.background = Some(BackgroundSettings::default());
        settings.tray = Some(TraySettings::default());
        assert!(validate_settings(&settings).is_ok());

        let set_background = |settings: &mut HostSettings, f: &dyn Fn(&mut BackgroundSettings)| {
            f(settings.background.as_mut().expect("background"));
        };
        set_background(&mut settings, &|bg| {
            bg.max_parallel_runs = SafeU64::new(0);
        });
        assert!(validate_settings(&settings).is_err());
        set_background(&mut settings, &|bg| {
            bg.max_parallel_runs = SafeU64::new(7);
        });
        assert!(validate_settings(&settings).is_err());
        set_background(&mut settings, &|bg| {
            bg.max_parallel_runs = SafeU64::new(6);
        });
        assert!(validate_settings(&settings).is_ok());

        set_background(&mut settings, &|bg| {
            bg.per_run_max_turns = SafeU64::new(0);
        });
        assert!(validate_settings(&settings).is_err());
        set_background(&mut settings, &|bg| {
            bg.per_run_max_turns = SafeU64::new(60);
            bg.per_run_max_tokens = SafeU64::new(0);
        });
        assert!(validate_settings(&settings).is_err());
        set_background(&mut settings, &|bg| {
            bg.per_run_max_tokens = SafeU64::new(2_000_000);
            bg.per_run_timeout_secs = SafeU64::new(0);
        });
        assert!(validate_settings(&settings).is_err());
        set_background(&mut settings, &|bg| {
            bg.per_run_timeout_secs = SafeU64::new(1800);
        });
        assert!(validate_settings(&settings).is_ok());
    }

    #[test]
    fn parses_resilience_env_durations() {
        assert_eq!(
            parse_env_duration_secs(ENV_GATEWAY_FIRST_BYTE_TIMEOUT_SECS, "120", false),
            Some(Duration::from_secs(120))
        );
        assert_eq!(
            parse_env_duration_secs(ENV_GATEWAY_FIRST_BYTE_TIMEOUT_SECS, "0", false),
            None
        );
        assert_eq!(
            parse_env_duration_secs(ENV_GATEWAY_RETRY_BUDGET_SECS, "0", true),
            None
        );
        assert_eq!(
            parse_env_duration_secs(ENV_GATEWAY_RETRY_BUDGET_SECS, " 3600 ", true),
            Some(Duration::from_secs(3600))
        );
        assert_eq!(
            parse_env_duration_secs(ENV_AGENT_STREAM_RETRY_BUDGET_SECS, "not-a-number", true),
            None
        );
    }

    #[test]
    fn settings_validation_covers_orchestration_parallel_and_disk_fields() {
        use windagent_protocol::v3::OrchestrationSettings;

        let mut settings = default_settings();
        settings.orchestration = Some(OrchestrationSettings::default());
        assert!(validate_settings(&settings).is_ok());
        settings
            .orchestration
            .as_mut()
            .unwrap()
            .max_parallel_workers = SafeU64::new(0);
        assert!(validate_settings(&settings).is_err());
        settings
            .orchestration
            .as_mut()
            .unwrap()
            .max_parallel_workers = SafeU64::new(7);
        assert!(validate_settings(&settings).is_err());
        settings
            .orchestration
            .as_mut()
            .unwrap()
            .max_parallel_workers = SafeU64::new(6);
        assert!(validate_settings(&settings).is_ok());
        // 0 disables the disk check; values above the cap are rejected.
        settings.orchestration.as_mut().unwrap().min_free_disk_gb = SafeU64::new(0);
        assert!(validate_settings(&settings).is_ok());
        settings.orchestration.as_mut().unwrap().min_free_disk_gb = SafeU64::new(1_000_000);
        assert!(validate_settings(&settings).is_ok());
        settings.orchestration.as_mut().unwrap().min_free_disk_gb = SafeU64::new(1_000_001);
        assert!(validate_settings(&settings).is_err());
    }
}
