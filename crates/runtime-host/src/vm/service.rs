//! Dịch vụ máy ảo phía host (G6 đợt V2/V4/V5): gắn backend thực thi vào
//! phiên, cấp cổng gateway loopback cho guest, đồng bộ thư mục đầu/cuối
//! lượt (`work\` ↔ `/tmp/work`), nhập thay đổi về workspace và theo dõi
//! hạn mức `work\` có đường kill.
//!
//! Ranh giới tin cậy (ADR-G6-001): máy ảo + mạng + thư mục chia sẻ là biên
//! cô lập; khóa API thật chỉ ở host (gateway loopback cấp token riêng cho
//! guest qua `.windagent/gateway.json` trong `work\`); nhập thay đổi về
//! workspace qua ChangeSet sau mỗi exec hoặc khi người dùng yêu cầu.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::future::BoxFuture;
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, broadcast, oneshot};
use tokio_util::sync::CancellationToken;
use windagent_agent::exec::{OutputPreview, PROGRESS_INTERVAL, TAIL_BYTES};
use windagent_agent::vm_exec::{VmExec, VmExecOutcome, VmExecRequest};
use windagent_gateway::loopback::LoopbackLease;
use windagent_guestd_proto::{
    ENV_ADDR, ENV_SESSION, ENV_TOKEN, ErrorCode as GuestdErrorCode, ExecState, MAX_DIRTY_PATHS,
    MAX_RUNNING_EXECS, PtySize, SERVICE_NAME as GUESTD_SERVICE_NAME, SHARE_BINARY_REL, Signal,
    SpawnRequest, Stream, SyncCopyRequest, SyncCopyResult,
};
use windagent_setting_api::HostSettings;
use windagent_types::{ErrorCode, ModelRef, SafeU64, SessionId, ToolCallId, TurnId};
use windagent_vm::gui_template::{
    CUA_DRIVER_ASSET, CUA_DRIVER_SHA256, CUA_DRIVER_URL, GuiTemplateManifest, TEMPLATE_VERSION,
    read_manifest, template_path, template_ready,
};
use windagent_vm::manager::{
    MAX_COLLECT_BYTES, sync_guest_to_work_script, sync_work_to_guest_script,
};
use windagent_vm::{
    AdmissionPolicy, ExecCommand, ExecCommandResult, ExecHooks, GUEST_PATH, MemoryAction,
    MemoryChange, MemoryPlanStep, MemoryState, QuotaDecision, ServiceReply, ServiceRequest,
    ShareSpec, VmManager, VmNetworkPreset, VmRequest, VmResourceState, VmRoot, VmSpec, VmState,
    VmStatus, WorkChangeKind, admission_decision, build_template, host_memory, memory_plan,
    saved::GUEST_WORK_TARGET,
};
use windagent_vm_api::{
    VmDiffResult, VmExecInfo, VmExecOutputResult, VmExecState, VmFeature, VmFileChange,
    VmFileChangeKind, VmSettings, VmSyncDirection, VmSyncEntry, VmSyncTrigger,
};

use crate::vm::Machines;
use crate::vm::host::{LiveSessions, SessionDirectory, SessionVmView, TurnHost};
use windagent_vm_service::autoscale::{
    AUTOSCALE_SAMPLE_INTERVAL, AgentVmAutoscaleOps, AgentVmAutoscaleSnapshot, AutoscaleState,
    MemoryAutoscaleState, agent_vm_autoscale_loop, autoscale_step, memory_autoscale_step,
};
use windagent_vm_service::display::DisplayHub;
use windagent_vm_service::guestd::{ExecEvent, GuestdBinding, GuestdError, GuestdHub};
use windagent_vm_service::gui::{GuiPoll, GuiSessionOps, GuiSessionState};

mod conflict;
mod diff;
mod exec;
mod exec_backend;
mod exec_output;
mod guestd_bin;
mod guestd_setup;
mod guestd_sync;
mod gui;
mod import;
mod lifecycle;
mod ports;
mod resources;
mod scaling;
mod services;
mod sync;
mod terminal;

