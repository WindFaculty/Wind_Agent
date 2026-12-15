//! Dịch vụ máy ảo phía host (G6 đợt V2/V4/V5): gắn backend thực thi vào
//! phiên, cấp cổng gateway loopback cho guest, đồng bộ thư mục đầu/cuối
//! lượt (`work\` ↔ `/tmp/work`), nhập thay đổi về workspace và theo dõi
//! hạn mức `work\` có đường kill.
//!
//! Ranh giới tin cậy (ADR-G6-001): máy ảo + mạng + thư mục chia sẻ là biên
//! cô lập; khóa API thật chỉ ở host (gateway loopback cấp token riêng cho
//! guest qua `.windagent/gateway.json` trong `work\`); nhập thay đổi về
//! workspace qua ChangeSet sau mỗi exec hoặc khi người dùng yêu cầu.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use windagent_agent::vm_exec::{VmExec, VmExecOutcome, VmExecRequest};
use windagent_gateway::loopback::{LoopbackLease, LoopbackRun};
use windagent_protocol::v3::{ErrorCode, HostSettings, ModelRef, SessionId, TurnId, VmSettings};
use windagent_vm::{
    QuotaDecision, ShareSpec, VmManager, VmNetworkPreset, VmRoot, VmSpec, VmState,
    saved::GUEST_WORK_TARGET,
};

use crate::actors::SessionActor;
use crate::state::HostState;

/// Địa chỉ gateway nhìn từ guest (lưới 10.0.0.2/24, gateway là .1; cổng được
/// mở duy nhất qua host-loopback outbound + `--gw-except-ports`, P8 T3).
pub const GUEST_GATEWAY_HOST: &str = "10.0.0.1";
/// Thư mục/thân cây bị bỏ qua khi mirror workspace → `work\` (build nặng
/// nằm ở scratch phía guest; `.git` chỉ chép ở lần staged đầu tiên).
const MIRROR_SKIP_DIRS: &[&str] = &["target", "node_modules", ".windagent", ".windagent-cache"];

/// Dịch vụ máy ảo dùng chung cho toàn host.
pub struct VmService {
    manager: Arc<VmManager>,
    leases: Mutex<HashMap<String, LoopbackLease>>,
    quota_tasks: Mutex<HashMap<String, CancellationToken>>,
    /// Thông báo nghiệp vụ theo phiên (vd. VM bị kill do quota) để exec và
    /// vm/status hiển thị rõ nguyên nhân thay vì lỗi khó hiểu (M3 vòng review).
    notices: Arc<Mutex<HashMap<String, String>>>,
    /// Khóa theo VM (R2-3): bao trọn sync_before → exec → sync_after để các
    /// exec song song (sub-agent dùng chung VmExec của phiên cha) không xóa
    /// tệp của nhau qua đồng bộ. Hệ quả đã ghi tài liệu: lệnh trong một VM
    /// chạy tuần tự.
    exec_locks: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    /// Trạng thái đồng bộ nhanh theo phiên (fast path P3.1): mốc revision
    /// host đã đẩy, số exec kể từ lần đồng bộ toàn phần gần nhất.
    sync_states: Mutex<HashMap<String, SyncState>>,
    scan_seq: AtomicU64,
}

/// Cấu hình fast path đồng bộ VM qua env (bench đặt mặc định):
/// `WINDAGENT_VM_SYNC_FASTPATH` (1), `WINDAGENT_VM_SYNC_FULL_EVERY` (20),
/// `WINDAGENT_VM_SYNC_FULL_SECS` (600). Giá trị 0 cho hai mốc cuối = tắt
/// điều kiện đó.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncConfig {
    pub fast_path: bool,
    pub full_every: u32,
    pub full_secs: u64,
}

impl SyncConfig {
    fn from_env() -> Self {
        let fast_path = std::env::var("WINDAGENT_VM_SYNC_FASTPATH")
            .map(|v| v != "0" && !v.eq_ignore_ascii_case("false"))
            .unwrap_or(true);
        let parse = |name: &str, default: u64| {
            std::env::var(name)
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or(default)
        };
        Self {
            fast_path,
            full_every: u32::try_from(parse("WINDAGENT_VM_SYNC_FULL_EVERY", 20))
                .unwrap_or(u32::MAX),
            full_secs: parse("WINDAGENT_VM_SYNC_FULL_SECS", 600),
        }
    }
}

/// Trạng thái đồng bộ của một phiên. `host_rev` là revision workspace lần
/// cuối host và guest đã khớp nhau (vừa đẩy xuống hoặc vừa nhập lên);
/// `u64::MAX` = chưa từng khớp nên lần exec đầu luôn đẩy.
#[derive(Debug, Clone, Copy)]
pub struct SyncState {
    pub host_rev: u64,
    pub execs: u32,
    pub last_full: Instant,
    /// Exec trước timeout/hủy/bị từ chối hoặc còn xung đột chưa giải
    /// quyết: lần đồng bộ kế tiếp bắt buộc toàn phần.
    pub force_full: bool,
}

