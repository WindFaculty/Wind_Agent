use super::*;

/// Đường dẫn hợp lệ cho `vm/diff`: dùng luật `safe_relative_path` hiện có và
/// chặn thêm đường dẫn tuyệt đối/ổ đĩa, đoạn rỗng hay `.`, mọi đoạn `.git`
/// (cả submodule) và `target`/`node_modules` ở gốc — không phân biệt hoa
/// thường vì NTFS mặc định không phân biệt.
pub(super) fn valid_diff_path(name: &str) -> bool {
    if name.is_empty()
        || Path::new(name).is_absolute()
        || name.starts_with('/')
        || name.contains(':')
        || !safe_relative_path(name)
    {
        return false;
    }
    name.split('/').enumerate().all(|(index, part)| {
        !part.is_empty()
            && part != "."
            && !part.eq_ignore_ascii_case(".git")
            && !(index == 0
                && (part.eq_ignore_ascii_case("target")
                    || part.eq_ignore_ascii_case("node_modules")))
    })
}

/// Gốc và mọi thư mục trung gian từ `root` tới tệp `rel` đều là thư mục thật
/// (không symlink/junction/reparse) — nếu không, đường dẫn có thể dẫn ra
/// ngoài gốc (`work\` do guest kiểm soát). Thành phần chưa tồn tại thì dừng:
/// phía đó coi như thiếu tệp.
pub(super) fn ancestors_are_plain_dirs(root: &Path, rel: &str) -> bool {
    let mut current = root.to_path_buf();
    let parts: Vec<&str> = rel.split('/').collect();
    let mut dirs = vec![current.clone()];
    for part in &parts[..parts.len().saturating_sub(1)] {
        current.push(part);
        dirs.push(current.clone());
    }
    for dir in dirs {
        match std::fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() && !is_reparse(&meta) => {}
            Ok(_) => return false,
            Err(_) => return true,
        }
    }
    true
}

/// Giới hạn đọc nội dung một phía khi dựng diff (1 MiB).
pub(super) const DIFF_MAX_BYTES: u64 = 1024 * 1024;

pub(super) enum DiffSide {
    Missing,
    TooLarge,
    Binary,
    Text(String),
}

pub(super) fn read_diff_side(path: &Path) -> Result<DiffSide, String> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(_) => return Ok(DiffSide::Missing),
    };
    if meta.file_type().is_symlink() || is_reparse(&meta) || !meta.is_file() {
        return Ok(DiffSide::Missing);
    }
    if meta.len() > DIFF_MAX_BYTES {
        return Ok(DiffSide::TooLarge);
    }
    let mut file = std::fs::File::open(path).map_err(|e| format!("mở tệp diff lỗi: {e}"))?;
    let mut bytes = Vec::new();
    file.by_ref()
        .take(DIFF_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("đọc tệp diff lỗi: {e}"))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > DIFF_MAX_BYTES {
        return Ok(DiffSide::TooLarge);
    }
    if bytes.contains(&0) {
        return Ok(DiffSide::Binary);
    }
    match String::from_utf8(bytes) {
        Ok(text) => Ok(DiffSide::Text(text)),
        Err(_) => Ok(DiffSide::Binary),
    }
}

pub(super) fn build_vm_diff(
    manager: &VmManager,
    session_id: &str,
    workspace_root: &Path,
    rel: &str,
) -> Result<VmDiffResult, String> {
    let paths = manager.paths(session_id).map_err(|e| e.to_string())?;
    let work_dir = paths.work_dir();
    let host_path = workspace_root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    let guest_path = work_dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    let host = if ancestors_are_plain_dirs(workspace_root, rel) {
        read_diff_side(&host_path)?
    } else {
        DiffSide::Missing
    };
    let guest = if ancestors_are_plain_dirs(&work_dir, rel) {
        read_diff_side(&guest_path)?
    } else {
        DiffSide::Missing
    };
    Ok(diff_result_from_sides(rel, host, guest))
}

pub(super) fn diff_result_from_sides(rel: &str, host: DiffSide, guest: DiffSide) -> VmDiffResult {
    if matches!(host, DiffSide::TooLarge) || matches!(guest, DiffSide::TooLarge) {
        return VmDiffResult {
            path: rel.to_string(),
            host_text: None,
            guest_text: None,
            binary: false,
            too_large: true,
        };
    }
    if matches!(host, DiffSide::Binary) || matches!(guest, DiffSide::Binary) {
        return VmDiffResult {
            path: rel.to_string(),
            host_text: None,
            guest_text: None,
            binary: true,
            too_large: false,
        };
    }
    let host_text = match host {
        DiffSide::Text(text) => Some(text),
        _ => None,
    };
    let guest_text = match guest {
        DiffSide::Text(text) => Some(text),
        _ => None,
    };
    VmDiffResult {
        path: rel.to_string(),
        host_text,
        guest_text,
        binary: false,
        too_large: false,
    }
}

