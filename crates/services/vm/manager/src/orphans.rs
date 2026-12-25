//! Dọn máy ảo mồ côi (G6 agent-vm): bằng chứng sở hữu quyết định, không
//! xóa theo tên hay tuổi đơn thuần.
//!
//! - Bảng tiến trình là nguồn sự thật: chỉ coi tiến trình là của data root
//!   này khi dòng lệnh `openvmm.exe` chứa đúng `<data_root>\sessions\<id>\`
//!   (so sánh không phân biệt hoa thường, đường dẫn chuẩn hóa).
//! - Thư mục phiên chỉ bị coi là mồ côi khi tên hợp lệ, không thuộc danh
//!   sách phiên sống, không có tiến trình nào dùng và đã cũ quá thời gian
//!   ân hạn (10 phút). Thư mục tạm `windagent-vm-` cần cũ hơn 1 giờ.
//! - Xóa/đo không bao giờ đi theo junction hay symlink.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::paths::valid_session_id;
use crate::winproc::{HostProcess, dir_disk_bytes, is_link_or_reparse, remove_dir_no_follow};

/// Thời gian ân hạn của thư mục phiên (10 phút).
pub const SESSION_DIR_GRACE: Duration = Duration::from_secs(10 * 60);
/// Thời gian ân hạn của thư mục tạm `windagent-vm-` (1 giờ).
pub const TEMP_DIR_GRACE: Duration = Duration::from_secs(60 * 60);
const TEMP_PREFIX: &str = "windagent-vm-";

/// Loại mục mồ côi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrphanKind {
    /// Tiến trình OpenVMM của data root này nhưng phiên không còn gắn/không còn.
    Process,
    /// Thư mục `sessions/<id>` không có phiên được sở hữu.
    SessionDir,
    /// Thư mục tạm `windagent-vm-` còn sót.
    TempDir,
}

/// Một mục mồ côi tìm thấy (kiểu nội bộ; tầng RPC map sang `VmOrphan`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Orphan {
    pub kind: OrphanKind,
    pub session_id: Option<String>,
    pub pid: Option<u32>,
    pub path: Option<PathBuf>,
    /// Dung lượng trên đĩa (byte) nếu là thư mục.
    pub bytes: Option<u64>,
    pub reason: String,
    /// Lần gọi này (apply) đã dọn hay chưa.
    pub cleaned: bool,
}

/// Nguồn bằng chứng của hệ điều hành (tách ra để test dùng bản giả).
pub trait OrphanHost {
    fn processes(&self) -> &[HostProcess];
    /// pid trong bản ghi VM (`saved-vm.json`) của phiên, nếu có.
    fn record_pid(&self, session_id: &str) -> Option<u32>;
    fn terminate(&self, pid: u32) -> bool;
}

/// Chuẩn hóa chuỗi đường dẫn để so khớp: chữ thường, `/`→`\`, bỏ tiền tố
/// verbatim `\\?\`.
fn normalize_match(value: &str) -> String {
    let mut text = value.replace('/', "\\").to_ascii_lowercase();
    while let Some(index) = text.find("\\\\?\\") {
        text.replace_range(index..index + 4, "");
    }
    text
}

/// Các dạng chuẩn hóa của data root: đường dẫn cấu hình và đường dẫn
/// canonical (khử trùng) để khớp cả khi tiến trình nhận đường dẫn tương đối
/// hoặc có/không tiền tố verbatim.
fn normalize_roots(data_root: &Path) -> Vec<String> {
    let mut roots = Vec::new();
    let raw = normalize_match(&data_root.to_string_lossy())
        .trim_end_matches('\\')
        .to_string();
    if !raw.is_empty() {
        roots.push(raw);
    }
    if let Ok(canonical) = std::fs::canonicalize(data_root) {
        let normalized = normalize_match(&canonical.to_string_lossy())
            .trim_end_matches('\\')
            .to_string();
        if !normalized.is_empty() && !roots.contains(&normalized) {
            roots.push(normalized);
        }
    }
    roots
}

/// Tìm mã phiên trong dòng lệnh ứng với `<root>\sessions\<id>`.
fn session_in_cmdline(cmd_norm: &str, root_norm: &str) -> Option<String> {
    let marker = format!("{root_norm}\\sessions\\");
    let start = cmd_norm.find(&marker)? + marker.len();
    let rest = &cmd_norm[start..];
    let end = rest
        .find(|c: char| {
            c == '\\' || c == '"' || c == '\'' || c == ',' || c == ';' || c.is_whitespace()
        })
        .unwrap_or(rest.len());
    let id = &rest[..end];
    valid_session_id(id).then(|| id.to_string())
}