#[cfg(test)]
mod tests;

use self::diff::map_preset;
pub use self::diff::{protocol_preset, protocol_state};
use self::exec::{
    EXEC_CONTROL_TIMEOUT, EXEC_OUTPUT_LIMIT, EXEC_OUTPUT_QUIET, ExecRegistry, ExecRequest, NewExec,
    PendingReply,
};
use self::exec_backend::VmSessionExec;
use self::exec_output::{LiveTail, take_text};
pub(crate) use self::guestd_bin::{
    GUESTD_CONNECT_TIMEOUT, GUESTD_NEEDS_ROOT, GUESTD_REATTACH_TIMEOUT, MAX_GUESTD_INPUT_BYTES,
    guestd_binary_path, guestd_service_command, guestd_spawn_env, guestd_spawn_error,
    install_guestd_binary, new_guestd_request_id, read_guestd_token, redact_guestd_secret,
    remove_guestd_token, sha256_hex, write_guestd_token,
};
use self::guestd_bin::{
    GUESTD_GIVE_UP, GUESTD_KILL_DELAY, GUESTD_LIST_TIMEOUT, GUESTD_WATCH_EXCLUDES,
    GuestdSessionState, file_matches_sha256,
};
use self::gui::RealGuiTemplateOps;
pub use self::gui::{GuiTemplateInfo, GuiTemplateOps, GuiTemplateState};
use self::import::{
    ImportBuild, ImportOrigin, attach_sync_note, build_import_draft, import_sync_note, is_reparse,
    safe_relative_path,
};
pub use self::import::{ImportReport, mirror_tree};
pub use self::lifecycle::live_session_ids;
use self::lifecycle::workspace_root_of;
pub use self::ports::GUEST_GATEWAY_HOST;
pub use self::resources::default_memory_capacity_mib;
pub(crate) use self::resources::host_total_memory_mib;
use self::resources::{
    EXEC_RESOURCES_DEADLINE, VM_RESOURCES_LOCK_WAIT, VM_RESOURCES_OP_TIMEOUT,
    VM_RESOURCES_RETRY_INTERVAL, align_memory_up_mib,
};
pub use self::sync::{SyncConfig, SyncDecision, SyncState};
use self::sync::{SyncLog, SyncOutcome, decide_sync, needs_push, sync_guest_to_work_with_counts};
pub use self::terminal::TerminalReadChunk;
use self::terminal::{TERMINAL_TAG, TerminalBuffer, TerminalSlot};

/// Lỗi thao tác tài nguyên/dịch vụ VM giữ cả mã lỗi RPC lẫn thông điệp tiếng
/// Việt sẵn sàng hiển thị (backend trả nguyên văn qua `RpcError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmOperationError {
    pub code: ErrorCode,
    pub message: String,
}

impl VmOperationError {
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    #[must_use]
    pub fn from_vm(error: windagent_vm::VmError) -> Self {
        eprintln!("windagent-runtime-host: thao tác VM lỗi: {error}");
        let code = match &error {
            windagent_vm::VmError::NotFound(_) => ErrorCode::NotFound,
            windagent_vm::VmError::InvalidConfig(_) => ErrorCode::InvalidParams,
            windagent_vm::VmError::Nvx {
                kind: Some(kind), ..
            } if kind == "timed_out" => ErrorCode::Timeout,
            _ => ErrorCode::Internal,
        };
        Self {
            code,
            message: error.to_string(),
        }
    }