pub(super) fn map_preset(p: windagent_protocol::v3::VmNetworkPreset) -> VmNetworkPreset {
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

impl VmService {
    /// Liệt kê thay đổi `work\` như một lần Import sẽ mang vào workspace, kèm
    /// xung đột — chạy khô `import_plan` + `build_import_draft`, không ghi gì
    /// và KHÔNG boot/đồng bộ máy ảo (đọc `work\` như lần đồng bộ gần nhất).
    pub async fn changes_preview(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
    ) -> Result<Vec<VmFileChange>, String> {
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let sid_typed = windagent_protocol::v3::SessionId::from(session_id);
        let ws_root = workspace.root().to_path_buf();
        let ws_clone = Arc::clone(workspace);
        tokio::task::spawn_blocking(move || -> Result<Vec<VmFileChange>, String> {
            let paths = manager.paths(&sid).map_err(|e| e.to_string())?;
            let work_dir = paths.work_dir();
            if !work_dir.is_dir() {
                return Ok(Vec::new());
            }
            let (plan, work_changes) = manager
                .import_plan_with_changes(&sid, &ws_root)
                .map_err(|e| e.to_string())?;
            let work_kinds: HashMap<String, WorkChangeKind> = work_changes
                .into_iter()
                .map(|change| (change.path, change.kind))
                .collect();
            let built = build_import_draft(
                &ws_clone,
                sid_typed,
                &work_dir,
                &plan.to_copy,
                &plan.to_delete,
                plan.conflicts,
            )?;
            let host_exists = |rel: &str| {
                ws_root
                    .join(rel.replace('/', std::path::MAIN_SEPARATOR_STR))
                    .symlink_metadata()
                    .map(|meta| {
                        meta.is_file() && !meta.file_type().is_symlink() && !is_reparse(&meta)
                    })
                    .unwrap_or(false)
            };
            let guest_size = |rel: &str| -> Option<u64> {
                let meta = std::fs::symlink_metadata(
                    work_dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)),
                )
                .ok()?;
                if meta.file_type().is_symlink() || is_reparse(&meta) || !meta.is_file() {
                    None
                } else {
                    Some(meta.len())
                }
            };
            let mut files: Vec<VmFileChange> = Vec::new();
            for rel in &built.copied {
                let change = if host_exists(rel) {
                    VmFileChangeKind::Modified
                } else {
                    VmFileChangeKind::Added
                };
                files.push(VmFileChange {
                    path: rel.clone(),
                    change,
                    conflict: false,
                    guest_size: guest_size(rel).map(SafeU64::saturating),
                });
            }
            for rel in &built.deleted {
                files.push(VmFileChange {
                    path: rel.clone(),
                    change: VmFileChangeKind::Deleted,
                    conflict: false,
                    guest_size: None,
                });
            }
            for rel in &built.conflicts {
                let change = match work_kinds.get(rel) {
                    Some(WorkChangeKind::Added) => VmFileChangeKind::Added,
                    Some(WorkChangeKind::Modified) => VmFileChangeKind::Modified,
                    Some(WorkChangeKind::Deleted) => VmFileChangeKind::Deleted,
                    None if guest_size(rel).is_some() => VmFileChangeKind::Modified,
                    None => VmFileChangeKind::Deleted,
                };
                files.push(VmFileChange {
                    path: rel.clone(),
                    change,
                    conflict: true,
                    guest_size: guest_size(rel).map(SafeU64::saturating),
                });
            }
            files.sort_by(|a, b| a.path.cmp(&b.path));
            Ok(files)
        })
        .await
        .map_err(|e| format!("tác vụ tính thay đổi VM bị hủy: {e}"))?
    }

    /// Nội dung hai phía cho một đường dẫn tương đối (workspace thật và
    /// `work\`) để UI dựng diff; không đi theo symlink/reparse, cắt ở 1 MiB
    /// hoặc báo nhị phân.
    pub async fn diff_files(
        &self,
        session_id: &str,
        workspace_root: &Path,
        path: &str,
    ) -> Result<VmDiffResult, ErrorCode> {
        if !valid_diff_path(path) {
            return Err(ErrorCode::InvalidParams);
        }
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let ws_root = workspace_root.to_path_buf();
        let rel = path.to_string();
        tokio::task::spawn_blocking(move || build_vm_diff(&manager, &sid, &ws_root, &rel))
            .await
            .map_err(|e| {
                eprintln!("windagent-runtime-host: tác vụ đọc diff VM bị hủy: {e}");
                ErrorCode::Internal
            })?
            .map_err(|e| {
                eprintln!("windagent-runtime-host: đọc diff VM lỗi: {e}");
                ErrorCode::Internal
            })
    }

    /// Như [`Self::diff_files`] cho phiên máy ảo dùng chung: bản guest đọc từ
    /// `/agents/<sid>/work` trong guest qua `guestd` (tối đa 1 MiB).
    pub async fn shared_diff_files(
        &self,
        vm_name: &str,
        session_id: &str,
        workspace_root: &Path,
        path: &str,
    ) -> Result<VmDiffResult, ErrorCode> {
        if !valid_diff_path(path) {
            return Err(ErrorCode::InvalidParams);
        }
        let host_path = workspace_root.join(path.replace('/', std::path::MAIN_SEPARATOR_STR));
        let host = if ancestors_are_plain_dirs(workspace_root, path) {
            read_diff_side(&host_path).map_err(|error| {
                eprintln!("windagent-runtime-host: đọc diff host lỗi: {error}");
                ErrorCode::Internal
            })?
        } else {
            DiffSide::Missing
        };
        let guest = match self
            .agent_vm
            .read_session_file(vm_name, session_id, path)
            .await
            .map_err(|error| {
                eprintln!("windagent-runtime-host: đọc diff guest dùng chung lỗi: {error}");
                ErrorCode::Internal
            })? {
            crate::vm::agent::SessionFileContent::Missing => DiffSide::Missing,
            crate::vm::agent::SessionFileContent::TooLarge => DiffSide::TooLarge,
            crate::vm::agent::SessionFileContent::Data(bytes) => {
                if bytes.contains(&0) {
                    DiffSide::Binary
                } else {
                    match String::from_utf8(bytes) {
                        Ok(text) => DiffSide::Text(text),
                        Err(_) => DiffSide::Binary,
                    }
                }
            }
        };
        Ok(diff_result_from_sides(path, host, guest))
    }
}