/// Dòng lệnh có nhắc đường dẫn `path_norm` (ranh giới hợp lệ, không khớp
/// nhầm thư mục có tên giống phần đầu).
fn cmd_references_path(cmd_norm: &str, path_norm: &str) -> bool {
    if path_norm.is_empty() {
        return false;
    }
    let mut from = 0usize;
    while let Some(relative) = cmd_norm[from..].find(path_norm) {
        let index = from + relative;
        let after = index + path_norm.len();
        let boundary = cmd_norm[after..].chars().next();
        if matches!(
            boundary,
            None | Some('\\')
                | Some('"')
                | Some('\'')
                | Some(',')
                | Some(';')
                | Some(' ')
                | Some('\t')
        ) {
            return true;
        }
        from = after;
        if from >= cmd_norm.len() {
            break;
        }
    }
    false
}

/// Tìm các PID tiến trình `openvmm.exe` có dòng lệnh trỏ vào đúng thư mục máy
/// `machine_dir` (vd. `<data_root>\sessions\<id>` hoặc `<data_root>\vms\<name>`).
#[must_use]
pub fn openvmm_pids_for_dir(processes: &[HostProcess], machine_dir: &Path) -> Vec<u32> {
    let roots = normalize_roots(machine_dir);
    if roots.is_empty() {
        return Vec::new();
    }
    processes
        .iter()
        .filter(|process| process.name.eq_ignore_ascii_case("openvmm.exe"))
        .filter(|process| {
            let cmd_norm = normalize_match(&process.command_line);
            roots
                .iter()
                .any(|root| cmd_references_path(&cmd_norm, root))
        })
        .map(|process| process.pid)
        .collect()
}

fn older_than(meta: &std::fs::Metadata, now: SystemTime, grace: Duration) -> bool {
    meta.modified()
        .ok()
        .and_then(|modified| now.duration_since(modified).ok())
        .is_some_and(|elapsed| elapsed > grace)
}

fn is_protected(session_id: &str, protected_prefixes: &[String]) -> bool {
    let lowered = session_id.to_ascii_lowercase();
    protected_prefixes.iter().any(|prefix| {
        let prefix = prefix.to_ascii_lowercase();
        !prefix.is_empty() && lowered.starts_with(&prefix)
    })
}

