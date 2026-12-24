use super::*;

pub(super) fn cleanup_finished_script(older_than_secs: u64) -> String {
    format!(
        "set -eu
removed=0
now=$(date +%s)
for d in /agents/*; do
  [ -d \"$d\" ] || continue
  sid=${{d##*/}}
  case \"$sid\" in *[!A-Za-z0-9_-]*|\"\") continue;; esac
  cg=/sys/fs/cgroup/windagent/$sid
  active=0
  if [ -r \"$cg/cgroup.procs\" ]; then
    if [ -s \"$cg/cgroup.procs\" ]; then active=1; fi
  elif [ -s \"$d/pids\" ]; then
    while IFS= read -r p; do
      [ -n \"$p\" ] || continue
      if kill -0 \"$p\" 2>/dev/null; then active=1; fi
    done < \"$d/pids\"
  fi
  [ \"$active\" -eq 0 ] || continue
  mtime=$(stat -c %Y \"$d\" 2>/dev/null || echo \"$now\")
  age=$((now - mtime))
  if [ \"$age\" -ge {older_than_secs} ]; then
    rm -rf \"$d\"
    rmdir \"$cg\" 2>/dev/null || true
    removed=$((removed + 1))
  fi
done
printf '%s\\n' \"$removed\"
"
    )
}

pub(super) fn cleanup_selected_sessions_script(session_ids: &[String]) -> Result<String, String> {
    let mut quoted = Vec::with_capacity(session_ids.len());
    for sid in session_ids {
        validate_session_id(sid)?;
        quoted.push(shell_quote(sid));
    }
    let list = quoted.join(" ");
    Ok(format!(
        "set -eu
removed=0
for sid in {list}; do
  d=/agents/$sid
  [ -d \"$d\" ] || continue
  cg=/sys/fs/cgroup/windagent/$sid
  active=0
  if [ -r \"$cg/cgroup.procs\" ]; then
    if [ -s \"$cg/cgroup.procs\" ]; then active=1; fi
  elif [ -s \"$d/pids\" ]; then
    while IFS= read -r p; do
      [ -n \"$p\" ] || continue
      if kill -0 \"$p\" 2>/dev/null; then active=1; fi
    done < \"$d/pids\"
  fi
  [ \"$active\" -eq 0 ] || continue
  rm -rf \"$d\"
  rmdir \"$cg\" 2>/dev/null || true
  removed=$((removed + 1))
done
printf '%s\\n' \"$removed\"
"
    ))
}

pub(super) fn parse_session_mtimes(text: &str) -> HashMap<String, i64> {
    let mut map = HashMap::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(secs_str) = parts.next() else {
            continue;
        };
        let Some(path) = parts.next() else {
            continue;
        };
        let Ok(secs) = secs_str.parse::<i64>() else {
            continue;
        };
        let Some(sid) = path.strip_prefix("/agents/") else {
            continue;
        };
        if !sid.is_empty() && !sid.contains('/') && valid_session_id(sid) {
            map.insert(sid.to_string(), secs.saturating_mul(1000));
        }
    }
    map
}

/// Trạng thái ChangeSet của một phiên để quyết định giữ hay dọn `/agents/<sid>` (Q-G7-18).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionChangeSetState {
    /// Phiên không sinh ChangeSet nào.
    None,
    /// Còn ít nhất một ChangeSet chờ duyệt (`unreviewed`, `partial`, `conflict`):
    /// KHÔNG BAO GIỜ được xóa thư mục phiên.
    PendingReview,
    /// Mọi ChangeSet đã được áp dụng (`kept`) hoặc bỏ (`reverted`) tại mốc `settled_at_ms`.
    Settled { settled_at_ms: i64 },
}

/// Thông tin một ứng viên `/agents/<sid>` cho lượt quét dọn Q-G7-18.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupCandidate {
    pub session_id: String,
    /// `true` nếu phiên đang chạy (proxy đang mở hoặc có lượt chạy).
    pub running: bool,
    /// Mốc thời gian phiên kết thúc/cập nhật cuối (epoch ms).
    pub finished_at_ms: Option<i64>,
    pub changeset: SessionChangeSetState,
    /// Dung lượng chiếm bởi `/agents/<sid>` (byte).
    pub used_bytes: u64,
}

/// Kế hoạch dọn một lượt quét Q-G7-18.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CleanupPlan {
    pub to_remove: Vec<String>,
    pub early_low_disk: bool,
}

/// Chọn các `/agents/<sid>` đủ điều kiện xóa theo Q-G7-18:
/// - Không bao giờ xóa phiên đang chạy (`running == true`) hoặc có ChangeSet còn chờ duyệt.
/// - Mức thường (đĩa trống ≥ 20%): chỉ xóa phiên đã kết thúc và quá 7 ngày sau khi
///   ChangeSet được áp dụng/bỏ (hoặc sau khi phiên kết thúc nếu không có ChangeSet).
/// - Mức thiếu đĩa (đĩa trống < 20%): dọn thêm các phiên đủ điều kiện cũ nhất trước
///   cho tới khi dung lượng trống ước tính ≥ 20% (hoặc hết ứng viên hợp lệ).
#[must_use]
pub fn plan_session_cleanup(
    candidates: &[CleanupCandidate],
    disk_total_bytes: u64,
    disk_free_bytes: u64,
    now_ms: i64,
) -> CleanupPlan {
    let retention_ms = i64::try_from(AGENT_VM_RETENTION_AFTER_SETTLED_SECS.saturating_mul(1000))
        .unwrap_or(i64::MAX);
    let mut to_remove = Vec::new();
    let mut early_pool: Vec<(i64, u64, &str)> = Vec::new();
    let mut projected_free = disk_free_bytes;

    for candidate in candidates {
        if candidate.running || !valid_session_id(&candidate.session_id) {
            continue;
        }
        let reference_ms = match candidate.changeset {
            SessionChangeSetState::PendingReview => continue,
            SessionChangeSetState::Settled { settled_at_ms } => candidate
                .finished_at_ms
                .map_or(settled_at_ms, |finished| finished.max(settled_at_ms)),
            SessionChangeSetState::None => match candidate.finished_at_ms {
                Some(finished) => finished,
                None => continue,
            },
        };
        if now_ms.saturating_sub(reference_ms) >= retention_ms {
            to_remove.push(candidate.session_id.clone());
            projected_free = projected_free.saturating_add(candidate.used_bytes);
        } else {
            early_pool.push((
                reference_ms,
                candidate.used_bytes,
                candidate.session_id.as_str(),
            ));
        }
    }

    let mut early_low_disk = false;
    if disk_total_bytes > 0
        && projected_free.saturating_mul(100)
            < disk_total_bytes.saturating_mul(AGENT_VM_CLEANUP_LOW_DISK_FREE_PERCENT)
    {
        early_low_disk = true;
        // Ưu tiên dọn phiên cũ nhất trước; cùng mốc thì dọn phiên chiếm nhiều chỗ hơn.
        early_pool.sort_by(|left, right| {
            left.0
                .cmp(&right.0)
                .then_with(|| right.1.cmp(&left.1))
                .then_with(|| left.2.cmp(right.2))
        });
        for (_, used_bytes, sid) in early_pool {
            to_remove.push(sid.to_string());
            projected_free = projected_free.saturating_add(used_bytes);
            if projected_free.saturating_mul(100)
                >= disk_total_bytes.saturating_mul(AGENT_VM_CLEANUP_LOW_DISK_FREE_PERCENT)
            {
                break;
            }
        }
    }

    CleanupPlan {
        to_remove,
        early_low_disk,
    }
}

/// Giao diện kiểm thử cho lượt dọn định kỳ với đồng hồ giả (Q-G7-18).
pub trait CleanupBackend: Send + Sync {
    fn is_vm_running(&self, vm: &str) -> futures_util::future::BoxFuture<'_, Result<bool, String>>;
    fn collect_state(
        &self,
        vm: &str,
    ) -> futures_util::future::BoxFuture<
        '_,
        Result<(AgentVmDiskUsage, Vec<CleanupCandidate>), String>,
    >;
    fn cleanup_sessions<'a>(
        &'a self,
        vm: &'a str,
        session_ids: &'a [String],
    ) -> futures_util::future::BoxFuture<'a, Result<u64, String>>;
}

/// Chạy một lượt quét dọn định kỳ Q-G7-18 bằng đồng hồ tiêm vào (`Clock`).
/// Không bao giờ khởi động AgentVm nếu máy ảo chưa chạy.
pub async fn run_scheduled_cleanup_pass(
    clock: &dyn CleanupClock,
    backend: &dyn CleanupBackend,
    vm: &str,
) -> Result<u64, String> {
    if !backend.is_vm_running(vm).await? {
        return Ok(0);
    }
    let (disk, candidates) = backend.collect_state(vm).await?;
    let plan = plan_session_cleanup(
        &candidates,
        disk.total_bytes,
        disk.free_bytes,
        clock.wall_ms(),
    );
    if plan.to_remove.is_empty() {
        return Ok(0);
    }
    backend.cleanup_sessions(vm, &plan.to_remove).await
}

/// Thực thi một lượt dọn Q-G7-18 trên `HostState` thật khi `AgentVm` đang chạy.
pub async fn run_host_cleanup_pass(
    state: &crate::vm::Machines,
    clock: &dyn CleanupClock,
) -> Result<u64, String> {
    let settings = state.cleanup_settings();
    let vm_name = crate::vm::session::VmSessionManager::default_vm_name(&settings);
    let agent_vm = state.cleanup_agent_vm();
    let status = agent_vm.status(&vm_name).await?;
    if status.state != VmState::Running {
        return Ok(0);
    }
    let disk = agent_vm.disk_usage(&vm_name).await?;
    if disk.sessions.is_empty() {
        return Ok(0);
    }
    let mtimes = agent_vm.session_mtimes(&vm_name).await.unwrap_or_default();
    let candidates = collect_host_cleanup_candidates(state, &disk, &mtimes).await;
    let plan = plan_session_cleanup(
        &candidates,
        disk.total_bytes,
        disk.free_bytes,
        clock.wall_ms(),
    );
    if plan.to_remove.is_empty() {
        return Ok(0);
    }
    let removed = agent_vm
        .cleanup_finished_sessions(&vm_name, &plan.to_remove)
        .await?;
    if removed > 0 {
        state.cleanup_log(
            "agent_vm_cleanup",
            serde_json::json!({
                "vm": vm_name,
                "removed": removed,
                "early_low_disk": plan.early_low_disk,
                "sessions": plan.to_remove,
            }),
        );
    }
    Ok(removed)
}

pub(super) async fn collect_host_cleanup_candidates(
    state: &dyn CleanupHost,
    disk: &AgentVmDiskUsage,
    mtimes: &HashMap<String, i64>,
) -> Vec<CleanupCandidate> {
    // 1. Gom trạng thái ChangeSet từ các workspace đang mở trong bộ nhớ.
    let mut mem_pending: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut mem_settled: HashMap<String, i64> = HashMap::new();
    for changeset in state.cleanup_open_changesets() {
        if changeset.pending {
            mem_pending.insert(changeset.session_id);
        } else {
            let ts = changeset.created_ms;
            mem_settled
                .entry(changeset.session_id)
                .and_modify(|cur| *cur = (*cur).max(ts))
                .or_insert(ts);
        }
    }

    // 2. Đọc SQLite index (nếu đã sẵn sàng) để lấy ChangeSet và mốc cập nhật phiên bền vững.
    let sids: Vec<String> = disk
        .sessions
        .iter()
        .map(|entry| entry.session_id.clone())
        .collect();
    let index_snapshot = state.cleanup_index_snapshot(sids).await;

    let mut candidates = Vec::with_capacity(disk.sessions.len());
    for entry in &disk.sessions {
        let sid = &entry.session_id;
        let session_id = windagent_protocol::v3::SessionId::from(sid.clone());
        let proxy_loaded = state.cleanup_proxy_loaded(&session_id).await;
        let active_host_turn = state.cleanup_host_turn_active(&session_id);
        let (idx_updated, idx_running) = index_snapshot
            .as_ref()
            .and_then(|snap| snap.sessions_info.get(sid).copied())
            .unwrap_or((0, false));
        let running = proxy_loaded || active_host_turn || idx_running;

        let is_pending = mem_pending.contains(sid)
            || index_snapshot
                .as_ref()
                .is_some_and(|snap| snap.pending.contains(sid));
        let settled_ts = match (
            mem_settled.get(sid).copied(),
            index_snapshot
                .as_ref()
                .and_then(|snap| snap.settled.get(sid).copied()),
        ) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let finished_at_ms = match (
            (idx_updated > 0).then_some(idx_updated),
            mtimes.get(sid).copied(),
        ) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let changeset = if is_pending {
            SessionChangeSetState::PendingReview
        } else if let Some(cs_created) = settled_ts {
            // `sessions.updated` được cập nhật khi `changeset/review` ghi sự kiện duyệt.
            let settled_at_ms = finished_at_ms.map_or(cs_created, |upd| upd.max(cs_created));
            SessionChangeSetState::Settled { settled_at_ms }
        } else {
            SessionChangeSetState::None
        };
        candidates.push(CleanupCandidate {
            session_id: sid.clone(),
            running,
            finished_at_ms,
            changeset,
            used_bytes: entry.used_bytes,
        });
    }
    candidates
}

pub(super) fn admission_refusal(
    disk_total: u64,
    disk_free: u64,
    mem_available_kib: Option<u64>,
) -> Option<String> {
    if disk_total == 0 {
        return Some(
            "Không đọc được dung lượng đĩa của máy ảo dùng chung để kiểm tra admission".to_string(),
        );
    }
    if disk_free.saturating_mul(100) < disk_total.saturating_mul(AGENT_ADMISSION_MIN_FREE_PERCENT) {
        let percent = disk_free as f64 * 100.0 / disk_total as f64;
        return Some(format!(
            "Không đủ chỗ trống trên máy ảo dùng chung để nạp phiên mới: đĩa còn {percent:.1}% trống ({} byte / {} byte), dưới ngưỡng {}%",
            disk_free, disk_total, AGENT_ADMISSION_MIN_FREE_PERCENT
        ));
    }
    match mem_available_kib {
        Some(available) if available >= AGENT_ADMISSION_MIN_MEM_AVAILABLE_KIB => None,
        Some(available) => Some(format!(
            "Không đủ RAM trống trên máy ảo dùng chung để nạp phiên mới: MemAvailable còn {} MiB, dưới ngưỡng {} MiB",
            available / 1024,
            AGENT_ADMISSION_MIN_MEM_AVAILABLE_KIB / 1024
        )),
        None => Some(
            "Không đọc được MemAvailable trong /proc/meminfo của máy ảo dùng chung để kiểm tra admission"
                .to_string(),
        ),
    }
}

pub(super) fn parse_df_bytes(text: &str) -> Option<(u64, u64)> {
    for line in text.lines().rev() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 4 {
            continue;
        }
        let Ok(total) = tokens[1].parse::<u64>() else {
            continue;
        };
        let Ok(free) = tokens[3].parse::<u64>() else {
            continue;
        };
        return Some((total, free));
    }
    None
}

pub(super) fn parse_du_bytes(text: &str) -> Vec<AgentVmSessionUsage> {
    let mut sessions = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let Some(index) = line.find(char::is_whitespace) else {
            continue;
        };
        let Ok(bytes) = line[..index].trim().parse::<u64>() else {
            continue;
        };
        let path = line[index..].trim();
        let Some(session_id) = path.strip_prefix("/agents/") else {
            continue;
        };
        if session_id.is_empty() || session_id.contains('/') || !valid_session_id(session_id) {
            continue;
        }
        sessions.push(AgentVmSessionUsage {
            session_id: session_id.to_string(),
            used_bytes: bytes,
        });
    }
    sessions
}

pub(super) fn parse_disk_usage_output(text: &str) -> Result<AgentVmDiskUsage, String> {
    let (df_part, du_part) = match text.split_once("@@DF") {
        Some((_, rest)) => match rest.split_once("@@DU") {
            Some((df, du)) => (df, du),
            None => (rest, ""),
        },
        None => (text, ""),
    };
    let (total_bytes, free_bytes) = parse_df_bytes(df_part)
        .ok_or_else(|| "Không đọc được dung lượng đĩa (df) trong máy ảo dùng chung".to_string())?;
    let mut sessions = parse_du_bytes(du_part);
    sessions.sort_by(|a, b| {
        b.used_bytes
            .cmp(&a.used_bytes)
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    Ok(AgentVmDiskUsage {
        total_bytes,
        free_bytes,
        sessions,
    })
}

pub(super) fn parse_meminfo_field(text: &str, field: &str) -> Option<u64> {
    let prefix = format!("{field}:");
    for line in text.lines() {
        let Some(rest) = line.trim_start().strip_prefix(&prefix) else {
            continue;
        };
        let mut parts = rest.split_whitespace();
        let value = parts.next()?.parse::<u64>().ok()?;
        return Some(value);
    }
    None
}

impl AgentVmService {
    /// Dọn thư mục phiên đã rảnh (không còn tiến trình trong cgroup) lâu hơn
    /// `older_than`; trả số phiên đã dọn.
    pub async fn cleanup_finished(&self, vm: &str, older_than: Duration) -> Result<u64, String> {
        validate_vm_name(vm)?;
        let lock = self.vm_lock(vm);
        let _guard = lock.lock().await;
        let seconds = older_than.as_secs();
        let script = cleanup_finished_script(seconds);
        let output = self
            .run_guest_command(vm, &script, Duration::from_secs(300))
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Dọn phiên cũ trong máy ảo dùng chung {vm} lỗi: {}",
                stderr_tail(&output.stderr)
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let removed = stdout
            .lines()
            .rev()
            .find_map(|line| line.trim().parse::<u64>().ok())
            .ok_or_else(|| {
                format!(
                    "Không đọc được số phiên đã dọn trong máy ảo dùng chung {vm}: {}",
                    stdout.trim()
                )
            })?;
        self.clear_disk_cache(vm);
        Ok(removed)
    }

    /// Dọn danh sách `/agents/<sid>` cụ thể đã được chính sách Q-G7-18 chọn.
    /// Script trong guest kiểm tra lại cgroup/pids trước khi xóa từng thư mục
    /// để không bao giờ xóa phiên đang chạy. Trả số thư mục thực sự đã xóa.
    pub async fn cleanup_finished_sessions(
        &self,
        vm: &str,
        session_ids: &[String],
    ) -> Result<u64, String> {
        validate_vm_name(vm)?;
        if session_ids.is_empty() {
            return Ok(0);
        }
        for sid in session_ids {
            validate_session_id(sid)?;
        }
        let lock = self.vm_lock(vm);
        let _guard = lock.lock().await;
        if !self.guestd.status(vm).connected {
            return Err(format!(
                "Daemon guest của máy ảo dùng chung {vm} chưa kết nối"
            ));
        }
        let script = cleanup_selected_sessions_script(session_ids)?;
        let output = self
            .run_guest_command(vm, &script, Duration::from_secs(300))
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Dọn thư mục phiên trong máy ảo dùng chung {vm} lỗi: {}",
                stderr_tail(&output.stderr)
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let removed = stdout
            .lines()
            .rev()
            .find_map(|line| line.trim().parse::<u64>().ok())
            .ok_or_else(|| {
                format!(
                    "Không đọc được số phiên đã dọn trong máy ảo dùng chung {vm}: {}",
                    stdout.trim()
                )
            })?;
        self.clear_disk_cache(vm);
        Ok(removed)
    }

    /// Đọc `mtime` (epoch ms) của từng thư mục `/agents/<sid>` trong guest để
    /// làm mốc thời gian dự phòng cho chính sách Q-G7-18 khi phiên đã xóa khỏi index.
    pub async fn session_mtimes(&self, vm: &str) -> Result<HashMap<String, i64>, String> {
        validate_vm_name(vm)?;
        if !self.guestd.status(vm).connected {
            return Ok(HashMap::new());
        }
        let output = self
            .run_guest_command(
                vm,
                "for d in /agents/*; do [ -d \"$d\" ] || continue; stat -c '%Y %n' \"$d\" 2>/dev/null || true; done",
                Duration::from_secs(30),
            )
            .await?;
        if output.exit_code != Some(0) {
            return Ok(HashMap::new());
        }
        Ok(parse_session_mtimes(&String::from_utf8_lossy(
            &output.stdout,
        )))
    }
}