impl SyncState {
    fn fresh() -> Self {
        Self {
            host_rev: u64::MAX,
            execs: 0,
            last_full: Instant::now(),
            force_full: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncDecision {
    Fast,
    Full,
}

/// Quyết định đồng bộ toàn phần hay đường nhanh cho một exec (thuần hàm):
/// toàn phần khi fast path tắt, exec trước lỗi nặng
/// (timeout/hủy/bị từ chối), còn xung đột manifest, đã đủ N exec kể từ
/// lần toàn phần gần nhất, hoặc quá lâu kể từ lần toàn phần gần nhất.
/// Đầu/cuối lượt luôn toàn phần ở tầng gọi (xem `sync_turn_start`/
/// `sync_turn_end`) nên quyết định này chỉ nằm giữa hai mốc đó.
fn decide_sync(
    state: &SyncState,
    now: Instant,
    cfg: &SyncConfig,
    prev_bad: bool,
    has_conflicts: bool,
) -> SyncDecision {
    if !cfg.fast_path || prev_bad || state.force_full || has_conflicts {
        return SyncDecision::Full;
    }
    if cfg.full_every > 0 && state.execs >= cfg.full_every {
        return SyncDecision::Full;
    }
    if cfg.full_secs > 0
        && now.duration_since(state.last_full) >= Duration::from_secs(cfg.full_secs)
    {
        return SyncDecision::Full;
    }
    SyncDecision::Fast
}

/// Đường nhanh không bao giờ bỏ bước đẩy host→guest khi workspace đã đổi
/// kể từ lần khớp gần nhất.
fn needs_push(state: &SyncState, host_revision: u64, decision: SyncDecision) -> bool {
    decision == SyncDecision::Full || state.host_rev != host_revision
}

impl VmService {
    #[must_use]
    pub fn new(root: VmRoot) -> Self {
        Self {
            manager: Arc::new(VmManager::new(root)),
            leases: Mutex::new(HashMap::new()),
            quota_tasks: Mutex::new(HashMap::new()),
            notices: Arc::new(Mutex::new(HashMap::new())),
            exec_locks: Arc::new(Mutex::new(HashMap::new())),
            sync_states: Mutex::new(HashMap::new()),
            scan_seq: AtomicU64::new(0),
        }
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
        Self::new(root)
    }

    #[must_use]
    pub fn manager(&self) -> &Arc<VmManager> {
        &self.manager
    }

    /// Đặc tả hiệu lực cho một phiên: ghi đè của phiên thắng cấu hình host.
    #[must_use]
    pub fn effective_spec(host: Option<&VmSettings>, session: Option<&VmSettings>) -> VmSpec {
        let s = session.or(host).cloned().unwrap_or_default();
        VmSpec {
            processors: u32::try_from(s.processors.get()).unwrap_or(2).clamp(1, 64),
            memory_mib: s.ram_mib.get().max(512),
            scratch_gib: s.scratch_gib.get().max(1),
            root_workload: s.root_workload,
            network: map_preset(s.network),
            gateway_port: None,
            proxy_port: None,
            work_quota_mib: s.work_quota_mib.map(|v| v.get()),
            scratch_template: s.scratch_template.clone().map(PathBuf::from),
        }
    }

    /// Gắn backend máy ảo vào một phiên vừa tạo (đợt V2 + cổng gateway V4).
    /// Kiểm tra WHP/gói tại đây để `session/new` lỗi sớm và rõ ràng; việc
    /// boot VM diễn ra lười ở lần exec đầu tiên.
    pub async fn attach_session(
        self: &Arc<Self>,
        state: &Arc<HostState>,
        actor: &Arc<SessionActor>,
        session_vm: Option<&VmSettings>,
        model_ref: &ModelRef,
    ) -> Result<(), ErrorCode> {
        match self.manager.probe() {
            windagent_vm::runtime::ProbeResult::Available => {}
            windagent_vm::runtime::ProbeResult::Unavailable(reason) => {
                eprintln!("windagent-runtime-host: máy ảo không khả dụng: {reason}");
                return Err(ErrorCode::Internal);
            }
        }
        let settings = state.settings_snapshot();
        let mut spec = Self::effective_spec(settings.vm.as_ref(), session_vm);
        let session_id = actor.session.id().clone();
        // Cổng gateway của phiên: token loopback chỉ cấp cho guest này; khóa
        // thật không rời host. Cổng được mở xuyên host-loopback qua preset.
        let turn_id = TurnId::from(format!("vm-gateway-{}", session_id.as_str()));
        match state
            .loopback
            .acquire(LoopbackRun {
                session_id: session_id.clone(),
                turn_id,
                model: model_ref.clone(),
                cancel: state.shutdown.clone(),
            })
            .await
        {
            Ok(lease) => {
                spec.gateway_port = Some(lease.port());
                self.store_lease(session_id.as_str(), lease).await;
            }
            Err(e) => {
                eprintln!("windagent-runtime-host: cấp cổng gateway VM lỗi: {e}");
                return Err(ErrorCode::Internal);
            }
        }
        actor.session.set_vm_exec(Arc::new(VmSessionExec {
            service: Arc::clone(self),
            session_id: session_id.as_str().to_string(),
            workspace: Arc::clone(actor.session.workspace()),
            spec: spec.clone(),
        }));
        self.write_gateway_file(&session_id);
        if let Some(limit_mib) = spec.work_quota_mib {
            self.start_quota_watch(session_id.as_str(), limit_mib);
        }
        Ok(())
    }

    /// Sau khi một phiên cũ được nạp lại (ensure_session): nếu đã có bản
    /// ghi máy ảo thì gắn lại backend (máy ảo đang sống không bị boot lại).
    pub async fn attach_loaded_session(
        self: &Arc<Self>,
        state: &Arc<HostState>,
        actor: &Arc<SessionActor>,
    ) {
        let sid = actor.session.id().as_str().to_string();
        let has_record = tokio::task::spawn_blocking({
            let manager = Arc::clone(&self.manager);
            move || manager.record(&sid).ok().flatten().is_some()
        })
        .await
        .unwrap_or(false);
        if !has_record {
            return;
        }
        let model_ref = actor
            .session
            .model_ref()
            .unwrap_or_else(|_| windagent_protocol::v3::ModelRef::auto());
        if let Err(code) = self.attach_session(state, actor, None, &model_ref).await {
            eprintln!(
                "windagent-runtime-host: gắn lại VM cho phiên {} lỗi ({code:?}); phiên chạy chế độ host",
                actor.session.id().as_str()
            );
            actor.session.clear_vm_exec();
        }
    }

    /// Khóa theo phiên VM đã cấp (R2-3); dùng chung cho exec và đồng bộ lượt.
    async fn vm_lock(&self, session_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self.exec_locks.lock().await;
        map.entry(session_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    async fn sync_state_snapshot(&self, session_id: &str) -> SyncState {
        self.sync_states
            .lock()
            .await
            .get(session_id)
            .copied()
            .unwrap_or_else(SyncState::fresh)
    }

    async fn store_sync_state(&self, session_id: &str, state: SyncState) {
        self.sync_states
            .lock()
            .await
            .insert(session_id.to_string(), state);
    }

    fn next_scan_id(&self) -> String {
        format!(
            "scan{}-{}",
            std::process::id(),
            self.scan_seq.fetch_add(1, Ordering::Relaxed)
        )
    }

    /// Lưu lease gateway cho phiên, thu hồi lease cũ tường minh (M4).
    /// Token của guest vẫn đi qua gateway của host (TokenEntry gắn
    /// session/model thật) nên mọi cuộc gọi model từ guest đều bị tính
    /// ngân sách/usage của phiên như cuộc gọi loopback thông thường —
    /// không có đường bypass.
    async fn store_lease(&self, session_id: &str, lease: LoopbackLease) {
        let old = self.leases.lock().await.remove(session_id);
        if let Some(old) = old {
            old.release().await;
        }
        self.leases
            .lock()
            .await
            .insert(session_id.to_string(), lease);
    }

    /// Đảm bảo VM đang chạy trước lần exec: staged workspace vào `work\`
    /// lần đầu, rồi `ensure_vm` (gắn lại nếu sống, boot nếu chưa). Khi chưa
    /// có bản ghi, dùng đặc tả ở `fallback_spec` (kèm cổng gateway đã cấp).
    async fn ensure_running(
        &self,
        session_id: &str,
        workspace_root: &Path,
        fallback_spec: &VmSpec,
    ) -> Result<(), String> {
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let ws_root = workspace_root.to_path_buf();
        let fallback = fallback_spec.clone();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            let paths = manager.paths(&sid).map_err(|e| e.to_string())?;
            let record = manager.record(&sid).map_err(|e| e.to_string())?;
            let status = manager.status(&sid).map_err(|e| e.to_string())?;
            if status.state == VmState::Running {
                return Ok(());
            }
            let spec = record.map(|r| r.spec).unwrap_or(fallback);
            let work = paths.work_dir();
            let staged = work.join(".git").exists() || work.join(".windagent-synced").exists();
            if !staged {
                // Thư mục phiên phải được tạo RIÊNG TƯ trước khi chép staged:
                // nvx từ chối VmDir kế thừa ACE từ cha (đo thật qua E2E).
                paths.create_dirs().map_err(|e| e.to_string())?;
                mirror_tree(&ws_root, &work, true)?;
                // Cơ sở manifest cho hợp nhất ba chiều + diff không-dùng-git (C1/H1).
                manager
                    .stage_manifest(&sid, &ws_root)
                    .map_err(|e| e.to_string())?;
            }
            let shares = vec![ShareSpec::new(work, GUEST_WORK_TARGET)];
            manager
                .ensure_vm(&sid, &spec, &shares)
                .map_err(|e| e.to_string())?;
            Ok(())
        })
        .await
        .map_err(|e| format!("tác vụ máy ảo bị hủy: {e}"))?
    }

    /// Đồng bộ đầu lượt: hợp nhất ba chiều host↔`work\` theo manifest (H1 —
    /// thay đổi tạo trong VM ở lượt trước không bị bản host cũ đè), rồi
    /// đồng bộ `work\` → `/tmp/work` trong guest.
    pub async fn sync_turn_start(&self, state: &Arc<HostState>, actor: &Arc<SessionActor>) {
        if actor.session.vm_exec().is_none() {
            return;
        }
        let Some(ws_root) = workspace_root_of(state, actor) else {
            return;
        };
        let sid = actor.session.id().as_str().to_string();
        let lock = self.vm_lock(&sid).await;
        let _guard = lock.lock().await;
        let manager = Arc::clone(&self.manager);
        let ws_root = ws_root.to_path_buf();
        let sid_for_sync = sid.clone();
        let result = tokio::task::spawn_blocking(move || {
            merge_and_push_sync(&manager, &sid_for_sync, &ws_root)
        })
        .await;
        match result {
            Ok(Ok(())) => {
                // Đầu lượt luôn toàn phần: mốc khớp theo revision hiện tại
                // và đếm lại exec từ đây (fast path chỉ nằm giữa các lượt).
                let host_rev = state
                    .workspace(&actor.workspace_id)
                    .map(|ws| ws.workspace.revision());
                let mut sync = self.sync_state_snapshot(&sid).await;
                if let Some(rev) = host_rev {
                    sync.host_rev = rev;
                }
                sync.execs = 0;
                sync.last_full = Instant::now();
                sync.force_full = false;
                self.store_sync_state(&sid, sync).await;
            }
            Ok(Err(e)) => {
                eprintln!("windagent-runtime-host: đồng bộ đầu lượt vào VM lỗi: {e}");
                let mut sync = self.sync_state_snapshot(&sid).await;
                sync.force_full = true;
                self.store_sync_state(&sid, sync).await;
            }
            Err(e) => {
                eprintln!("windagent-runtime-host: đồng bộ đầu lượt vào VM lỗi: {e:?}");
                let mut sync = self.sync_state_snapshot(&sid).await;
                sync.force_full = true;
                self.store_sync_state(&sid, sync).await;
            }
        }
    }

    /// Đồng bộ cuối lượt: `/tmp/work` → `work\` để host có diff mới nhất
    /// cho `vm/status`/`vm/import`.
    pub async fn sync_turn_end(&self, _state: &Arc<HostState>, actor: &Arc<SessionActor>) {
        if actor.session.vm_exec().is_none() {
            return;
        }
        let sid = actor.session.id().as_str().to_string();
        let lock = self.vm_lock(&sid).await;
        let _guard = lock.lock().await;
        let manager = Arc::clone(&self.manager);
        let sid2 = sid.clone();
        let result = tokio::task::spawn_blocking(move || {
            manager.sync_guest_to_work(&sid).map_err(|e| e.to_string())
        })
        .await;
        match result {
            // Cuối lượt luôn toàn phần (guest → work): đếm exec lại từ đầu;
            // host_rev giữ nguyên vì revision chưa đổi (chưa import).
            Ok(Ok(_)) => {
                let mut sync = self.sync_state_snapshot(&sid2).await;
                sync.execs = 0;
                sync.last_full = Instant::now();
                sync.force_full = false;
                self.store_sync_state(&sid2, sync).await;
            }
            other => {
                eprintln!("windagent-runtime-host: đồng bộ cuối lượt từ VM lỗi: {other:?}");
                let mut sync = self.sync_state_snapshot(&sid2).await;
                sync.force_full = true;
                self.store_sync_state(&sid2, sync).await;
            }
        }
    }

    /// Xóa máy ảo của một phiên bị xóa hẳn: thu hồi tài nguyên theo phiên
    /// (`cleanup_session`: quota watcher, lease gateway, notices và khóa
    /// exec), rồi — khi còn bản ghi máy ảo — kill tiến trình OpenVMM và gỡ
    /// toàn bộ thư mục máy ảo của phiên qua `VmManager::delete(.., true)`.
    /// Lỗi chỉ ghi log để xóa phiên không thất bại vì dọn VM.
    pub async fn delete_session_vm(&self, session_id: &str) {
        self.cleanup_session(session_id).await;
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let result = tokio::task::spawn_blocking(move || -> Result<bool, windagent_vm::VmError> {
            if manager.record(&sid)?.is_some() {
                manager.delete(&sid, true)?;
                Ok(true)
            } else {
                Ok(false)
            }
        })
        .await;
        match result {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => {
                eprintln!("windagent-runtime-host: xóa máy ảo của phiên {session_id} lỗi: {e}");
            }
            Err(e) => {
                eprintln!(
                    "windagent-runtime-host: tác vụ xóa máy ảo của phiên {session_id} bị hủy: {e}"
                );
            }
        }
    }

    /// Dọn tài nguyên theo phiên khi xóa phiên/VM: hủy quota watcher, thu
    /// hồi token gateway.
    pub async fn cleanup_session(&self, session_id: &str) {
        if let Some(token) = self.quota_tasks.lock().await.remove(session_id) {
            token.cancel();
        }
        self.notices.lock().await.remove(session_id);
        // P4: gỡ cả mục khóa exec để map không rò rỉ theo thời gian.
        self.exec_locks.lock().await.remove(session_id);
        self.sync_states.lock().await.remove(session_id);
        if let Some(lease) = self.leases.lock().await.remove(session_id) {
            lease.release().await;
        }
    }

    /// Thông báo nghiệp vụ hiện tại của phiên (quota kill…), nếu có.
    pub async fn notice(&self, session_id: &str) -> Option<String> {
        self.notices.lock().await.get(session_id).cloned()
    }

    /// Đồng bộ trước mỗi exec (H2): hợp nhất host→work theo manifest rồi
    /// đẩy xuống guest để lệnh trong VM thấy các sửa đổi bằng công cụ tệp.
    async fn sync_before_exec(
        &self,
        session_id: &str,
        workspace_root: &Path,
    ) -> Result<(), String> {
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let ws_root = workspace_root.to_path_buf();
        tokio::task::spawn_blocking(move || merge_and_push_sync(&manager, &sid, &ws_root))
            .await
            .map_err(|e| format!("tác vụ đồng bộ trước exec bị hủy: {e}"))?
    }

    /// Đồng bộ sau mỗi exec (H2): guest → `work\` để host nhìn thấy thay đổi
    /// mới nhất ngay trong cùng lượt (vm/status, import, lượt kế tiếp).
    async fn sync_after_exec(&self, session_id: &str) -> Result<(), String> {
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        tokio::task::spawn_blocking(move || {
            let paths = manager.paths(&sid).map_err(|e| format!("sync_guest_to_work: {e}"))?;
            let sync = manager.sync_guest_to_work(&sid)
                .map_err(|e| format!("sync_guest_to_work ({}): {e}", paths.saved_vm_json().display()))?;
            if sync.exit_code != Some(0) {
                return Err(format!(
                    "sync_guest_to_work ({}): mã thoát {:?}, hết hạn {}, bị hủy {}, bị từ chối {}: {}",
                    paths.work_dir().display(), sync.exit_code, sync.timed_out, sync.cancelled,
                    sync.rejected, String::from_utf8_lossy(&sync.stderr)
                ));
            }
            Ok(())
        })
        .await
        .map_err(|e| format!("sync_guest_to_work: tác vụ đồng bộ bị hủy: {e}"))?
    }

    fn write_gateway_file(&self, session_id: &SessionId) {
        // Đồng bộ ở đây: thư mục work nhỏ, gọi từ đường async nhưng rẻ.
        let Ok(paths) = self.manager.paths(session_id.as_str()) else {
            return;
        };
        // Thư mục phiên phải là riêng tư TRƯỚC khi tạo bất kỳ thư mục con nào
        // bằng create_dir_all (ACL kế thừa làm nvx từ chối VmDir — đo thật E2E).
        if paths.create_dirs().is_err() {
            return;
        }
        let dir = paths.work_dir().join(".windagent");
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        // Lease được giữ trong map; đọc cổng/token qua bản ghi tạm bằng
        // cách spawn_blocking thử lần lượt — ở đây chỉ ghi khi có lease
        // bằng cách lấy tham chiếu qua try_lock là đủ cho best-effort.
        if let Ok(map) = self.leases.try_lock()
            && let Some(lease) = map.get(session_id.as_str())
        {
            let body = serde_json::json!({
                "base_url": format!("http://{GUEST_GATEWAY_HOST}:{}", lease.port()),
                "token": lease.token(),
                "note": "Gateway loopback của host; khóa API thật không nằm trong máy ảo.",
            });
            let _ = std::fs::write(
                dir.join("gateway.json"),
                serde_json::to_string_pretty(&body).unwrap_or_default(),
            );
        }
    }

    fn start_quota_watch(&self, session_id: &str, limit_mib: u64) {
        let sid = session_id.to_string();
        let manager = Arc::clone(&self.manager);
        let token = CancellationToken::new();
        if let Ok(mut map) = self.quota_tasks.try_lock()
            && let Some(old) = map.insert(sid.clone(), token.clone())
        {
            old.cancel();
        }
        let limit_bytes = limit_mib * 1024 * 1024;
        let notices = Arc::clone(&self.notices);
        tokio::spawn(async move {
            let mut warned = false;
            loop {
                tokio::select! {
                    () = token.cancelled() => break,
                    () = tokio::time::sleep(Duration::from_secs(2)) => {}
                }
                let sid2 = sid.clone();
                let mgr = Arc::clone(&manager);
                let decision =
                    tokio::task::spawn_blocking(move || mgr.quota(&sid2, limit_bytes)).await;
                let decision = match decision {
                    Ok(Ok(d)) => d,
                    _ => continue,
                };
                match decision {
                    QuotaDecision::Exceeded(used) => {
                        eprintln!(
                            "windagent-runtime-host: VM {sid} vượt hạn work {used} > {limit_bytes} byte — kill máy ảo"
                        );
                        // M3: báo rõ cho exec kế tiếp + vm/status thay vì lỗi khó hiểu.
                        notices.lock().await.insert(
                            sid.clone(),
                            format!(
                                "Máy ảo đã bị dừng do vượt hạn dung lượng thư mục chia sẻ (đã dùng {used} byte, hạn {limit_bytes} byte). Hãy xóa bớt tệp trong máy ảo hoặc tăng hạn mức rồi tạo lại phiên."
                            ),
                        );
                        let sid3 = sid.clone();
                        let _ = tokio::task::spawn_blocking(move || manager.kill(&sid3)).await;
                        break;
                    }
                    QuotaDecision::Warn(used) => {
                        if !warned {
                            warned = true;
                            eprintln!(
                                "windagent-runtime-host: VM {sid} dung lượng work đã dùng {used}/{limit_bytes} byte"
                            );
                        }
                    }
                    QuotaDecision::Within => warned = false,
                }
            }
        });
    }

    /// Nhập thay đổi từ `work\` về workspace thật qua ChangeSet (M1): dựng
    /// changeset bằng `ChangeSetDraft` và `Workspace::commit` (journal +
    /// checkpoint + review/undo như các sửa đổi bằng công cụ tệp), ba chiều
    /// theo `import_plan`. Tệp binary/quá lớn không nhập được dạng text được
    /// tính là xung đột chứ không âm thầm bỏ qua.
    pub async fn import_from_work(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
    ) -> Result<ImportReport, String> {
        let lock = self.vm_lock(session_id).await;
        let _guard = lock.lock().await;
        self.sync_after_exec(session_id).await?;
        self.import_locked(session_id, workspace, None).await
    }

    /// Bên gọi đã giữ khóa VM và đồng bộ guest → work thành công.
    async fn import_locked(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
        request: Option<&VmExecRequest>,
    ) -> Result<ImportReport, String> {
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let sid_typed = windagent_protocol::v3::SessionId::from(sid.as_str());
        let ws_root = workspace.root().to_path_buf();
        let ws_clone = Arc::clone(workspace);
        let built = tokio::task::spawn_blocking(move || -> Result<ImportBuild, String> {
            let paths = manager
                .paths(&sid)
                .map_err(|e| format!("import_plan: {e}"))?;
            let plan = manager
                .import_plan(&sid, &ws_root)
                .map_err(|e| format!("import_plan: {e}"))?;
            let work_dir = paths.work_dir();
            let mut built = build_import_draft(
                &ws_clone,
                sid_typed,
                &work_dir,
                &plan.to_copy,
                &plan.to_delete,
                plan.conflicts,
            )
            .map_err(|e| format!("build_draft: {e}"))?;
            built.reasons.extend(plan.conflict_reasons);
            Ok(built)
        })
        .await
        .map_err(|e| {
            format!("import_plan/build_draft: tác vụ dựng changeset nhập VM bị hủy: {e}")
        })??;
        self.finish_import(session_id, workspace, request, built)
            .await
    }

    /// Như `import_locked` nhưng chỉ nhập các đường dẫn scan liệt kê
    /// (`import_plan_for`): envelope đã chép đúng các tệp đó về `work\`
    /// trong cùng exec nên không cần `sync_guest_to_work` nữa. Bên gọi đã
    /// giữ khóa VM.
    async fn import_locked_paths(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
        request: Option<&VmExecRequest>,
        changes: &windagent_vm::manifest::GuestChanges,
    ) -> Result<ImportReport, String> {
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let sid_typed = windagent_protocol::v3::SessionId::from(sid.as_str());
        let ws_root = workspace.root().to_path_buf();
        let ws_clone = Arc::clone(workspace);
        let changes = changes.clone();
        let built = tokio::task::spawn_blocking(move || -> Result<ImportBuild, String> {
            let paths = manager
                .paths(&sid)
                .map_err(|e| format!("import_plan_for: {e}"))?;
            let plan = manager
                .import_plan_for(&sid, &ws_root, &changes)
                .map_err(|e| format!("import_plan_for: {e}"))?;
            let work_dir = paths.work_dir();
            let mut built = build_import_draft(
                &ws_clone,
                sid_typed,
                &work_dir,
                &plan.to_copy,
                &plan.to_delete,
                plan.conflicts,
            )
            .map_err(|e| format!("build_draft: {e}"))?;
            built.reasons.extend(plan.conflict_reasons);
            Ok(built)
        })
        .await
        .map_err(|e| {
            format!("import_plan_for/build_draft: tác vụ dựng changeset nhập VM bị hủy: {e}")
        })??;
        self.finish_import(session_id, workspace, request, built)
            .await
    }

    /// Commit changeset đã dựng (nếu có op nào áp được), đánh dấu manifest
    /// và ghi xung đột — phần đuôi dùng chung của nhập toàn phần và nhập
    /// theo scan.
    async fn finish_import(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
        request: Option<&VmExecRequest>,
        built: ImportBuild,
    ) -> Result<ImportReport, String> {
        let sid_for_mark = session_id.to_string();
        let ImportBuild {
            draft,
            copied,
            deleted,
            conflicts,
            reasons,
        } = built;
        if !copied.is_empty() || !deleted.is_empty() {
            let mut changeset = draft.build().map_err(|e| format!("build_draft: {e}"))?;
            if let Some(request) = request {
                changeset.turn_id = Some(request.turn_id.clone());
                changeset.tool_call_id = Some(request.tool_call_id.clone());
            }
            workspace
                .commit(changeset)
                .await
                .map_err(|e| format!("commit ({}): {e}", workspace.root().display()))?;
        }
        let manager2 = Arc::clone(&self.manager);
        let copied2 = copied.clone();
        let deleted2 = deleted.clone();
        let conflicts2 = conflicts.clone();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            manager2
                .mark_imported(&sid_for_mark, &copied2, &deleted2)
                .map_err(|e| format!("mark_imported: {e}"))?;
            manager2
                .record_conflicts(&sid_for_mark, &conflicts2)
                .map_err(|e| format!("mark_imported/record_conflicts: {e}"))?;
            Ok(())
        })
        .await
        .map_err(|e| format!("mark_imported: tác vụ đánh dấu nhập VM bị hủy: {e}"))??;
        Ok(ImportReport {
            copied: copied.len() as u64,
            deleted: deleted.len() as u64,
            conflicts,
            reasons,
        })
    }

    /// Giải quyết một xung đột đồng bộ (M1/P3): giữ bản guest thì nhập đúng
    /// đường dẫn đó qua ChangeSet; giữ bản host thì chép bản host vào `work\`
    /// (bỏ bản guest). Trả false nếu đường dẫn không còn xung đột/không tìm thấy.
    pub async fn resolve_conflict(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
        path: &str,
        keep_guest: bool,
    ) -> Result<bool, String> {
        if !safe_relative_path(path) {
            return Err(format!("đường dẫn xung đột không hợp lệ: {path}"));
        }
        let lock = self.vm_lock(session_id).await;
        let _guard = lock.lock().await;
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let rel = path.to_string();
        let ws_root = workspace.root().to_path_buf();
        let sid_for_mark = sid.clone();
        let sid_typed = windagent_protocol::v3::SessionId::from(sid.as_str());
        let ws_clone = Arc::clone(workspace);
        if keep_guest {
            // Nhập đúng một đường dẫn qua changeset.
            let built = tokio::task::spawn_blocking(move || -> Result<ImportBuild, String> {
                manager
                    .sync_guest_to_work(&sid)
                    .map_err(|e| e.to_string())?;
                let paths = manager.paths(&sid).map_err(|e| e.to_string())?;
                let work_dir = paths.work_dir();
                let src = work_dir.join(&rel);
                let (to_copy, to_delete) = if src.symlink_metadata().is_ok() {
                    (vec![rel.clone()], Vec::new())
                } else {
                    (Vec::new(), vec![rel.clone()])
                };
                build_import_draft(
                    &ws_clone,
                    sid_typed,
                    &work_dir,
                    &to_copy,
                    &to_delete,
                    Vec::new(),
                )
            })
            .await
            .map_err(|e| format!("tác vụ giải quyết xung đột bị hủy: {e}"))??;
            let ImportBuild {
                draft,
                copied,
                deleted,
                ..
            } = built;
            if copied.is_empty() && deleted.is_empty() {
                return Ok(false);
            }
            let changeset = draft.build().map_err(|e| e.to_string())?;
            workspace
                .commit(changeset)
                .await
                .map_err(|e| e.to_string())?;
            let manager2 = Arc::clone(&self.manager);
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                manager2
                    .mark_imported(&sid_for_mark, &copied, &deleted)
                    .map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| format!("tác vụ đánh dấu giải quyết xung đột bị hủy: {e}"))??;
            Ok(true)
        } else {
            // Giữ bản host: chép workspace → work\ (hoặc xóa work nếu host không có).
            let path_owned = path.to_string();
            let result = tokio::task::spawn_blocking(move || -> Result<Vec<String>, String> {
                let paths = manager.paths(&sid).map_err(|e| e.to_string())?;
                let work_dir = paths.work_dir();
                let host_now = windagent_vm::manifest::file_sig(
                    &ws_root.join(path_owned.replace('/', std::path::MAIN_SEPARATOR_STR)),
                );
                let dst = work_dir.join(path_owned.replace('/', std::path::MAIN_SEPARATOR_STR));
                match host_now {
                    Some(_) => {
                        if let Ok(meta) = std::fs::symlink_metadata(&dst)
                            && !meta.is_dir()
                        {
                            std::fs::remove_file(&dst).map_err(|e| e.to_string())?;
                        }
                        if let Some(parent) = dst.parent() {
                            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                        }
                        std::fs::copy(
                            ws_root.join(path_owned.replace('/', std::path::MAIN_SEPARATOR_STR)),
                            &dst,
                        )
                        .map_err(|e| e.to_string())?;
                        Ok(vec![path_owned.clone()])
                    }
                    None => {
                        if let Ok(meta) = std::fs::symlink_metadata(&dst)
                            && !meta.is_dir()
                        {
                            std::fs::remove_file(&dst).map_err(|e| e.to_string())?;
                        }
                        Ok(Vec::new())
                    }
                }
            })
            .await
            .map_err(|e| format!("tác vụ giữ bản host bị hủy: {e}"))??;
            let manager2 = Arc::clone(&self.manager);
            let sid2 = session_id.to_string();
            let rel2 = path.to_string();
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                if result.is_empty() {
                    manager2
                        .mark_imported(&sid2, &[], &[rel2])
                        .map_err(|e| e.to_string())
                } else {
                    manager2
                        .mark_imported(&sid2, &result, &[])
                        .map_err(|e| e.to_string())
                }
            })
            .await
            .map_err(|e| format!("tác vụ đánh dấu giữ bản host bị hủy: {e}"))??;
            Ok(true)
        }
    }
}

