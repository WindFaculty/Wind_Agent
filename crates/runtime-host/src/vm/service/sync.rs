use super::*;

/// Số mục tối đa của nhật ký đồng bộ mỗi phiên.
pub(super) const SYNC_LOG_CAP: usize = 500;

/// Vòng đệm nhật ký đồng bộ theo phiên (mới nhất ở cuối, đọc ra mới trước).
#[derive(Default)]
pub(super) struct SyncLog {
    by_session: std::sync::Mutex<HashMap<String, VecDeque<VmSyncEntry>>>,
}

impl SyncLog {
    pub(super) fn push(&self, session_id: &str, entry: VmSyncEntry) {
        let mut map = self.by_session.lock().expect("sync log poisoned");
        let ring = map.entry(session_id.to_string()).or_default();
        if ring.len() >= SYNC_LOG_CAP {
            ring.pop_front();
        }
        ring.push_back(entry);
    }

    pub(super) fn entries(&self, session_id: &str, limit: usize) -> Vec<VmSyncEntry> {
        let map = self.by_session.lock().expect("sync log poisoned");
        let Some(ring) = map.get(session_id) else {
            return Vec::new();
        };
        ring.iter().rev().take(limit).cloned().collect()
    }

    pub(super) fn clear(&self, session_id: &str) {
        self.by_session
            .lock()
            .expect("sync log poisoned")
            .remove(session_id);
    }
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
    pub(super) fn from_env() -> Self {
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
    pub(super) fn fresh() -> Self {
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
pub(super) fn decide_sync(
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
pub(super) fn needs_push(state: &SyncState, host_revision: u64, decision: SyncDecision) -> bool {
    decision == SyncDecision::Full || state.host_rev != host_revision
}

/// Kết quả một lần đồng bộ để ghi nhật ký.
#[derive(Default)]
pub(super) struct SyncOutcome {
    pub(super) files_changed: u64,
    pub(super) files_deleted: u64,
    pub(super) conflicts: Vec<String>,
}

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

pub(super) fn duration_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Hợp nhất ba chiều host→`work\` rồi đẩy xuống guest, kèm xóa tường minh
/// trong guest các tệp merge báo đã xóa khỏi `work\` (R2-3: chiều lên guest
/// không dùng `--delete` toàn cục nên tệp do job nền tạo ra được giữ).
/// Gọi khi đang cầm khóa VM của phiên.
pub(super) fn merge_and_push_sync(
    manager: &VmManager,
    session_id: &str,
    workspace_root: &Path,
) -> Result<SyncOutcome, String> {
    let report = manager
        .merge_host_into_work(session_id, workspace_root)
        .map_err(|e| e.to_string())?;
    let outcome = SyncOutcome {
        files_changed: report.copied_to_work.len() as u64,
        files_deleted: report.deleted_from_work.len() as u64,
        conflicts: report.conflicts.clone(),
    };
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
    Ok(outcome)
}

/// Đồng bộ guest → `work\` rồi đếm đúng những gì CHÍNH lần đồng bộ này đổi
/// trong `work\` (chênh lệch hai ảnh chụp trước/sau), không phải tổng thay
/// đổi đang chờ nhập — nên exec không đổi gì ghi 0. Xung đột chỉ phát sinh khi
/// hợp nhất/nhập nên chiều này không ghi xung đột.
pub(super) fn sync_guest_to_work_with_counts(
    manager: &VmManager,
    session_id: &str,
) -> Result<SyncOutcome, String> {
    let before = manager
        .work_tree_sig(session_id, None)
        .map_err(|e| e.to_string())?;
    let sync = manager
        .sync_guest_to_work(session_id)
        .map_err(|e| format!("sync_guest_to_work: {e}"))?;
    if sync.exit_code != Some(0) {
        return Err(format!(
            "sync_guest_to_work: mã thoát {:?}, hết hạn {}, bị hủy {}, bị từ chối {}: {}",
            sync.exit_code,
            sync.timed_out,
            sync.cancelled,
            sync.rejected,
            String::from_utf8_lossy(&sync.stderr)
        ));
    }
    let after = manager
        .work_tree_sig(session_id, Some(&before))
        .map_err(|e| e.to_string())?;
    let mut files_changed = 0u64;
    let mut files_deleted = 0u64;
    for change in windagent_vm::manifest::diff_trees(&before, &after) {
        match change.kind {
            WorkChangeKind::Deleted => files_deleted += 1,
            WorkChangeKind::Added | WorkChangeKind::Modified => files_changed += 1,
        }
    }
    Ok(SyncOutcome {
        files_changed,
        files_deleted,
        conflicts: Vec::new(),
    })
}

impl VmService {
    pub(super) async fn sync_state_snapshot(&self, session_id: &str) -> SyncState {
        self.sync_states
            .lock()
            .await
            .get(session_id)
            .copied()
            .unwrap_or_else(SyncState::fresh)
    }

    pub(super) async fn store_sync_state(&self, session_id: &str, state: SyncState) {
        self.sync_states
            .lock()
            .await
            .insert(session_id.to_string(), state);
    }

    pub(super) fn next_scan_id(&self) -> String {
        format!(
            "scan{}-{}",
            std::process::id(),
            self.scan_seq.fetch_add(1, Ordering::Relaxed)
        )
    }

    /// Đồng bộ đầu lượt: hợp nhất ba chiều host↔`work\` theo manifest (H1 —
    /// thay đổi tạo trong VM ở lượt trước không bị bản host cũ đè), rồi
    /// đồng bộ `work\` → `/tmp/work` trong guest.
    pub async fn sync_turn_start(&self, state: &Machines, actor: &dyn SessionVmView) {
        if !actor.vm_has_exec() {
            return;
        }
        let Some(ws_root) = workspace_root_of(state, actor) else {
            return;
        };
        let sid = actor.vm_session_id_str();
        let lock = self.vm_lock(&sid).await;
        let _guard = lock.lock().await;
        let result = if self.guestd_connected(&sid) {
            self.sync_host_to_vm_guestd(&sid, &ws_root, VmSyncTrigger::TurnStart)
                .await
        } else {
            self.sync_host_to_vm(&sid, &ws_root, VmSyncTrigger::TurnStart)
                .await
        };
        match result {
            Ok(()) => {
                // Đầu lượt luôn toàn phần: mốc khớp theo revision hiện tại
                // và đếm lại exec từ đây (fast path chỉ nằm giữa các lượt).
                let host_rev = state.host_workspace_revision(&actor.vm_workspace_id());
                let mut sync = self.sync_state_snapshot(&sid).await;
                if let Some(rev) = host_rev {
                    sync.host_rev = rev;
                }
                sync.execs = 0;
                sync.last_full = Instant::now();
                sync.force_full = false;
                self.store_sync_state(&sid, sync).await;
            }
            Err(e) => {
                eprintln!("windagent-runtime-host: đồng bộ đầu lượt vào VM lỗi: {e}");
                let mut sync = self.sync_state_snapshot(&sid).await;
                sync.force_full = true;
                self.store_sync_state(&sid, sync).await;
            }
        }
    }

    /// Đồng bộ cuối lượt: `/tmp/work` → `work\` để host có diff mới nhất
    /// cho `vm/status`/`vm/import`.
    pub async fn sync_turn_end(&self, _state: &Machines, actor: &dyn SessionVmView) {
        if !actor.vm_has_exec() {
            return;
        }
        let sid = actor.vm_session_id_str();
        let lock = self.vm_lock(&sid).await;
        let _guard = lock.lock().await;
        let result = if self.guestd_connected(&sid) {
            self.sync_vm_to_work_guestd(&sid, VmSyncTrigger::TurnEnd)
                .await
        } else {
            self.sync_vm_to_work(&sid, VmSyncTrigger::TurnEnd).await
        };
        match result {
            // Cuối lượt luôn toàn phần (guest → work): đếm exec lại từ đầu;
            // host_rev giữ nguyên vì revision chưa đổi (chưa import).
            Ok(()) => {
                let mut sync = self.sync_state_snapshot(&sid).await;
                sync.execs = 0;
                sync.last_full = Instant::now();
                sync.force_full = false;
                self.store_sync_state(&sid, sync).await;
            }
            Err(e) => {
                eprintln!("windagent-runtime-host: đồng bộ cuối lượt từ VM lỗi: {e}");
                let mut sync = self.sync_state_snapshot(&sid).await;
                sync.force_full = true;
                self.store_sync_state(&sid, sync).await;
            }
        }
    }

    /// Đồng bộ trước mỗi exec (H2): hợp nhất host→work theo manifest rồi
    /// đẩy xuống guest để lệnh trong VM thấy các sửa đổi bằng công cụ tệp.
    pub(super) async fn sync_before_exec(
        &self,
        session_id: &str,
        workspace_root: &Path,
    ) -> Result<(), String> {
        if self.guestd_connected(session_id) {
            self.sync_host_to_vm_guestd(session_id, workspace_root, VmSyncTrigger::Exec)
                .await
        } else {
            self.sync_host_to_vm(session_id, workspace_root, VmSyncTrigger::Exec)
                .await
        }
    }

    /// Đồng bộ sau mỗi exec (H2): guest → `work\` để host nhìn thấy thay đổi
    /// mới nhất ngay trong cùng lượt (vm/status, import, lượt kế tiếp).
    pub(super) async fn sync_after_exec(&self, session_id: &str) -> Result<(), String> {
        if self.guestd_connected(session_id) {
            self.sync_vm_to_work_guestd(session_id, VmSyncTrigger::Exec)
                .await
        } else {
            self.sync_vm_to_work(session_id, VmSyncTrigger::Exec).await
        }
    }

    /// Hợp nhất host→work→guest và ghi nhật ký đồng bộ (kể cả khi lỗi).
    pub(super) async fn sync_host_to_vm(
        &self,
        session_id: &str,
        workspace_root: &Path,
        trigger: VmSyncTrigger,
    ) -> Result<(), String> {
        let started = Instant::now();
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let ws_root = workspace_root.to_path_buf();
        let result: Result<SyncOutcome, String> = match tokio::task::spawn_blocking(move || {
            merge_and_push_sync(&manager, &sid, &ws_root)
        })
        .await
        {
            Ok(inner) => inner,
            Err(e) => Err(format!("tác vụ đồng bộ vào VM bị hủy: {e}")),
        };
        match &result {
            Ok(outcome) => self.record_sync(
                session_id,
                VmSyncDirection::HostToVm,
                trigger,
                outcome.files_changed,
                outcome.files_deleted,
                outcome.conflicts.clone(),
                started.elapsed(),
                None,
            ),
            Err(error) => self.record_sync(
                session_id,
                VmSyncDirection::HostToVm,
                trigger,
                0,
                0,
                Vec::new(),
                started.elapsed(),
                Some(error.clone()),
            ),
        }
        result.map(|_| ())
    }

    /// Đồng bộ guest→`work\` và ghi nhật ký đồng bộ (kể cả khi lỗi).
    pub(super) async fn sync_vm_to_work(
        &self,
        session_id: &str,
        trigger: VmSyncTrigger,
    ) -> Result<(), String> {
        let started = Instant::now();
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let result: Result<SyncOutcome, String> = match tokio::task::spawn_blocking(move || {
            sync_guest_to_work_with_counts(&manager, &sid)
        })
        .await
        {
            Ok(inner) => inner,
            Err(e) => Err(format!("tác vụ đồng bộ từ VM bị hủy: {e}")),
        };
        match &result {
            Ok(outcome) => self.record_sync(
                session_id,
                VmSyncDirection::VmToWork,
                trigger,
                outcome.files_changed,
                outcome.files_deleted,
                outcome.conflicts.clone(),
                started.elapsed(),
                None,
            ),
            Err(error) => self.record_sync(
                session_id,
                VmSyncDirection::VmToWork,
                trigger,
                0,
                0,
                Vec::new(),
                started.elapsed(),
                Some(error.clone()),
            ),
        }
        result.map(|_| ())
    }

    /// Ghi một mục nhật ký đồng bộ cho phiên.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn record_sync(
        &self,
        session_id: &str,
        direction: VmSyncDirection,
        trigger: VmSyncTrigger,
        files_changed: u64,
        files_deleted: u64,
        conflicts: Vec<String>,
        duration: Duration,
        error: Option<String>,
    ) {
        let entry = VmSyncEntry {
            at_ms: SafeU64::saturating(now_ms()),
            direction,
            trigger,
            files_changed: SafeU64::saturating(files_changed),
            files_deleted: SafeU64::saturating(files_deleted),
            conflicts,
            duration_ms: SafeU64::saturating(duration_ms(duration)),
            error,
        };
        let _ = self.sync_tx.send((session_id.to_string(), entry.clone()));
        self.sync_logs.push(session_id, entry);
    }

    /// Nhật ký đồng bộ của phiên, mới trước; `limit` được kẹp về 1..=500.
    #[must_use]
    pub fn sync_log(&self, session_id: &str, limit: u64) -> Vec<VmSyncEntry> {
        let capped = usize::try_from(limit.clamp(1, SYNC_LOG_CAP as u64)).unwrap_or(100);
        self.sync_logs.entries(session_id, capped)
    }
}