/// Quét (và nếu `apply` thì dọn) máy ảo mồ côi của một data root.
///
/// Chỉ đụng tiến trình có đường dẫn data root này trong dòng lệnh, và chỉ
/// xóa thư mục phiên/tạm có đủ bằng chứng và quá thời gian ân hạn. Các phiên
/// khớp `protected_prefixes` (vd. phiên tạm `guitpl-` của build template GUI
/// đang chạy) không bao giờ xuất hiện hay bị dọn.
pub fn scan_orphans(
    host: &dyn OrphanHost,
    data_root: &Path,
    temp_dir: &Path,
    live_session_ids: &HashSet<String>,
    protected_prefixes: &[String],
    apply: bool,
) -> Vec<Orphan> {
    let now = SystemTime::now();
    let processes = host.processes();
    let roots = normalize_roots(data_root);
    let commands: Vec<String> = processes
        .iter()
        .map(|process| normalize_match(&process.command_line))
        .collect();
    let live_lower: HashSet<String> = live_session_ids
        .iter()
        .map(|id| id.to_ascii_lowercase())
        .collect();
    let sessions_dir = data_root.join("sessions");
    let mut orphans: Vec<Orphan> = Vec::new();

    // 1. Tiến trình OpenVMM của data root này.
    for (index, process) in processes.iter().enumerate() {
        if !process.name.eq_ignore_ascii_case("openvmm.exe") {
            continue;
        }
        let Some(session_id) = roots
            .iter()
            .find_map(|root| session_in_cmdline(&commands[index], root))
        else {
            continue;
        };
        if is_protected(&session_id, protected_prefixes) {
            continue;
        }
        let reason = if live_lower.contains(&session_id) {
            match host.record_pid(&session_id) {
                Some(pid) if pid == process.pid => continue,
                Some(pid) => format!(
                    "Tiến trình OpenVMM (pid {}) không khớp bản ghi máy ảo của phiên {} (pid {})",
                    process.pid, session_id, pid
                ),
                None => format!(
                    "Tiến trình OpenVMM (pid {}) của phiên {} không có bản ghi máy ảo",
                    process.pid, session_id
                ),
            }
        } else {
            format!(
                "Tiến trình OpenVMM của phiên {} không còn trong danh sách phiên sống",
                session_id
            )
        };
        let cleaned = if apply {
            host.terminate(process.pid)
        } else {
            false
        };
        orphans.push(Orphan {
            kind: OrphanKind::Process,
            session_id: Some(session_id.clone()),
            pid: Some(process.pid),
            path: Some(sessions_dir.join(&session_id)),
            bytes: None,
            reason,
            cleaned,
        });
    }

    // 2. Thư mục `sessions/<id>`.
    if let Ok(read) = std::fs::read_dir(&sessions_dir) {
        for entry in read.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let Some(session_id) = name.to_str() else {
                continue;
            };
            if !valid_session_id(session_id)
                || live_lower.contains(&session_id.to_ascii_lowercase())
                || is_protected(session_id, protected_prefixes)
            {
                continue;
            }
            let meta = match std::fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(_) => continue,
            };
            if !meta.is_dir() || is_link_or_reparse(&meta) {
                continue;
            }
            if !older_than(&meta, now, SESSION_DIR_GRACE) {
                continue;
            }
            let session_lower = session_id.to_ascii_lowercase();
            if commands.iter().any(|command| {
                roots.iter().any(|root| {
                    let session_path = format!("{root}\\sessions\\{session_lower}");
                    cmd_references_path(command, &session_path)
                })
            }) {
                continue;
            }
            let bytes = dir_disk_bytes(&path);
            let cleaned = if apply {
                remove_dir_no_follow(&path).is_ok()
            } else {
                false
            };
            orphans.push(Orphan {
                kind: OrphanKind::SessionDir,
                session_id: Some(session_id.to_string()),
                pid: None,
                path: Some(path),
                bytes: Some(bytes),
                reason:
                    "Thư mục phiên không có phiên sống, không có tiến trình dùng và cũ hơn 10 phút"
                        .to_string(),
                cleaned,
            });
        }
    }

    // 3. Thư mục tạm `windagent-vm-` trong thư mục tạm của người dùng.
    if let Ok(read) = std::fs::read_dir(temp_dir) {
        for entry in read.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if !name.starts_with(TEMP_PREFIX) {
                continue;
            }
            let meta = match std::fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(_) => continue,
            };
            if !meta.is_dir() || is_link_or_reparse(&meta) {
                continue;
            }
            if !older_than(&meta, now, TEMP_DIR_GRACE) {
                continue;
            }
            let path_norm = normalize_match(&path.to_string_lossy());
            let path_norm = path_norm.trim_end_matches('\\');
            if commands
                .iter()
                .any(|command| cmd_references_path(command, path_norm))
            {
                continue;
            }
            let bytes = dir_disk_bytes(&path);
            let cleaned = if apply {
                remove_dir_no_follow(&path).is_ok()
            } else {
                false
            };
            orphans.push(Orphan {
                kind: OrphanKind::TempDir,
                session_id: None,
                pid: None,
                path: Some(path),
                bytes: Some(bytes),
                reason: "Thư mục tạm windagent-vm- cũ hơn 1 giờ và không có tiến trình dùng"
                    .to_string(),
                cleaned,
            });
        }
    }

    let rank = |kind: OrphanKind| match kind {
        OrphanKind::Process => 0u8,
        OrphanKind::SessionDir => 1,
        OrphanKind::TempDir => 2,
    };
    orphans.sort_by(|left, right| {
        rank(left.kind)
            .cmp(&rank(right.kind))
            .then_with(|| left.session_id.cmp(&right.session_id))
            .then_with(|| left.path.cmp(&right.path))
            .then_with(|| left.pid.cmp(&right.pid))
    });
    orphans
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::time::{Duration, SystemTime};

    struct FakeHost {
        processes: Vec<HostProcess>,
        records: HashMap<String, u32>,
        kills: RefCell<Vec<u32>>,
    }

    impl OrphanHost for FakeHost {
        fn processes(&self) -> &[HostProcess] {
            &self.processes
        }
        fn record_pid(&self, session_id: &str) -> Option<u32> {
            self.records.get(session_id).copied()
        }
        fn terminate(&self, pid: u32) -> bool {
            self.kills.borrow_mut().push(pid);
            true
        }
    }

    fn temp_root(tag: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root =
            std::env::temp_dir().join(format!("wa-orphans-{tag}-{}-{unique}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir root");
        root
    }

    fn set_mtime(path: &Path, time: SystemTime) {
        #[cfg(windows)]
        let file = {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
            std::fs::OpenOptions::new()
                .write(true)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(path)
                .expect("open dir for mtime")
        };
        #[cfg(not(windows))]
        let file = std::fs::File::open(path).expect("open dir for mtime");
        file.set_modified(time).expect("set mtime");
    }

    fn old_time(seconds: u64) -> SystemTime {
        SystemTime::now() - Duration::from_secs(seconds)
    }

    fn make_session(root: &Path, id: &str) -> PathBuf {
        let dir = root.join("sessions").join(id);
        std::fs::create_dir_all(dir.join("work")).expect("mkdir session");
        std::fs::write(dir.join("work/file.txt"), vec![b'x'; 4096]).expect("write");
        dir
    }

    fn process(name: &str, pid: u32, command_line: &str) -> HostProcess {
        HostProcess {
            pid,
            name: name.to_string(),
            command_line: command_line.to_string(),
        }
    }

    fn names(orphans: &[Orphan]) -> Vec<(OrphanKind, Option<&str>)> {
        orphans
            .iter()
            .map(|orphan| (orphan.kind, orphan.session_id.as_deref()))
            .collect()
    }

    #[test]
    fn chi_phan_xet_tien_trinh_co_duong_dan_cua_data_root_nay() {
        let base = temp_root("proc");
        let root = base.join("root");
        let other = base.join("other");
        std::fs::create_dir_all(root.join("sessions")).expect("mkdir root");
        std::fs::create_dir_all(other.join("sessions")).expect("mkdir other");
        let cmd = format!(
            "C:\\nvx\\openvmm.exe --vm-dir {}\\sessions\\dead-1\\vm",
            root.display()
        );
        let other_cmd = format!(
            "C:\\nvx\\openvmm.exe --vm-dir {}\\sessions\\dead-1\\vm",
            other.display()
        );
        let host = FakeHost {
            processes: vec![
                process("openvmm.exe", 101, &cmd),
                process("openvmm.exe", 102, &other_cmd),
                process("notepad.exe", 103, &cmd),
            ],
            records: HashMap::new(),
            kills: RefCell::new(Vec::new()),
        };
        let live = HashSet::new();
        let orphans = scan_orphans(&host, &root, &base.join("tmp"), &live, &[], false);
        assert_eq!(orphans.len(), 1, "{orphans:?}");
        assert_eq!(orphans[0].kind, OrphanKind::Process);
        assert_eq!(orphans[0].pid, Some(101));
        assert_eq!(orphans[0].session_id.as_deref(), Some("dead-1"));
        assert!(!orphans[0].cleaned, "dry-run không đổi gì");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn phien_song_chi_mo_coi_khi_pid_khac_ban_ghi() {
        let base = temp_root("pid");
        let root = base.join("root");
        std::fs::create_dir_all(root.join("sessions")).expect("mkdir root");
        let stale_cmd = format!(
            "openvmm.exe --vm-dir {}\\sessions\\live-1\\vm",
            root.display()
        );
        let live_cmd = format!(
            "openvmm.exe --vm-dir {}\\sessions\\live-1\\vm",
            root.display()
        );
        let mut records = HashMap::new();
        records.insert("live-1".to_string(), 222u32);
        let host = FakeHost {
            processes: vec![
                process("openvmm.exe", 222, &live_cmd),
                process("openvmm.exe", 333, &stale_cmd),
            ],
            records,
            kills: RefCell::new(Vec::new()),
        };
        let live: HashSet<String> = ["live-1".to_string()].into_iter().collect();
        let orphans = scan_orphans(&host, &root, &base.join("tmp"), &live, &[], false);
        assert_eq!(orphans.len(), 1, "{orphans:?}");
        assert_eq!(orphans[0].pid, Some(333));
        assert_eq!(orphans[0].kind, OrphanKind::Process);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn dry_run_khong_doi_gi_va_apply_chi_don_dung_muc_co_bang_chung() {
        let base = temp_root("apply");
        let root = base.join("root");
        let temp_dir = base.join("tmp");
        std::fs::create_dir_all(&temp_dir).expect("mkdir tmp");

        let live_dir = make_session(&root, "live-1");
        let dead_used = make_session(&root, "dead-used");
        let orphan_dir = make_session(&root, "orphan-1");
        let young_dir = make_session(&root, "young-1");
        let old_temp = temp_dir.join("windagent-vm-old");
        let new_temp = temp_dir.join("windagent-vm-new");
        let used_temp = temp_dir.join("windagent-vm-used");
        for dir in [&old_temp, &new_temp, &used_temp] {
            std::fs::create_dir_all(dir).expect("mkdir temp");
            std::fs::write(dir.join("data.bin"), vec![b'y'; 4096]).expect("write temp");
        }
        let old = old_time(20 * 60);
        let very_old = old_time(2 * 60 * 60);
        set_mtime(&live_dir, old);
        set_mtime(&dead_used, old);
        set_mtime(&orphan_dir, old);
        set_mtime(&young_dir, SystemTime::now());
        set_mtime(&old_temp, very_old);
        set_mtime(&new_temp, SystemTime::now());
        set_mtime(&used_temp, very_old);

        let dead_used_cmd = format!(
            "openvmm.exe --vm-dir {}\\sessions\\dead-used\\vm",
            root.display()
        );
        let temp_use_cmd = format!("tool.exe --dir {}", used_temp.display());
        let host = FakeHost {
            processes: vec![
                process("openvmm.exe", 501, &dead_used_cmd),
                process("tool.exe", 502, &temp_use_cmd),
            ],
            records: HashMap::new(),
            kills: RefCell::new(Vec::new()),
        };
        let live: HashSet<String> = ["live-1".to_string()].into_iter().collect();

        let dry = scan_orphans(&host, &root, &temp_dir, &live, &[], false);
        let dry_names = names(&dry);
        assert!(
            dry_names.contains(&(OrphanKind::Process, Some("dead-used"))),
            "{dry_names:?}"
        );
        assert!(
            dry_names.contains(&(OrphanKind::SessionDir, Some("orphan-1"))),
            "{dry_names:?}"
        );
        assert!(
            !dry_names.iter().any(|(_, id)| *id == Some("live-1")),
            "{dry_names:?}"
        );
        assert!(
            !dry_names.contains(&(OrphanKind::SessionDir, Some("dead-used"))),
            "thư mục dead-used còn tiến trình dùng: {dry_names:?}"
        );
        assert_eq!(
            dry.iter().filter(|o| o.kind == OrphanKind::TempDir).count(),
            1,
            "chỉ thư mục tạm cũ và không tiến trình dùng: {dry:?}"
        );
        assert!(dry.iter().all(|orphan| !orphan.cleaned));
        assert!(host.kills.borrow().is_empty(), "dry-run không kill");
        assert!(
            orphan_dir.exists() && old_temp.exists(),
            "dry-run không xóa"
        );

        let applied = scan_orphans(&host, &root, &temp_dir, &live, &[], true);
        let cleaned: Vec<_> = applied.iter().filter(|o| o.cleaned).collect();
        assert_eq!(cleaned.len(), 3, "{applied:?}");
        assert_eq!(host.kills.borrow().as_slice(), &[501]);
        assert!(!orphan_dir.exists(), "thư mục phiên mồ côi bị xóa");
        assert!(!old_temp.exists(), "thư mục tạm cũ bị xóa");
        assert!(live_dir.exists());
        assert!(
            dead_used.exists(),
            "thư mục còn tiến trình dùng phải được giữ"
        );
        assert!(young_dir.exists(), "thư mục mới hơn 10 phút phải được giữ");
        assert!(new_temp.exists());
        assert!(
            used_temp.exists(),
            "thư mục tạm có tiến trình dùng phải được giữ"
        );
        let dir_orphan = applied
            .iter()
            .find(|o| {
                o.kind == OrphanKind::SessionDir && o.session_id.as_deref() == Some("orphan-1")
            })
            .expect("SessionDir orphan");
        assert!(dir_orphan.bytes.is_some_and(|bytes| bytes > 0));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn phien_tam_template_gui_duoc_bao_ve_khong_xuat_hien_hay_bi_don() {
        let base = temp_root("protected");
        let root = base.join("root");
        let temp_dir = base.join("tmp");
        std::fs::create_dir_all(&temp_dir).expect("mkdir tmp");
        let gui_dir = make_session(&root, "guitpl-x");
        let orphan_dir = make_session(&root, "orphan-z");
        set_mtime(&gui_dir, old_time(20 * 60));
        set_mtime(&orphan_dir, old_time(20 * 60));
        let gui_cmd = format!(
            "openvmm.exe --vm-dir {}\\sessions\\guitpl-x\\vm",
            root.display()
        );
        let host = FakeHost {
            processes: vec![process("openvmm.exe", 700, &gui_cmd)],
            records: HashMap::new(),
            kills: RefCell::new(Vec::new()),
        };
        let protected = vec!["guitpl-".to_string()];
        let live = HashSet::new();
        let dry = scan_orphans(&host, &root, &temp_dir, &live, &protected, false);
        assert!(
            !dry.iter()
                .any(|o| o.session_id.as_deref() == Some("guitpl-x")),
            "phiên bảo vệ không được xuất hiện: {dry:?}"
        );
        assert!(
            dry.iter()
                .any(|o| o.session_id.as_deref() == Some("orphan-z")),
            "phiên khác vẫn phải được phát hiện: {dry:?}"
        );
        let applied = scan_orphans(&host, &root, &temp_dir, &live, &protected, true);
        assert!(
            !applied
                .iter()
                .any(|o| o.session_id.as_deref() == Some("guitpl-x")),
            "{applied:?}"
        );
        assert!(
            host.kills.borrow().is_empty(),
            "không kill tiến trình bảo vệ"
        );
        assert!(gui_dir.exists(), "không xóa thư mục phiên bảo vệ");
        assert!(!orphan_dir.exists(), "phiên mồ côi khác vẫn bị dọn");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[test]
    fn apply_khong_di_theo_junction_va_khong_tinh_dung_luong_dich() {
        let base = temp_root("junction");
        let root = base.join("root");
        let temp_dir = base.join("tmp");
        std::fs::create_dir_all(&temp_dir).expect("mkdir tmp");
        let orphan = make_session(&root, "orphan-link");
        let target = base.join("outside-target");
        std::fs::create_dir_all(&target).expect("mkdir target");
        let sentinel = target.join("sentinel.bin");
        std::fs::write(&sentinel, vec![b'z'; 1_000_000]).expect("write sentinel");
        let link = orphan.join("link-out");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        assert!(
            matches!(&status, Ok(code) if code.success()),
            "tạo junction: {status:?}"
        );
        set_mtime(&orphan, old_time(20 * 60));

        let host = FakeHost {
            processes: Vec::new(),
            records: HashMap::new(),
            kills: RefCell::new(Vec::new()),
        };
        let live = HashSet::new();
        let dry = scan_orphans(&host, &root, &temp_dir, &live, &[], false);
        let found = dry
            .iter()
            .find(|o| o.kind == OrphanKind::SessionDir)
            .expect("SessionDir orphan");
        assert!(
            found.bytes.is_some_and(|bytes| bytes < 1_000_000),
            "không được tính dung lượng đích junction: {:?}",
            found.bytes
        );

        let applied = scan_orphans(&host, &root, &temp_dir, &live, &[], true);
        assert!(applied.iter().any(|o| o.cleaned));
        assert!(!orphan.exists(), "thư mục mồ côi bị xóa");
        assert!(sentinel.is_file(), "đích junction phải còn nguyên");
        assert_eq!(std::fs::metadata(&sentinel).expect("meta").len(), 1_000_000);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn openvmm_pids_for_dir_chi_khop_dung_thu_muc_may() {
        let machine = Path::new(r"D:\Data\Root_Agent\sessions\s1");
        let shared = Path::new(r"D:\Data\Root_Agent\vms\default");
        let processes = vec![
            process(
                "OpenVMM.exe",
                101,
                r#"C:\app\openvmm.exe --vm-dir "D:\Data\Root_Agent\sessions\s1\vm""#,
            ),
            process(
                "openvmm.exe",
                102,
                r"C:\app\openvmm.exe --vm-dir \\?\d:/data/root_agent/sessions/s1/vm",
            ),
            process(
                "openvmm.exe",
                103,
                r"C:\app\openvmm.exe --vm-dir D:\Data\Root_Agent\sessions\s10\vm",
            ),
            process(
                "openvmm.exe",
                104,
                r"C:\app\openvmm.exe --vm-dir D:\Other\Root_Agent\sessions\s1\vm",
            ),
            process(
                "notepad.exe",
                105,
                r"notepad.exe D:\Data\Root_Agent\sessions\s1\vm\openvmm.log",
            ),
            process(
                "openvmm.exe",
                201,
                r"C:\app\openvmm.exe --disk file:D:\Data\Root_Agent\vms\default\disk.img",
            ),
        ];
        assert_eq!(openvmm_pids_for_dir(&processes, machine), vec![101, 102]);
        assert_eq!(openvmm_pids_for_dir(&processes, shared), vec![201]);
    }
}