/// Hợp nhất ba chiều host→`work\` rồi đẩy xuống guest, kèm xóa tường minh
/// trong guest các tệp merge báo đã xóa khỏi `work\` (R2-3: chiều lên guest
/// không dùng `--delete` toàn cục nên tệp do job nền tạo ra được giữ).
/// Gọi khi đang cầm khóa VM của phiên.
fn merge_and_push_sync(
    manager: &VmManager,
    session_id: &str,
    workspace_root: &Path,
) -> Result<(), String> {
    let report = manager
        .merge_host_into_work(session_id, workspace_root)
        .map_err(|e| e.to_string())?;
    let sync = manager
        .sync_work_to_guest(session_id)
        .map_err(|e| e.to_string())?;
    if sync.exit_code != Some(0) {
        // Không chặn lệnh: rsync có thể trả 23/24 (chép một phần) mà guest vẫn
        // dùng được; lần exec sau chép lại vì mốc chưa được cập nhật.
        eprintln!(
            "windagent-runtime-host: sync_work_to_guest mã thoát {:?}: {}",
            sync.exit_code,
            String::from_utf8_lossy(&sync.stderr)
        );
    }
    if !report.deleted_from_work.is_empty() {
        manager
            .delete_in_guest(session_id, &report.deleted_from_work)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn map_preset(p: windagent_protocol::v3::VmNetworkPreset) -> VmNetworkPreset {
    match p {
        windagent_protocol::v3::VmNetworkPreset::Default => VmNetworkPreset::Default,
        windagent_protocol::v3::VmNetworkPreset::ProxyOnly => VmNetworkPreset::ProxyOnly,
        windagent_protocol::v3::VmNetworkPreset::Offline => VmNetworkPreset::Offline,
    }
}

pub fn protocol_preset(p: VmNetworkPreset) -> windagent_protocol::v3::VmNetworkPreset {
    match p {
        VmNetworkPreset::Default => windagent_protocol::v3::VmNetworkPreset::Default,
        VmNetworkPreset::ProxyOnly => windagent_protocol::v3::VmNetworkPreset::ProxyOnly,
        VmNetworkPreset::Offline => windagent_protocol::v3::VmNetworkPreset::Offline,
    }
}

pub fn protocol_state(s: VmState) -> windagent_protocol::v3::VmState {
    match s {
        VmState::Creating => windagent_protocol::v3::VmState::Creating,
        VmState::Running => windagent_protocol::v3::VmState::Running,
        VmState::Stopped => windagent_protocol::v3::VmState::Stopped,
        VmState::Attaching => windagent_protocol::v3::VmState::Attaching,
        VmState::Error => windagent_protocol::v3::VmState::Error,
        VmState::NotCreated => windagent_protocol::v3::VmState::NotCreated,
    }
}

fn workspace_root_of(state: &HostState, actor: &SessionActor) -> Option<PathBuf> {
    let ws = state.workspace(&actor.workspace_id)?;
    Some(ws.workspace.root().to_path_buf())
}

/// Backend thực thi của một phiên: boot/gắn lại lười qua dịch vụ rồi chạy
/// lệnh bằng `windagent-vm` trong guest.
struct VmSessionExec {
    service: Arc<VmService>,
    session_id: String,
    workspace: Arc<windagent_workspace::Workspace>,
    /// Đặc tả lúc gắn (dùng khi chưa có bản ghi vm.json nào).
    spec: VmSpec,
}

impl VmExec for VmSessionExec {
    fn exec<'a>(
        &'a self,
        request: VmExecRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<VmExecOutcome, String>> {
        Box::pin(async move {
            // M3: VM bị kill do quota → báo rõ nguyên nhân, không tự boot lại.
            if let Some(notice) = self.service.notice(&self.session_id).await {
                return Err(notice);
            }
            // R2-3: khóa theo VM bao trọn ensure → sync_before → exec →
            // sync_after. Sub-agent dùng chung VmExec này nên các exec song
            // song (tối đa 3) được tuần tự hóa — đồng bộ của B không xóa tệp
            // A vừa tạo trong /tmp/work. Hệ quả: lệnh trong một VM chạy tuần tự.
            let lock = self.service.vm_lock(&self.session_id).await;
            let _guard = lock.lock().await;
            self.service
                .ensure_running(&self.session_id, self.workspace.root(), &self.spec)
                .await?;
            // Fast path (P3.1): chỉ đồng bộ hai chiều quanh exec khi host
            // đã đổi (revision lệch mốc đã khớp), quyết định bắt buộc toàn
            // phần, hoặc chưa từng khớp. Lệnh không đổi gì trên host và
            // guest chạy đúng một exec kèm scan envelope; lệch revision
            // vẫn đẩy đầy đủ như H2.
            let cfg = SyncConfig::from_env();
            let mut sync = self.service.sync_state_snapshot(&self.session_id).await;
            let host_rev_at_start = self.workspace.revision();
            let has_conflicts = if cfg.fast_path {
                let manager = Arc::clone(&self.service.manager);
                let sid = self.session_id.clone();
                tokio::task::spawn_blocking(move || manager.manifest_conflicts(&sid))
                    .await
                    .map(|conflicts| !conflicts.is_empty())
                    .unwrap_or(true)
            } else {
                false
            };
            let decision = decide_sync(&sync, Instant::now(), &cfg, false, has_conflicts);
            let push = needs_push(&sync, host_rev_at_start, decision)
                || !cfg.fast_path
                || decision == SyncDecision::Full;
            if push {
                self.service
                    .sync_before_exec(&self.session_id, self.workspace.root())
                    .await?;
                sync.host_rev = self.workspace.revision();
                sync.execs = 0;
                sync.last_full = Instant::now();
                sync.force_full = false;
                self.service.store_sync_state(&self.session_id, sync).await;
            }
            // Chỉ quét khi không vừa đẩy (listing trong guest chưa gồm các
            // tệp vừa đẩy) và quyết định là Fast.
            let scan_id = if cfg.fast_path && decision == SyncDecision::Fast && !push {
                Some(self.service.next_scan_id())
            } else {
                None
            };
            let manager = Arc::clone(&self.service.manager);
            let sid = self.session_id.clone();
            let cwd_guest = self.guest_cwd(&request.cwd_host);
            let command = request.command.clone();
            let timeout = request.timeout;
            // R2-4: sync_after chạy trên MỌI nhánh sau khi exec đã bắt đầu
            // (kể cả lỗi/cancel) để thay đổi guest không bị kẹt tới lượt sau.
            let scan_for_exec = scan_id.clone();
            let result = tokio::task::spawn_blocking(move || {
                let cancel2 = cancel.clone();
                let cancelled = || cancel2.is_cancelled();
                match &scan_for_exec {
                    Some(id) => {
                        manager.exec_with_scan(&sid, &command, &cwd_guest, timeout, &cancelled, id)
                    }
                    None => manager.exec(&sid, &command, &cwd_guest, timeout, &cancelled),
                }
            })
            .await
            .map_err(|e| format!("tác vụ exec VM bị hủy: {e}"))
            .and_then(|r| r.map_err(|e| e.to_string()));
            let bad_outcome = match &result {
                Ok(outcome) => outcome.timed_out || outcome.cancelled || outcome.rejected,
                Err(_) => true,
            };
            // Nhập sau exec: đường nhanh chỉ khi scan complete; timeout/
            // hủy/bị từ chối/lỗi exec hoặc thiếu danh sách đều về đường
            // toàn phần ngay trong exec này (không chờ lượt sau).
            let mut did_full_post = false;
            let imported = if bad_outcome {
                did_full_post = true;
                match self.service.sync_after_exec(&self.session_id).await {
                    Ok(()) => {
                        self.service
                            .import_locked(&self.session_id, &self.workspace, Some(&request))
                            .await
                    }
                    Err(error) => Err(error),
                }
            } else if let Some(scan_id) = scan_id.clone() {
                let manager = Arc::clone(&self.service.manager);
                let sid = self.session_id.clone();
                let changes = tokio::task::spawn_blocking(move || {
                    let paths = manager.paths(&sid).ok()?;
                    Some(windagent_vm::manifest::read_guest_changes(
                        &paths.work_dir(),
                        &scan_id,
                    ))
                })
                .await
                .ok()
                .flatten();
                match changes {
                    Some(changes) if changes.complete && changes.is_empty() => Ok(ImportReport {
                        copied: 0,
                        deleted: 0,
                        conflicts: Vec::new(),
                        reasons: Default::default(),
                    }),
                    Some(changes) if changes.complete => {
                        self.service
                            .import_locked_paths(
                                &self.session_id,
                                &self.workspace,
                                Some(&request),
                                &changes,
                            )
                            .await
                    }
                    _ => {
                        did_full_post = true;
                        match self.service.sync_after_exec(&self.session_id).await {
                            Ok(()) => {
                                self.service
                                    .import_locked(
                                        &self.session_id,
                                        &self.workspace,
                                        Some(&request),
                                    )
                                    .await
                            }
                            Err(error) => Err(error),
                        }
                    }
                }
            } else {
                did_full_post = true;
                match self.service.sync_after_exec(&self.session_id).await {
                    Ok(()) => {
                        self.service
                            .import_locked(&self.session_id, &self.workspace, Some(&request))
                            .await
                    }
                    Err(error) => Err(error),
                }
            };
            // Cập nhật mốc đồng bộ: nhập thành công làm host/guest khớp ở
            // revision hiện tại (commit nhập cũng bump revision); còn
            // xung đột hoặc lỗi nhập thì ép toàn phần ở exec kế tiếp.
            match &imported {
                Ok(report) => {
                    if did_full_post {
                        sync.execs = 0;
                        sync.last_full = Instant::now();
                    } else {
                        sync.execs = sync.execs.saturating_add(1);
                    }
                    sync.force_full = !report.conflicts.is_empty();
                    sync.host_rev = self.workspace.revision();
                }
                Err(_) => {
                    sync.force_full = true;
                }
            }
            if bad_outcome {
                sync.force_full = true;
            }
            self.service.store_sync_state(&self.session_id, sync).await;
            let sync_note = match imported {
                Ok(report) => report.sync_note(),
                Err(error) => {
                    eprintln!("windagent-runtime-host: nhập thay đổi VM lỗi: {error}");
                    Some(format!(
                        "[windagent] VM sync: nhập thay đổi thất bại: {}",
                        windagent_agent::tools::truncate_bytes(&error, 400).0
                    ))
                }
            };
            let outcome = result.map_err(|error| match &sync_note {
                Some(note) => format!("{error}\n{note}"),
                None => error,
            })?;
            Ok(VmExecOutcome {
                sync_note,
                exit_code: outcome.exit_code,
                stdout: outcome.stdout,
                stderr: outcome.stderr,
                truncated: outcome.truncated,
                timed_out: outcome.timed_out,
                cancelled: outcome.cancelled,
                rejected: outcome.rejected,
                duration: outcome.duration,
            })
        })
    }

    fn guest_cwd(&self, cwd_host: &Path) -> String {
        match cwd_host.strip_prefix(self.workspace.display_root()) {
            Ok(rel) if rel.as_os_str().is_empty() => "/tmp/work".to_string(),
            Ok(rel) => {
                let joined = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                format!("/tmp/work/{joined}")
            }
            Err(_) => "/tmp/work".to_string(),
        }
    }
}

/// Sao cây thư mục host → đích bằng cách không-đi-theo-symlink; bỏ qua
/// symlink/reparse và các thư mục nặng trong danh sách (trừ `.git` khi
/// `include_git` — staged lần đầu). Trả (số tệp, số byte).
pub fn mirror_tree(src: &Path, dst: &Path, include_git: bool) -> Result<(u64, u64), String> {
    let mut files = 0u64;
    let mut bytes = 0u64;
    let mut stack: Vec<PathBuf> = vec![src.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let rel = dir
            .strip_prefix(src)
            .map_err(|e| e.to_string())?
            .to_path_buf();
        let target_dir = dst.join(&rel);
        std::fs::create_dir_all(&target_dir).map_err(|e| e.to_string())?;
        let read = std::fs::read_dir(&dir).map_err(|e| e.to_string())?;
        for entry in read {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if meta.file_type().is_symlink() || is_reparse(&meta) {
                continue;
            }
            if meta.is_dir() {
                let skip = MIRROR_SKIP_DIRS.contains(&name.as_str())
                    || (!include_git && name == ".git")
                    || name == ".windagent-synced";
                if !skip {
                    stack.push(path);
                }
            } else if meta.is_file() {
                if name == ".windagent-synced" {
                    continue;
                }
                let dest = target_dir.join(&name);
                std::fs::copy(&path, &dest).map_err(|e| e.to_string())?;
                files += 1;
                bytes += meta.len();
            }
        }
    }
    Ok((files, bytes))
}

fn is_reparse(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

#[derive(Debug)]
pub struct ImportReport {
    pub copied: u64,
    pub deleted: u64,
    pub conflicts: Vec<String>,
    pub reasons: std::collections::BTreeMap<String, String>,
}

impl ImportReport {
    fn sync_note(&self) -> Option<String> {
        if self.copied == 0 && self.deleted == 0 && self.conflicts.is_empty() {
            return None;
        }
        let mut note = format!(
            "[windagent] VM sync: đã nhập {} tệp mới hoặc sửa, xóa {} tệp",
            self.copied, self.deleted
        );
        if let Some(path) = self.conflicts.first() {
            let reason = self
                .reasons
                .get(path)
                .map(String::as_str)
                .unwrap_or("host và guest cùng thay đổi");
            let detail = format!("{path} ({reason})");
            note.push_str(&format!(
                "; {} xung đột: {} — hãy đọc lại tệp",
                self.conflicts.len(),
                windagent_agent::tools::truncate_bytes(&detail, 400).0
            ));
        }
        Some(note)
    }
}

/// Mỗi op dùng draft riêng vì lỗi create/update/delete tiêu thụ cả draft.
/// Ghép các op hợp lệ để vẫn chỉ commit một lần, cùng phiên và nguồn.
struct ImportDraft(Vec<windagent_workspace::ChangeSetDraft>);

impl ImportDraft {
    fn build(self) -> Result<windagent_workspace::ChangeSet, String> {
        let mut drafts = self.0.into_iter();
        let mut changeset = drafts
            .next()
            .ok_or("không có thay đổi")?
            .build()
            .map_err(|e| e.to_string())?;
        for draft in drafts {
            changeset
                .ops
                .extend(draft.build().map_err(|e| e.to_string())?.ops);
        }
        Ok(changeset)
    }
}

/// Kết quả dựng changeset nhập VM (draft chưa commit + danh sách đã áp).
struct ImportBuild {
    draft: ImportDraft,
    copied: Vec<String>,
    deleted: Vec<String>,
    conflicts: Vec<String>,
    reasons: std::collections::BTreeMap<String, String>,
}

/// VersionToken hiện tại của một tệp workspace (qua read_text của workspace).
fn token_of(
    workspace: &windagent_workspace::Workspace,
    rel: &str,
) -> Result<windagent_protocol::v3::VersionToken, String> {
    let resolved = windagent_workspace::resolve(workspace, rel, None).map_err(|e| e.to_string())?;
    match windagent_workspace::read_text(workspace, &resolved).map_err(|e| e.to_string())? {
        windagent_workspace::ReadResult::Text(read) => Ok(read.version),
        windagent_workspace::ReadResult::Binary(_) => Err("tệp đích nhị phân".into()),
    }
}

/// Kiểm tra từng tệp độc lập, giữ nguyên đường dẫn để giải quyết xung đột.
fn build_import_draft(
    workspace: &Arc<windagent_workspace::Workspace>,
    sid_typed: windagent_protocol::v3::SessionId,
    work_dir: &Path,
    to_copy: &[String],
    to_delete: &[String],
    mut conflicts: Vec<String>,
) -> Result<ImportBuild, String> {
    use windagent_vm::manifest::IMPORT_MAX_FILE_BYTES;
    use windagent_workspace::{ChangeSetDraft, Edit};

    let work = work_dir
        .canonicalize()
        .map_err(|e| format!("{}: {e}", work_dir.display()))?;
    let mut drafts = Vec::new();
    let mut copied = Vec::new();
    let mut deleted = Vec::new();
    let mut reasons = std::collections::BTreeMap::new();
    let mut seen = std::collections::HashSet::new();
    let mut prepare = |rel: &str, delete: bool| -> Result<Option<ChangeSetDraft>, String> {
        if !safe_relative_path(rel) || !seen.insert(rel.to_lowercase()) {
            return Err("đường dẫn không hợp lệ hoặc trùng".into());
        }
        let local = rel.replace('/', std::path::MAIN_SEPARATOR_STR);
        let dest = workspace.root().join(&local);
        let token = match dest.symlink_metadata() {
            Ok(meta) => {
                if meta.is_symlink() || is_reparse(&meta) || !meta.is_file() {
                    return Err("đích không phải tệp thường".into());
                }
                if meta.len() > IMPORT_MAX_FILE_BYTES {
                    return Err("tệp đích vượt 16 MiB".into());
                }
                if cfg!(windows) && meta.permissions().readonly() {
                    return Err("tệp đích chỉ đọc".into());
                }
                Some(token_of(workspace, rel)?)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.to_string()),
        };
        let draft = ChangeSetDraft::new(Arc::clone(workspace))
            .source(windagent_protocol::v3::ChangeSource::Agent)
            .session(Some(sid_typed.clone()));
        if delete {
            return token
                .map(|t| draft.delete(rel, &t))
                .transpose()
                .map_err(|e| e.to_string());
        }
        let src = work.join(local);
        let meta = src.symlink_metadata().map_err(|e| e.to_string())?;
        if meta.is_symlink() || is_reparse(&meta) || !meta.is_file() {
            return Err("nguồn không phải tệp thường".into());
        }
        if meta.len() > IMPORT_MAX_FILE_BYTES {
            return Err("tệp nguồn vượt 16 MiB".into());
        }
        let bytes = std::fs::read(src).map_err(|e| e.to_string())?;
        if bytes.contains(&0) {
            return Err("tệp nhị phân (NUL)".into());
        }
        let text = String::from_utf8(bytes).map_err(|_| "tệp nhị phân hoặc không phải UTF-8")?;
        if token.is_none() {
            // Tệp mới trong thư mục guest vừa tạo: dựng thư mục cha trên host
            // trước, vì ChangeSet chỉ tạo tệp khi thư mục cha đã tồn tại.
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        match token {
            Some(token) => draft.update(rel, &token, Edit::Text(text)),
            None => draft.create(rel, text),
        }
        .map(Some)
        .map_err(|e| e.to_string())
    };
    for (paths, delete, applied) in [
        (to_copy, false, &mut copied),
        (to_delete, true, &mut deleted),
    ] {
        for rel in paths {
            match prepare(rel, delete) {
                Ok(Some(draft)) => {
                    drafts.push(draft);
                    applied.push(rel.clone());
                }
                Ok(None) => {}
                Err(reason) => {
                    conflicts.push(rel.clone());
                    reasons.insert(rel.clone(), format!("build_draft: {reason}"));
                }
            }
        }
    }
    Ok(ImportBuild {
        draft: ImportDraft(drafts),
        copied,
        deleted,
        conflicts,
        reasons,
    })
}

fn safe_relative_path(name: &str) -> bool {
    !windagent_vm::manifest::excluded_from_import(name)
        && !name.contains(['\\', ':'])
        && name.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn nhap_sau_exec_giu_khoa_va_ghi_nhan_xung_dot() {
        let tmp = tempfile::tempdir().expect("tmp");
        let ws = tmp.path().join("ws");
        std::fs::create_dir(&ws).expect("mkdir");
        let service = VmService::new(VmRoot::new(tmp.path().to_owned()));
        let paths = service.manager.paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        let work = paths.work_dir();
        for path in ["edit", "gone", "both"] {
            std::fs::write(ws.join(path), "old").expect("write");
        }
        service.manager.stage_manifest("s1", &ws).expect("stage");
        let workspace = open_test_workspace(&ws, &tmp.path().join("profile"));
        std::fs::write(ws.join("both"), "host").expect("write");
        for path in ["edit", "new", "both"] {
            std::fs::write(work.join(path), "guest").expect("write");
        }
        let request = VmExecRequest {
            turn_id: TurnId::from("t1"),
            tool_call_id: windagent_protocol::v3::ToolCallId::from("call-run_command"),
            command: String::new(),
            cwd_host: ws.clone(),
            timeout: Duration::from_secs(1),
        };
        let lock = service.vm_lock("s1").await;
        let _guard = lock.lock().await;
        let report = tokio::time::timeout(
            Duration::from_secs(10),
            service.import_locked("s1", &workspace, Some(&request)),
        )
        .await
        .expect("không khóa hai lần")
        .expect("import");
        assert_eq!((report.copied, report.deleted), (2, 1));
        assert!(report.sync_note().expect("note").contains("both"));
        assert_eq!(service.manager.manifest_conflicts("s1"), ["both"]);
        assert_eq!(std::fs::read(ws.join("both")).expect("read"), b"host");
        assert_eq!(std::fs::read(ws.join("edit")).expect("read"), b"guest");
        assert!(ws.join("new").is_file() && !ws.join("gone").exists());
        let stored = workspace.changesets();
        assert_eq!(stored.len(), 1);
        assert_eq!(
            stored[0].changeset.tool_call_id.as_ref(),
            Some(&request.tool_call_id)
        );
        let next = service.manager.import_plan("s1", &ws).expect("plan");
        assert!(next.to_copy.is_empty() && next.to_delete.is_empty());
        assert_eq!(next.conflicts, ["both"]);
    }

    #[tokio::test]
    async fn import_loi_dong_bo_neu_ro_buoc_va_duong_dan() {
        let tmp = tempfile::tempdir().expect("tmp");
        let ws = open_test_workspace(tmp.path(), &tmp.path().join("profile"));
        let service = VmService::new(VmRoot::new(tmp.path().to_owned()));
        let err = service
            .import_from_work("s1", &ws)
            .await
            .expect_err("thiếu VM");
        assert!(
            err.contains("sync_guest_to_work") && err.contains("saved-vm.json"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn import_bo_qua_hai_van_tep_build_va_chi_ghi_thay_doi_that() {
        let tmp = tempfile::tempdir().expect("tmp");
        let ws = tmp.path().join("ws");
        let manager = VmManager::new(VmRoot::new(tmp.path().to_owned()));
        let paths = manager.paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        let work = paths.work_dir();
        std::fs::create_dir_all(&ws).expect("mkdir");
        std::fs::write(ws.join("edit.txt"), b"old").expect("write");
        std::fs::write(ws.join("gone.txt"), b"old").expect("write");
        manager.stage_manifest("s1", &ws).expect("stage");
        let workspace = open_test_workspace(&ws, &tmp.path().join("profile"));
        let deps = work.join("packages/app/node_modules");
        std::fs::create_dir_all(&deps).expect("mkdir");
        for i in 0..20_000 {
            std::fs::write(deps.join(format!("{i}.js")), b"x").expect("write");
        }
        for dir in [
            "packages/app/target",
            "packages/.windagent-cache",
            ".git/objects",
        ] {
            std::fs::create_dir_all(work.join(dir)).expect("mkdir");
            std::fs::write(work.join(dir).join("ignored"), b"x").expect("write");
        }
        std::fs::write(work.join("edit.txt"), b"changed").expect("write");
        std::fs::write(work.join("new.txt"), b"new").expect("write");

        let start = std::time::Instant::now();
        let plan = manager.import_plan("s1", &ws).expect("plan");
        assert_eq!(plan.to_copy, ["edit.txt", "new.txt"]);
        assert_eq!(plan.to_delete, ["gone.txt"]);
        let built = build_import_draft(
            &workspace,
            SessionId::from("s1"),
            &work,
            &plan.to_copy,
            &plan.to_delete,
            plan.conflicts,
        )
        .expect("draft");
        assert_eq!(built.copied, plan.to_copy);
        assert_eq!(built.deleted, plan.to_delete);
        assert!(built.conflicts.is_empty(), "{:?}", built.conflicts);
        let changeset = built.draft.build().expect("changeset");
        let elapsed = start.elapsed();
        assert!(elapsed < Duration::from_secs(30), "{elapsed:?}");
        assert_eq!(changeset.ops.len(), 3);
        workspace.commit(changeset).await.expect("commit");
        assert_eq!(
            std::fs::read(ws.join("edit.txt")).expect("read"),
            b"changed"
        );
        assert!(ws.join("new.txt").is_file() && !ws.join("gone.txt").exists());
    }

    #[tokio::test]
    async fn import_tep_loi_thanh_xung_dot_van_ghi_tep_tot() {
        let tmp = tempfile::tempdir().expect("tmp");
        let ws = tmp.path().join("ws");
        let manager = VmManager::new(VmRoot::new(tmp.path().to_owned()));
        let paths = manager.paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        let work = paths.work_dir();
        std::fs::create_dir_all(&ws).expect("mkdir");
        std::fs::write(ws.join("large"), b"keep").expect("write");
        std::fs::write(ws.join("binary"), b"a\0b").expect("write");
        manager.stage_manifest("s1", &ws).expect("stage");
        let workspace = open_test_workspace(&ws, &tmp.path().join("profile"));
        std::fs::File::create(work.join("large"))
            .expect("create")
            .set_len(windagent_vm::manifest::IMPORT_MAX_FILE_BYTES + 1)
            .expect("size");
        std::fs::write(work.join("good"), b"ok").expect("write");
        std::fs::write(work.join("has-nul.bin"), b"a\0b").expect("write");
        std::fs::write(work.join("raw"), [0xff]).expect("write");
        std::fs::create_dir_all(work.join("new")).expect("mkdir");
        std::fs::write(work.join("new/file"), b"x").expect("write");
        for cache in ["src/pkg.egg-info", ".pytest_cache/v", "src/__pycache__"] {
            std::fs::create_dir_all(work.join(cache)).expect("mkdir");
            std::fs::write(work.join(cache).join("f"), b"c").expect("write");
        }
        let plan = manager.import_plan("s1", &ws).expect("plan");
        assert_eq!(plan.conflicts, ["large"]);
        assert!(
            !plan
                .to_copy
                .iter()
                .any(|p| p.contains("cache") || p.contains("egg-info")),
            "{:?}",
            plan.to_copy
        );
        assert!(plan.conflict_reasons["large"].contains("16 MiB"));
        let built = build_import_draft(
            &workspace,
            SessionId::from("s1"),
            &work,
            &plan.to_copy,
            &plan.to_delete,
            plan.conflicts,
        )
        .expect("draft");
        assert_eq!(built.copied, ["good", "new/file"]);
        assert!(built.deleted.is_empty());
        for path in ["binary", "has-nul.bin", "raw"] {
            assert!(
                built.conflicts.iter().any(|c| c == path),
                "{path}: {:?}",
                built.conflicts
            );
            assert!(built.reasons[path].contains("build_draft"));
        }
        workspace
            .commit(built.draft.build().expect("changeset"))
            .await
            .expect("commit");
        assert_eq!(std::fs::read(ws.join("good")).expect("read"), b"ok");
        assert_eq!(std::fs::read(ws.join("new/file")).expect("read"), b"x");
        assert_eq!(std::fs::read(ws.join("large")).expect("read"), b"keep");
        assert!(ws.join("binary").is_file());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn import_duong_dan_dai_va_khong_xoa_tep_bi_khoa() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().expect("tmp");
        let manager = VmManager::new(VmRoot::new(tmp.path().to_owned()));
        let paths = manager.paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        let work = paths.work_dir();
        let ws = tmp.path().join("ws");
        let rel = format!("{}long.txt", "abcdefghij/".repeat(26));
        assert!(work.join(&rel).as_os_str().len() > 260);
        for dir in [&ws, &work] {
            std::fs::create_dir_all(dir.join(&rel).parent().expect("parent")).expect("mkdir");
            std::fs::write(dir.join("locked"), b"keep").expect("write");
        }
        manager.stage_manifest("s1", &ws).expect("stage");
        let workspace = open_test_workspace(&ws, &tmp.path().join("profile"));
        let _lock = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .share_mode(0)
            .open(work.join("locked"))
            .expect("lock");
        std::fs::write(work.join(&rel), b"ok").expect("write");
        let plan = manager.import_plan("s1", &ws).expect("plan");
        assert_eq!(plan.conflicts, ["locked"]);
        assert!(!plan.conflict_reasons["locked"].is_empty());
        assert!(plan.to_delete.is_empty());
        let built = build_import_draft(
            &workspace,
            SessionId::from("s1"),
            &work,
            &plan.to_copy,
            &plan.to_delete,
            plan.conflicts,
        )
        .expect("draft");
        assert_eq!(built.copied, std::slice::from_ref(&rel));
        workspace
            .commit(built.draft.build().expect("changeset"))
            .await
            .expect("commit");
        assert_eq!(std::fs::read(ws.join(rel)).expect("read"), b"ok");
        assert!(ws.join("locked").is_file());
    }

    #[test]
    fn mirror_va_import_khong_theo_symlink_o_muc_co_ban() {
        let tmp = std::env::temp_dir().join(format!("windagent-vm-host-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let ws = tmp.join("ws");
        let work = tmp.join("work");
        std::fs::create_dir_all(ws.join("src")).expect("mkdir");
        std::fs::create_dir_all(ws.join("target")).expect("mkdir");
        std::fs::write(ws.join("src/a.rs"), b"one").expect("write");
        std::fs::write(ws.join("target/junk"), b"x").expect("write");
        let (files, _) = mirror_tree(&ws, &work, false).expect("mirror");
        assert_eq!(files, 1);
        assert!(work.join("src/a.rs").is_file());
        assert!(!work.join("target").exists());
        // safe_relative_path chặn traversal và thư mục cấm.
        assert!(!safe_relative_path("../evil"));
        assert!(!safe_relative_path(".git/config"));
        assert!(!safe_relative_path("target/x"));
        assert!(safe_relative_path("src/a.rs"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn full_sync_after_n_execs_or_timeout() {
        let now = Instant::now();
        let cfg = SyncConfig {
            fast_path: true,
            full_every: 20,
            full_secs: 600,
        };
        let fresh = SyncState {
            host_rev: 3,
            execs: 0,
            last_full: now,
            force_full: false,
        };
        assert_eq!(
            decide_sync(&fresh, now, &cfg, false, false),
            SyncDecision::Fast
        );
        // Đủ N exec kể từ lần toàn phần gần nhất → Full.
        let aged = SyncState { execs: 20, ..fresh };
        assert_eq!(
            decide_sync(&aged, now, &cfg, false, false),
            SyncDecision::Full
        );
        // Quá thời hạn kể từ lần toàn phần gần nhất → Full.
        assert_eq!(
            decide_sync(&fresh, now + Duration::from_secs(601), &cfg, false, false),
            SyncDecision::Full
        );
        // Exec trước timeout/hủy/bị từ chối → Full.
        assert_eq!(
            decide_sync(&fresh, now, &cfg, true, false),
            SyncDecision::Full
        );
        // Còn xung đột manifest → Full.
        assert_eq!(
            decide_sync(&fresh, now, &cfg, false, true),
            SyncDecision::Full
        );
        // Tắt fast path qua cấu hình → luôn Full như trước.
        let off = SyncConfig {
            fast_path: false,
            ..cfg
        };
        assert_eq!(
            decide_sync(&fresh, now, &off, false, false),
            SyncDecision::Full
        );
    }

    #[test]
    fn dirty_host_revision_pushes_before_exec() {
        let state = SyncState {
            host_rev: 7,
            execs: 1,
            last_full: Instant::now(),
            force_full: false,
        };
        assert!(
            !needs_push(&state, 7, SyncDecision::Fast),
            "host không đổi → không đẩy"
        );
        assert!(
            needs_push(&state, 8, SyncDecision::Fast),
            "revision lệch mốc đã khớp → phải đẩy trước exec"
        );
        assert!(
            needs_push(&state, 7, SyncDecision::Full),
            "quyết định toàn phần luôn đẩy"
        );
    }

    #[tokio::test]
    async fn fast_path_skips_sync_when_guest_unchanged() {
        // Guest không đổi gì (scan complete rỗng): không changeset, không
        // ghi đè workspace dù work\ còn thay đổi chưa được liệt kê — đó là
        // việc của lần đồng bộ toàn phần kế tiếp.
        let tmp = tempfile::tempdir().expect("tmp");
        let ws = tmp.path().join("ws");
        std::fs::create_dir(&ws).expect("mkdir");
        let service = VmService::new(VmRoot::new(tmp.path().to_owned()));
        let paths = service.manager.paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        let work = paths.work_dir();
        std::fs::write(ws.join("a.txt"), "old").expect("write");
        service.manager.stage_manifest("s1", &ws).expect("stage");
        let workspace = open_test_workspace(&ws, &tmp.path().join("profile"));
        std::fs::write(work.join("a.txt"), "guest-unlisted").expect("write guest");

        let decision = decide_sync(
            &SyncState {
                host_rev: workspace.revision(),
                execs: 0,
                last_full: Instant::now(),
                force_full: false,
            },
            Instant::now(),
            &SyncConfig {
                fast_path: true,
                full_every: 20,
                full_secs: 600,
            },
            false,
            false,
        );
        assert_eq!(decision, SyncDecision::Fast);

        let empty = windagent_vm::manifest::GuestChanges {
            changed: Vec::new(),
            deleted: Vec::new(),
            complete: true,
        };
        let report = service
            .import_locked_paths("s1", &workspace, None, &empty)
            .await
            .expect("import paths");
        assert_eq!((report.copied, report.deleted), (0, 0));
        assert!(report.sync_note().is_none(), "không đổi gì thì không note");
        assert_eq!(
            std::fs::read(ws.join("a.txt")).expect("read"),
            b"old",
            "đường nhanh không được nhập thay đổi không liệt kê"
        );
        assert!(workspace.changesets().is_empty(), "không tạo changeset");
    }

    #[tokio::test]
    async fn import_locked_paths_imports_only_scanned_paths() {
        let tmp = tempfile::tempdir().expect("tmp");
        let ws = tmp.path().join("ws");
        std::fs::create_dir(&ws).expect("mkdir");
        let service = VmService::new(VmRoot::new(tmp.path().to_owned()));
        let paths = service.manager.paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        let work = paths.work_dir();
        for name in ["listed.txt", "unlisted.txt"] {
            std::fs::write(ws.join(name), "old").expect("write");
            std::fs::write(work.join(name), "old").expect("write work");
        }
        service.manager.stage_manifest("s1", &ws).expect("stage");
        let workspace = open_test_workspace(&ws, &tmp.path().join("profile"));
        std::fs::write(work.join("listed.txt"), "guest-listed").expect("write guest");
        std::fs::write(work.join("unlisted.txt"), "guest-unlisted").expect("write guest");

        let changes = windagent_vm::manifest::GuestChanges {
            changed: vec!["listed.txt".to_string()],
            deleted: Vec::new(),
            complete: true,
        };
        let report = service
            .import_locked_paths("s1", &workspace, None, &changes)
            .await
            .expect("import paths");
        assert_eq!((report.copied, report.deleted), (1, 0));
        assert_eq!(
            std::fs::read(ws.join("listed.txt")).expect("read"),
            b"guest-listed"
        );
        assert_eq!(
            std::fs::read(ws.join("unlisted.txt")).expect("read"),
            b"old",
            "tệp guest đổi nhưng không được scan liệt kê thì chưa nhập"
        );
    }

    fn open_test_workspace(ws: &Path, profile_dir: &Path) -> Arc<windagent_workspace::Workspace> {
        let profile = windagent_store::ProfileRoot::new(profile_dir.to_path_buf());
        let audit = Arc::new(windagent_store::AuditLog::open(profile.clone()).expect("audit"));
        windagent_workspace::WorkspaceRegistry::with_audit(profile, audit)
            .open(ws)
            .expect("open workspace")
    }

    #[tokio::test]
    async fn import_tao_changeset_khong_chay_git_tren_work() {
        // M1 + C1: import tạo ChangeSet qua Workspace::commit (review/undo
        // được), .git/config độc hại trong work\ không bao giờ được thực thi.
        let tmp = std::env::temp_dir().join(format!(
            "windagent-vm-import-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let ws = tmp.join("ws");
        let manager = VmManager::new(VmRoot::new(tmp.clone()));
        let paths = manager.paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        let work = paths.work_dir();
        std::fs::create_dir_all(ws.join("src")).expect("mkdir");
        std::fs::write(ws.join("src/a.rs"), b"v1").expect("write");
        let workspace = open_test_workspace(&ws, &tmp.join("profile"));
        mirror_tree(&ws, &work, true).expect("mirror");
        manager.stage_manifest("s1", &ws).expect("stage");

        std::thread::sleep(std::time::Duration::from_millis(5));
        std::fs::write(work.join("src/a.rs"), b"v2-guest").expect("write");
        let marker = tmp.join("pwned");
        std::fs::create_dir_all(work.join(".git")).expect("mkdir");
        std::fs::write(
            work.join(".git/config"),
            format!("[core]\n\tfsmonitor = touch {}\n", marker.display()),
        )
        .expect("write evil config");

        let plan = manager.import_plan("s1", &ws).expect("plan");
        let built = build_import_draft(
            &workspace,
            windagent_protocol::v3::SessionId::from("s1"),
            &work,
            &plan.to_copy,
            &plan.to_delete,
            plan.conflicts.clone(),
        )
        .expect("build draft");
        assert_eq!(built.copied, vec!["src/a.rs".to_string()]);
        assert!(built.conflicts.is_empty(), "{:?}", built.conflicts);
        let changeset = built.draft.build().expect("changeset");
        let committed = workspace.commit(changeset).await.expect("commit");
        assert!(
            workspace.changeset(&committed.id).is_some(),
            "changeset nhập phải xem lại/hoàn tác được"
        );
        assert!(
            !marker.exists(),
            "host đã thực thi lệnh từ .git/config của guest"
        );
        assert_eq!(
            std::fs::read(ws.join("src/a.rs")).expect("read"),
            b"v2-guest"
        );
        manager
            .mark_imported("s1", &built.copied, &built.deleted)
            .expect("mark imported");
        let plan2 = manager.import_plan("s1", &ws).expect("plan 2");
        assert!(plan2.to_copy.is_empty() && plan2.to_delete.is_empty());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn import_ba_chieu_khong_de_len_thay_doi_host() {
        // R2-1 qua draft: (a) host+guest cùng sửa khác nhau → xung đột, giữ bản
        // host; (b) guest xóa, host đã sửa → xung đột, không xóa bản host.
        // Draft không có op nào cho hai đường này.
        let tmp = std::env::temp_dir().join(format!(
            "windagent-vm-import3-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let ws = tmp.join("ws");
        let manager = VmManager::new(VmRoot::new(tmp.clone()));
        let paths = manager.paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        let work = paths.work_dir();
        std::fs::create_dir_all(&ws).expect("mkdir");
        std::fs::write(ws.join("both.rs"), b"v1").expect("write");
        std::fs::write(ws.join("gone.rs"), b"v1").expect("write");
        let workspace = open_test_workspace(&ws, &tmp.join("profile"));
        mirror_tree(&ws, &work, true).expect("mirror");
        manager.stage_manifest("s1", &ws).expect("stage");

        std::thread::sleep(std::time::Duration::from_millis(5));
        std::fs::write(ws.join("both.rs"), b"host").expect("write");
        std::fs::write(work.join("both.rs"), b"guest").expect("write");
        std::fs::remove_file(work.join("gone.rs")).expect("guest xóa");
        std::fs::write(ws.join("gone.rs"), b"host-edited").expect("write");

        let plan = manager.import_plan("s1", &ws).expect("plan");
        let built = build_import_draft(
            &workspace,
            windagent_protocol::v3::SessionId::from("s1"),
            &work,
            &plan.to_copy,
            &plan.to_delete,
            plan.conflicts.clone(),
        )
        .expect("build draft");
        assert!(built.copied.is_empty() && built.deleted.is_empty());
        assert_eq!(
            built.conflicts,
            vec!["both.rs".to_string(), "gone.rs".to_string()]
        );
        assert_eq!(std::fs::read(ws.join("both.rs")).expect("read"), b"host");
        assert_eq!(
            std::fs::read(ws.join("gone.rs")).expect("read"),
            b"host-edited"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn lease_cu_duoc_thu_hoi_khi_thay_the_va_cleanup() {
        // M4: gắn lại phiên (lease mới) phải thu hồi token cũ; cleanup gỡ nốt
        // lease đang giữ. active_runs của loopback phản ánh đúng số token sống.
        use windagent_gateway::{
            Gateway, GatewayConfig, LoopbackGateway, MemoryCredentials, NoopUsageSink,
        };
        let tmp = std::env::temp_dir().join(format!(
            "windagent-vm-lease-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).expect("mkdir");
        let gateway = Arc::new(
            Gateway::new(
                GatewayConfig::new(
                    tmp.join("models.user.json"),
                    windagent_protocol::Profile::Dev,
                ),
                Arc::new(MemoryCredentials::new()),
                Arc::new(NoopUsageSink),
            )
            .expect("gateway"),
        );
        let loopback = LoopbackGateway::new(gateway);
        let service = VmService::new(VmRoot::new(tmp.join("vmroot")));
        let run = || LoopbackRun {
            session_id: windagent_protocol::v3::SessionId::from("s1"),
            turn_id: windagent_protocol::v3::TurnId::from("vm-gateway-s1"),
            model: windagent_protocol::v3::ModelRef::auto(),
            cancel: CancellationToken::new(),
        };
        let lease1 = loopback.acquire(run()).await.expect("lease 1");
        service.store_lease("s1", lease1).await;
        assert_eq!(loopback.active_runs(), 1);
        let lease2 = loopback.acquire(run()).await.expect("lease 2");
        service.store_lease("s1", lease2).await;
        assert_eq!(
            loopback.active_runs(),
            1,
            "lease cũ phải bị thu hồi khi thay"
        );
        service.cleanup_session("s1").await;
        assert_eq!(loopback.active_runs(), 0);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn delete_session_vm_xoa_thu_muc_vm_khi_phien_bi_xoa() {
        // G6 rò rỉ VM: xóa phiên phải kill + gỡ thư mục máy ảo (gồm scratch)
        // và dọn map theo phiên. Không cần WHP: bản ghi vm.json giả, không có
        // saved-vm.json thì `kill` trong `delete` lỗi và bị bỏ qua, thư mục
        // vẫn bị gỡ.
        let tmp = std::env::temp_dir().join(format!(
            "windagent-vm-session-delete-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let root = VmRoot::new(tmp.join("data"));
        let service = VmService::new(root.clone());
        let sid = "g6del1";
        let paths = root.session_paths(sid).expect("paths");
        paths.create_dirs().expect("mkdir");
        let record = windagent_vm::VmSessionRecord {
            session_id: sid.to_string(),
            spec: VmSpec::default(),
            network_desc: String::new(),
            shares: Vec::new(),
            share_specs: Vec::new(),
            scratch_resized: false,
        };
        std::fs::write(
            paths.vm_json(),
            serde_json::to_vec_pretty(&record).expect("serialize record"),
        )
        .expect("write vm.json");
        std::fs::write(paths.scratch_img(), b"fake-scratch").expect("write scratch");
        std::fs::write(paths.work_dir().join("a.txt"), b"x").expect("write work");
        assert!(
            service.manager().record(sid).expect("record").is_some(),
            "bản ghi giả phải được nhận diện trước khi xóa"
        );
        service
            .notices
            .lock()
            .await
            .insert(sid.to_string(), "notice".to_string());
        let _lock = service.vm_lock(sid).await;
        assert!(service.exec_locks.lock().await.contains_key(sid));

        service.delete_session_vm(sid).await;

        assert!(!paths.dir().exists(), "thư mục VM của phiên phải bị xóa");
        assert!(!service.notices.lock().await.contains_key(sid));
        assert!(!service.exec_locks.lock().await.contains_key(sid));
        // Không còn bản ghi: gọi lại là no-op, không lỗi.
        service.delete_session_vm(sid).await;
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