    #[must_use]
    fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidParams, message)
    }

    #[must_use]
    fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }

    #[must_use]
    fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, message)
    }

    #[must_use]
    fn timeout(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Timeout, message)
    }

    #[must_use]
    fn join(message: &'static str, error: tokio::task::JoinError) -> Self {
        Self::internal(format!("{message}: {error}"))
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
type ProbeOverride = Arc<dyn Fn(&VmRoot) -> windagent_vm::runtime::ProbeResult + Send + Sync>;

/// Dịch vụ máy ảo dùng chung cho toàn host.
pub struct VmService {
    manager: Arc<VmManager>,
    leases: Mutex<HashMap<String, LoopbackLease>>,
    /// Màn hình trực tiếp theo phiên: listener TCP nhận reverse VNC (giữ mở
    /// suốt đời phiên) và relay WebSocket loopback cho noVNC.
    display: DisplayHub,
    quota_tasks: Mutex<HashMap<String, CancellationToken>>,
    /// Thông báo nghiệp vụ theo phiên (vd. VM bị kill do quota) để exec và
    /// vm/status hiển thị rõ nguyên nhân thay vì lỗi khó hiểu (M3 vòng review).
    notices: Arc<Mutex<HashMap<String, String>>>,
    /// Khóa theo VM (R2-3): bao trọn sync_before → exec → sync_after để các
    /// exec song song (sub-agent dùng chung VmExec của phiên cha) không xóa
    /// tệp của nhau qua đồng bộ. Hệ quả đã ghi tài liệu: lệnh trong một VM
    /// chạy tuần tự.
    exec_locks: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    /// Khóa tài nguyên theo phiên (R1): giữ trọn query→cắm host→nạp guest
    /// (hoặc rút guest→rút host) để autoscale và thao tác tay không xen kẽ.
    /// Tách khỏi `exec_locks` để exec dài không chặn đổi RAM/vCPU.
    resource_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Sổ đăng ký các lệnh đang chạy trong VM (V6): dùng mutex đồng bộ vì
    /// vòng exec blocking đăng ký/gỡ trực tiếp.
    exec_registry: ExecRegistry,
    /// Nhật ký đồng bộ trong bộ nhớ theo phiên (tối đa 500 mục, mới nhất giữ).
    sync_logs: SyncLog,
    /// Output chunks of execs, tapped for API v4 (`exec.output_added`).
    exec_output_tx: broadcast::Sender<(String, String, String)>,
    /// Sync log entries, tapped for API v4 (`sync.recorded`).
    sync_tx: broadcast::Sender<(String, VmSyncEntry)>,
    /// Đặc tả lúc gắn của từng phiên, để `vm.start` (API v4) boot lại đúng
    /// cổng gateway/màn hình đã cấp.
    attached_specs: StdMutex<HashMap<String, VmSpec>>,
    /// Mốc các lệnh dừng máy ảo có chủ đích (quota, xóa phiên, API) để bộ
    /// theo dõi sự kiện không báo nhầm là máy tắt đột ngột.
    intentional_stops: StdMutex<HashMap<String, u64>>,
    /// Task nền tự co giãn vCPU theo phiên; một vòng cho mỗi VM đang chạy.
    autoscale_tasks: Mutex<HashMap<String, (u64, CancellationToken)>>,
    /// Task nền tự co giãn tài nguyên theo AgentVm dùng chung (G7 P9b).
    agent_autoscale_tasks: Mutex<HashMap<String, (u64, CancellationToken)>>,
    next_autoscale_id: AtomicU64,
    /// Trạng thái build template GUI (một build tại một thời điểm).
    gui_template_state: Arc<StdMutex<GuiTemplateState>>,
    gui_template_ops: Arc<dyn GuiTemplateOps>,
    /// Trạng thái phiên GUI (Xvfb/D-Bus/AT-SPI/openbox/cua-driver) theo phiên.
    gui_sessions: StdMutex<HashMap<String, GuiSessionState>>,
    /// Kênh daemon guestd theo phiên (listener loopback + kết nối ngược).
    guestd: GuestdHub,
    /// Mỗi lúc một lượt `exec_output`: nó gắn handle tạm, lượt thứ hai chen
    /// vào sẽ đọc phải phần cuối còn dở của lượt thứ nhất.
    output_reads: Mutex<()>,
    /// Theo dõi thay đổi/trạng thái đồng bộ guestd theo phiên.
    guestd_sessions: StdMutex<HashMap<String, GuestdSessionState>>,
    /// Terminal PTY theo phiên (`session_id` → `terminal_id`); tối đa 4/phiên.
    terminals: StdMutex<HashMap<String, HashMap<String, TerminalSlot>>>,
    /// Trạng thái đồng bộ nhanh theo phiên (fast path P3.1): mốc revision
    /// host đã đẩy, số exec kể từ lần đồng bộ toàn phần gần nhất.
    sync_states: Mutex<HashMap<String, SyncState>>,
    scan_seq: AtomicU64,
    /// Máy ảo dùng chung nhiều agent (G7, ADR-G7-004): độc lập với VM theo
    /// phiên của G6 nhưng dùng chung một `root` dữ liệu.
    agent_vm: Arc<crate::vm::agent::AgentVmService>,
    /// Tiêm hàm probe WHP chỉ dùng cho kiểm thử (không dùng trong bản phát hành).
    #[cfg(test)]
    probe_override: StdMutex<Option<ProbeOverride>>,
}

impl VmService {
    #[must_use]
    pub fn new(root: VmRoot) -> Self {
        let initial_gui_template = if template_ready(&root) {
            GuiTemplateState::Ready
        } else {
            GuiTemplateState::Missing
        };
        let agent_vm = Arc::new(crate::vm::agent::AgentVmService::new(root.clone()));
        Self {
            manager: Arc::new(VmManager::new(root)),
            agent_vm,
            leases: Mutex::new(HashMap::new()),
            display: DisplayHub::new(),
            quota_tasks: Mutex::new(HashMap::new()),
            notices: Arc::new(Mutex::new(HashMap::new())),
            exec_locks: Arc::new(Mutex::new(HashMap::new())),
            resource_locks: Mutex::new(HashMap::new()),
            sync_logs: SyncLog::default(),
            exec_output_tx: broadcast::channel(1024).0,
            sync_tx: broadcast::channel(1024).0,
            attached_specs: StdMutex::new(HashMap::new()),
            intentional_stops: StdMutex::new(HashMap::new()),
            exec_registry: ExecRegistry::new(),
            autoscale_tasks: Mutex::new(HashMap::new()),
            agent_autoscale_tasks: Mutex::new(HashMap::new()),
            next_autoscale_id: AtomicU64::new(0),
            gui_template_state: Arc::new(StdMutex::new(initial_gui_template)),
            gui_template_ops: Arc::new(RealGuiTemplateOps),
            gui_sessions: StdMutex::new(HashMap::new()),
            guestd: GuestdHub::new(),
            output_reads: Mutex::new(()),
            guestd_sessions: StdMutex::new(HashMap::new()),
            terminals: StdMutex::new(HashMap::new()),
            sync_states: Mutex::new(HashMap::new()),
            scan_seq: AtomicU64::new(0),
            #[cfg(test)]
            probe_override: StdMutex::new(None),
        }
    }

    /// Output chunks captured from guestd execs: (vm/session id, exec id, text).
    #[must_use]
    pub fn subscribe_exec_output(&self) -> broadcast::Receiver<(String, String, String)> {
        self.exec_output_tx.subscribe()
    }

    /// Sync log entries recorded for any session.
    #[must_use]
    pub fn subscribe_sync(&self) -> broadcast::Receiver<(String, VmSyncEntry)> {
        self.sync_tx.subscribe()
    }

    /// Kiểm tra WHP và gói nvx đã ghim (`manager.probe()`). Ở bản kiểm thử /
    /// debug có thể giả lập không có WHP bằng biến môi trường
    /// `WINDAGENT_TEST_DISABLE_WHP=1` (không có tác dụng ở bản phát hành).
    #[must_use]
    pub fn probe(&self) -> windagent_vm::runtime::ProbeResult {
        #[cfg(any(test, debug_assertions))]
        if std::env::var("WINDAGENT_TEST_DISABLE_WHP")
            .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
        {
            return windagent_vm::runtime::ProbeResult::Unavailable(
                "Hypervisor Platform (WHP) bị tắt bởi WINDAGENT_TEST_DISABLE_WHP (kiểm thử)."
                    .to_string(),
            );
        }
        #[cfg(test)]
        if let Some(override_fn) = self
            .probe_override
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return override_fn(self.manager.root());
        }
        self.manager.probe()
    }

    /// Tiêm kết quả probe WHP giả cho unit test (TC-G7-013).
    #[cfg(test)]
    pub fn set_probe_override(&self, probe: Option<ProbeOverride>) {
        *self
            .probe_override
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = probe;
    }

    /// Dựng từ cấu hình host: `settings.vm.data_root/runtime_root` thắng,
    /// đến biến môi trường `WINDAGENT_VM_DATA_ROOT`/`WINDAGENT_NVX_RUNTIME_ROOT`,
    /// cuối cùng mặc định `<profile>/vm-data`.
    #[must_use]
    pub fn from_settings(settings: &HostSettings, profile_root: &Path) -> Self {
        let vm = settings.vm.clone();
        let env_root = VmRoot::from_env();
        let data_root = vm
            .as_ref()
            .and_then(|s| s.data_root.clone())
            .map(PathBuf::from)
            .or_else(|| env_root.as_ref().map(|r| r.data_root.clone()))
            .unwrap_or_else(|| profile_root.join("vm-data"));
        let explicit_runtime = vm
            .as_ref()
            .and_then(|s| s.runtime_root.clone())
            .map(PathBuf::from)
            .or_else(|| env_root.as_ref().map(|r| r.runtime_root.clone()));
        // Không có runtime tường minh: để VmRoot tự tìm gói trong data_root
        // (kể cả thư mục con theo tag của bản phát hành đã ghim).
        let root = match explicit_runtime {
            Some(runtime_root) => VmRoot::with_runtime_root(data_root, runtime_root),
            None => VmRoot::new(data_root),
        };
        let agent_vm = Arc::new(crate::vm::agent::AgentVmService::from_settings(
            &root,
            settings.agent_vm.as_ref(),
        ));
        let mut service = Self::new(root);
        service.agent_vm = agent_vm;
        service
    }

    #[must_use]
    pub fn manager(&self) -> &Arc<VmManager> {
        &self.manager
    }

    /// Dịch vụ máy ảo dùng chung nhiều agent (G7, ADR-G7-004).
    #[must_use]
    pub fn agent_vm(&self) -> &Arc<crate::vm::agent::AgentVmService> {
        &self.agent_vm
    }

    #[must_use]
    pub fn display(&self) -> &DisplayHub {
        &self.display
    }

    /// Khóa theo phiên VM đã cấp (R2-3); dùng chung cho exec và đồng bộ lượt.
    async fn vm_lock(&self, session_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self.exec_locks.lock().await;
        map.entry(session_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// Khóa tài nguyên theo phiên (R1): tuần tự hóa đổi RAM/vCPU giữa
    /// autoscale và thao tác tay, không chặn exec.
    async fn resource_lock(&self, session_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self.resource_locks.lock().await;
        map.entry(session_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    async fn lock_resources(&self, session_id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        self.resource_lock(session_id).await.lock_owned().await
    }

    /// Lấy khóa VM có hạn chờ (khác `vm_lock` chờ vô hạn của exec/sync):
    /// dùng cho thao tác chạm guest từ ngoài exec để không mở kết nối thứ hai.
    async fn lock_vm_waiting(
        &self,
        session_id: &str,
        wait: Duration,
    ) -> Result<tokio::sync::OwnedMutexGuard<()>, String> {
        let lock = self.vm_lock(session_id).await;
        match tokio::time::timeout(wait, lock.lock_owned()).await {
            Ok(guard) => Ok(guard),
            Err(_) => Err("máy ảo đang chạy lệnh, thử lại sau khi lệnh xong".to_string()),
        }
    }
}
