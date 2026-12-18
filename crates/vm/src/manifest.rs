//! Manifest phía host + hợp nhất ba chiều workspace ↔ `work\` ↔ guest
//! (sửa CRITICAL/HIGH vòng review G6 đợt V1):
//!
//! - **Không bao giờ chạy git trên `work\`** — thư mục đó do guest kiểm soát
//!   (kể cả `.git/config` với `core.fsmonitor`), chạy git ở host là đường
//!   thoát VM. Thay vào đó host tính thay đổi bằng cách băm cây thư mục và
//!   so với manifest lưu **ngoài** thư mục chia sẻ (`host-manifest.json` trong
//!   thư mục phiên phía host).
//! - **Hợp nhất ba chiều** cho đồng bộ đầu lượt: cơ sở là manifest của lần
//!   đồng bộ trước; tệp host đổi/guest không đổi → chép vào; guest đổi/host
//!   không đổi → giữ nguyên phía guest; cả hai cùng đổi khác nhau → xung đột
//!   (không đè, ghi vào manifest để UI/báo cáo hiển thị).

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{VmError, VmResult};
use crate::export::lexical_abs;
use crate::manager::VmManager;
use crate::paths::SessionPaths;
use crate::saved::write_atomic;

/// Thư mục bỏ qua khi băm cây (khớp mirror/import phía host).
pub const MANIFEST_SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".windagent",
    ".windagent-cache",
];
pub const IMPORT_MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Không dùng lại mục cũ trong manifest nếu thư mục đã bị loại khỏi đồng bộ.
#[must_use]
pub fn excluded_from_import(rel: &str) -> bool {
    rel.split('/')
        .any(|part| matches!(part, ".git" | ".windagent" | ".windagent-synced"))
        || rel
            .rsplit('/')
            .skip(1)
            .any(|part| MANIFEST_SKIP_DIRS.contains(&part) || generated_cache_dir(part))
}

/// Thư mục cache/metadata do công cụ build hoặc test sinh ra trong guest
/// (pytest, Python, mypy, setuptools…): không đưa về workspace host.
fn generated_cache_dir(part: &str) -> bool {
    matches!(
        part,
        "__pycache__" | ".pytest_cache" | ".mypy_cache" | ".ruff_cache" | ".tox" | ".venv"
    ) || part.ends_with(".egg-info")
}

/// Chữ ký một tệp: kích thước + mtime + sha256 (mtime/size khớp cache thì khỏi đọc lại).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSig {
    pub size: u64,
    pub mtime_ms: i64,
    pub sha256: String,
}

/// Ảnh chụp cơ sở lần đồng bộ gần nhất (phía host sở hữu).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HostManifest {
    pub version: u32,
    #[serde(default)]
    pub base: BTreeMap<String, FileSig>,
    /// Tệp xung đột ba chiều chưa giải quyết (guest thắng tạm thời trong work\).
    #[serde(default)]
    pub conflicts: Vec<String>,
}

impl HostManifest {
    #[must_use]
    pub fn new() -> Self {
        Self {
            version: 1,
            base: BTreeMap::new(),
            conflicts: Vec::new(),
        }
    }
}

/// Loại thay đổi của một đường dẫn khi so work\ với cơ sở.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkChangeKind {
    Added,
    Modified,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkChange {
    /// Đường dẫn tương đối dùng `/` làm phân cách.
    pub path: String,
    pub kind: WorkChangeKind,
}

/// Báo cáo một lần hợp nhất host → work.
#[derive(Debug, Clone, Default)]
pub struct MergeReport {
    pub copied_to_work: Vec<String>,
    pub deleted_from_work: Vec<String>,
    pub conflicts: Vec<String>,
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

fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| (d.as_millis()) as i64)
        .unwrap_or(0)
}

/// Băm một tệp (đọc theo khối, không nạp toàn bộ vào RAM).
fn hash_file(path: &Path) -> VmResult<String> {
    let mut fh = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = fh.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Chữ ký của toàn cây: chỉ tệp thường, bỏ symlink/reparse và thư mục bỏ qua.
/// `cache` (manifest trước) được tái sử dụng khi size+mtime không đổi.
#[must_use]
pub fn tree_sig(
    root: &Path,
    cache: Option<&BTreeMap<String, FileSig>>,
) -> BTreeMap<String, FileSig> {
    scan_tree(root, cache, None)
}

fn scan_tree(
    root: &Path,
    cache: Option<&BTreeMap<String, FileSig>>,
    mut problems: Option<&mut BTreeMap<String, String>>,
) -> BTreeMap<String, FileSig> {
    let import = problems.is_some();
    let mut out = BTreeMap::new();
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let mut fail = |path: &Path, reason: String| {
            if let Some(errors) = &mut problems {
                let rel = path.strip_prefix(root).unwrap_or(path);
                errors.insert(rel.to_string_lossy().replace('\\', "/"), reason);
            }
        };
        let read = match std::fs::read_dir(&dir) {
            Ok(r) => r,
            Err(e) => {
                fail(&dir, e.to_string());
                continue;
            }
        };
        for entry in read {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    fail(&dir, e.to_string());
                    continue;
                }
            };
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == ".windagent-synced" {
                continue;
            }
            // Windows có sẵn metadata trong kết quả liệt kê thư mục.
            let meta = match entry.metadata() {
                Ok(meta) => meta,
                Err(e) => {
                    fail(&path, e.to_string());
                    continue;
                }
            };
            if meta.is_dir() && MANIFEST_SKIP_DIRS.contains(&name.as_ref()) {
                continue;
            }
            if meta.file_type().is_symlink() || is_reparse(&meta) {
                fail(&path, "liên kết hoặc reparse point".into());
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
                continue;
            }
            if !meta.is_file() {
                fail(&path, "không phải tệp thường".into());
                continue;
            }
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let rel = rel.to_string_lossy().replace('\\', "/");
            let modified = mtime_ms(&meta);
            // Như read_text của workspace, băm lại khi mtime còn trong cửa sổ 2 giây.
            let stable = !import
                || meta
                    .modified()
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age.as_secs() >= 2);
            let sig = match cache.and_then(|c| c.get(&rel)) {
                Some(cached)
                    if stable
                        && modified != 0
                        && cached.size == meta.len()
                        && cached.mtime_ms == modified =>
                {
                    cached.clone()
                }
                _ if import && meta.len() > IMPORT_MAX_FILE_BYTES => {
                    fail(&path, "tệp vượt 16 MiB".into());
                    continue;
                }
                _ => match hash_file(&path) {
                    Ok(sha256) => FileSig {
                        size: meta.len(),
                        mtime_ms: modified,
                        sha256,
                    },
                    Err(e) => {
                        fail(&path, e.to_string());
                        continue;
                    }
                },
            };
            out.insert(rel, sig);
        }
    }
    out
}

/// Không đi xuyên qua liên kết trong thư mục cha khi chỉ kiểm tra một tệp.
fn import_sig(root: &Path, rel: &str) -> Result<Option<FileSig>, String> {
    if !safe_rel_path(rel) || rel.contains(['\\', ':']) || excluded_from_import(rel) {
        return Err("đường dẫn không an toàn".into());
    }
    let mut path = root.to_path_buf();
    let mut parts = rel.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        let meta = match path.symlink_metadata() {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        if meta.is_symlink() || is_reparse(&meta) {
            return Err(format!("liên kết hoặc reparse point: {}", path.display()));
        }
        if parts.peek().is_none() {
            if !meta.is_file() {
                return Err("không phải tệp thường".into());
            }
            if meta.len() > IMPORT_MAX_FILE_BYTES {
                return Err("tệp vượt 16 MiB".into());
            }
            return Ok(Some(FileSig {
                size: meta.len(),
                mtime_ms: mtime_ms(&meta),
                sha256: hash_file(&path).map_err(|e| e.to_string())?,
            }));
        }
    }
    Ok(None)
}

/// Nội dung bằng nhau khi size + sha256 khớp (mtime chỉ dùng cho cache,
/// không định nghĩa "thay đổi" — hai bản sao cùng nội dung ở hai phía
/// đồng bộ có mtime khác nhau là bình thường).
fn sig_eq(a: &FileSig, b: &FileSig) -> bool {
    a.size == b.size && a.sha256 == b.sha256
}

fn sig_eq_option(a: Option<&FileSig>, b: Option<&FileSig>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => sig_eq(x, y),
        _ => false,
    }
}

/// Chữ ký một tệp đơn lẻ (None nếu không phải tệp thường/không đọc được).
#[must_use]
pub fn file_sig(path: &Path) -> Option<FileSig> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || is_reparse(&meta) || !meta.is_file() {
        return None;
    }
    Some(FileSig {
        size: meta.len(),
        mtime_ms: mtime_ms(&meta),
        sha256: hash_file(path).ok()?,
    })
}

/// Kế hoạch nhập `work\` về workspace theo ba chiều (R2-1 vòng review 2).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportPlan {
    pub to_copy: Vec<String>,
    pub to_delete: Vec<String>,
    pub conflicts: Vec<String>,
    pub conflict_reasons: BTreeMap<String, String>,
}

/// Khác biệt giữa hai ảnh chụp cây, theo thứ tự đường dẫn.
#[must_use]
pub fn diff_trees(
    base: &BTreeMap<String, FileSig>,
    current: &BTreeMap<String, FileSig>,
) -> Vec<WorkChange> {
    let mut out = Vec::new();
    for (path, sig) in current {
        match base.get(path) {
            None => out.push(WorkChange {
                path: path.clone(),
                kind: WorkChangeKind::Added,
            }),
            Some(b) if !sig_eq(b, sig) => out.push(WorkChange {
                path: path.clone(),
                kind: WorkChangeKind::Modified,
            }),
            _ => {}
        }
    }
    for path in base.keys() {
        if !current.contains_key(path) {
            out.push(WorkChange {
                path: path.clone(),
                kind: WorkChangeKind::Deleted,
            });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// Thay đổi phía guest do scan envelope báo lại sau một exec: danh sách
/// đường dẫn tương đối (`/`-phân cách) có nội dung/mtime đổi hoặc bị xóa kể
/// từ exec trước. `complete=false` nghĩa là scan không chạy trọn (thiếu tệp
/// danh sách, exec timeout/hủy…) và host phải quét toàn cây như trước.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuestChanges {
    pub changed: Vec<String>,
    pub deleted: Vec<String>,
    pub complete: bool,
}

impl GuestChanges {
    #[must_use]
    pub fn unknown() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.deleted.is_empty()
    }
}

/// Chuẩn hóa id một lần scan thành stem tên tệp an toàn (chỉ [A-Za-z0-9._-],
/// không `..`, không dấu dẫn/đuôi). Guest dùng stem này trong tên tệp
/// `<stem>.changed`/`.deleted` trong share `/work`, host đọc lại đúng stem —
/// một hàm chung cho cả hai phía để không lệch nhau.
#[must_use]
pub fn sanitize_scan_id(id: &str) -> String {
    let mut out: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    while out.contains("..") {
        out = out.replace("..", "-");
    }
    let out = out
        .trim_start_matches(['-', '.'])
        .trim_end_matches(['-', '.'])
        .to_string();
    let mut out = out;
    out.truncate(64);
    out.trim_end_matches(['-', '.']).to_string()
}

fn safe_guest_path(path: &str) -> bool {
    safe_rel_path(path) && !path.contains(['\\', ':']) && !excluded_from_import(path)
}

/// Đọc `<id>.changed`/`<id>.deleted` guest đã ghi vào
/// `work_dir/.windagent-cache/exec/` và loại mọi đường dẫn không an toàn
/// (traversal, tuyệt đối, thư mục loại trừ) — guest là biên không tin cậy,
/// danh sách chỉ là gợi ý để host kiểm tra lại từng đường dẫn. Thiếu một
/// trong hai tệp → `unknown()` (không complete). Đọc thành công thì xóa hai
/// tệp để thư mục tràn không phình theo thời gian.
#[must_use]
pub fn read_guest_changes(work_dir: &Path, id: &str) -> GuestChanges {
    let stem = sanitize_scan_id(id);
    if stem.is_empty() {
        return GuestChanges::unknown();
    }
    let dir = work_dir.join(".windagent-cache").join("exec");
    let read_list = |suffix: &str| -> Option<Vec<String>> {
        let text = std::fs::read_to_string(dir.join(format!("{stem}.{suffix}"))).ok()?;
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for line in text.lines() {
            let path = line.trim_end_matches('\r');
            if safe_guest_path(path) && seen.insert(path.to_string()) {
                out.push(path.to_string());
            }
        }
        Some(out)
    };
    match (read_list("changed"), read_list("deleted")) {
        (Some(changed), Some(deleted)) => {
            let _ = std::fs::remove_file(dir.join(format!("{stem}.changed")));
            let _ = std::fs::remove_file(dir.join(format!("{stem}.deleted")));
            GuestChanges {
                changed,
                deleted,
                complete: true,
            }
        }
        _ => GuestChanges::unknown(),
    }
}

fn safe_rel_path(path: &str) -> bool {
    !path.is_empty()
        && !Path::new(path).is_absolute()
        && path
            .split('/')
            .all(|p| !p.is_empty() && p != ".." && p != ".")
}

/// Sao một tệp thường (đã kiểm tra không symlink ở nguồn) sang đích trong gốc cho trước.
fn copy_regular(src: &Path, dst_root: &Path, rel: &str) -> VmResult<()> {
    if !safe_rel_path(rel) {
        return Err(VmError::invalid(format!(
            "đường dẫn tương đối không an toàn: {rel}"
        )));
    }
    let meta = std::fs::symlink_metadata(src)?;
    if meta.file_type().is_symlink() || is_reparse(&meta) || !meta.is_file() {
        return Ok(()); // bỏ qua âm thầm: guest không tạo được symlink trên host
    }
    let dest = dst_root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    if !lexical_abs(&dest).starts_with(lexical_abs(dst_root)) {
        return Err(VmError::invalid(format!("đích nằm ngoài gốc đích: {rel}")));
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(src, &dest)?;
    Ok(())
}

fn remove_regular(root: &Path, rel: &str) -> VmResult<()> {
    if !safe_rel_path(rel) {
        return Ok(());
    }
    let dest = root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    if !lexical_abs(&dest).starts_with(lexical_abs(root)) {
        return Ok(());
    }
    match std::fs::symlink_metadata(&dest) {
        Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() && !is_reparse(&meta) => {
            std::fs::remove_file(&dest)?;
        }
        _ => {}
    }
    Ok(())
}

impl VmManager {
    fn load_manifest(&self, paths: &SessionPaths) -> HostManifest {
        let path = paths.host_manifest_json();
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                eprintln!("[windagent-vm] host-manifest.json hỏng ({e}); dùng manifest trống");
                HostManifest::new()
            }),
            Err(_) => HostManifest::new(),
        }
    }

    fn import_manifest(&self, paths: &SessionPaths) -> VmResult<HostManifest> {
        let path = paths.host_manifest_json();
        let bytes = std::fs::read(&path)
            .map_err(|e| VmError::invalid(format!("{}: {e}", path.display())))?;
        serde_json::from_slice(&bytes)
            .map_err(|e| VmError::invalid(format!("{}: {e}", path.display())))
    }

    fn save_manifest(&self, paths: &SessionPaths, manifest: &HostManifest) -> VmResult<()> {
        let bytes = serde_json::to_vec_pretty(manifest)
            .map_err(|e| VmError::invalid(format!("không tuần tự hóa manifest được: {e}")))?;
        let path = paths.host_manifest_json();
        write_atomic(&path, &bytes)
            .map_err(|e| VmError::invalid(format!("{}: {e}", path.display())))
    }

    /// Ghi cơ sở từ workspace thật (gọi ngay sau lần staged đầu tiên).
    pub fn stage_manifest(&self, session_id: &str, workspace_root: &Path) -> VmResult<()> {
        let paths = self.paths(session_id)?;
        let mut manifest = HostManifest::new();
        manifest.base = tree_sig(workspace_root, None);
        self.save_manifest(&paths, &manifest)
    }

    /// Xung đột đồng bộ hiện tại (để vm/status hiển thị).
    pub fn manifest_conflicts(&self, session_id: &str) -> Vec<String> {
        let Ok(paths) = self.paths(session_id) else {
            return Vec::new();
        };
        self.load_manifest(&paths).conflicts
    }

    /// Thay đổi của `work\` so với cơ sở host — KHÔNG chạy git trên thư mục
    /// guest kiểm soát (C1). Chỉ băm cây phía host.
    pub fn work_changes(&self, session_id: &str) -> VmResult<Vec<WorkChange>> {
        let paths = self.paths(session_id)?;
        let manifest = self.load_manifest(&paths);
        let work_now = tree_sig(&paths.work_dir(), Some(&manifest.base));
        Ok(diff_trees(&manifest.base, &work_now))
    }

    /// Ảnh chụp chữ ký cây `work\` hiện tại. `cache` (mặc định: cơ sở của
    /// manifest) cho phép tái dùng hash khi size+mtime không đổi, nên hai lần
    /// chụp liên tiếp quanh một lần đồng bộ chỉ băm các tệp vừa đổi.
    pub fn work_tree_sig(
        &self,
        session_id: &str,
        cache: Option<&BTreeMap<String, FileSig>>,
    ) -> VmResult<BTreeMap<String, FileSig>> {
        let paths = self.paths(session_id)?;
        match cache {
            Some(cache) => Ok(tree_sig(&paths.work_dir(), Some(cache))),
            None => {
                let manifest = self.load_manifest(&paths);
                Ok(tree_sig(&paths.work_dir(), Some(&manifest.base)))
            }
        }
    }

    /// Kế hoạch nhập ba chiều (R2-1): chỉ chép/xóa các đường dẫn guest đổi
    /// mà host không đổi so với cơ sở; cả hai cùng đổi khác nhau (kể cả một
    /// phía xóa khi phía kia sửa) → xung đột, không ghi.
    pub fn import_plan(&self, session_id: &str, workspace_root: &Path) -> VmResult<ImportPlan> {
        self.import_plan_for(session_id, workspace_root, &GuestChanges::unknown())
    }

    /// Như [`Self::import_plan`] nhưng khi `changes.complete`, chỉ kiểm tra
    /// (băm/ký tên) đúng các đường dẫn scan liệt kê ở cả hai phía thay vì
    /// quét toàn cây `work\`; các thay đổi không được liệt kê bị bỏ qua cho
    /// tới lần đồng bộ toàn phần kế tiếp. Kiểm tra ba chiều cho từng đường
    /// dẫn vẫn giữ nguyên — scan chỉ thu hẹp tập ứng viên, không tin nội
    /// dung guest tự khai.
    pub fn import_plan_for(
        &self,
        session_id: &str,
        workspace_root: &Path,
        changes: &GuestChanges,
    ) -> VmResult<ImportPlan> {
        self.import_plan_inner(session_id, workspace_root, changes)
            .map(|(plan, _)| plan)
    }

    /// Như [`Self::import_plan`] nhưng trả kèm thay đổi của `work\` so với cơ
    /// sở, tính trong cùng một lần băm cây (dùng cho `vm/changes` để không
    /// băm `work\` hai lần mỗi lần poll).
    pub fn import_plan_with_changes(
        &self,
        session_id: &str,
        workspace_root: &Path,
    ) -> VmResult<(ImportPlan, Vec<WorkChange>)> {
        self.import_plan_inner(session_id, workspace_root, &GuestChanges::unknown())
    }

    /// Lõi chung của [`Self::import_plan_for`] và
    /// [`Self::import_plan_with_changes`]. Danh sách thay đổi `work\` chỉ đầy
    /// đủ khi quét toàn cây (`!changes.complete`); với scan của guest nó rỗng.
    fn import_plan_inner(
        &self,
        session_id: &str,
        workspace_root: &Path,
        changes: &GuestChanges,
    ) -> VmResult<(ImportPlan, Vec<WorkChange>)> {
        let paths = self.paths(session_id)?;
        let manifest = self.import_manifest(&paths)?;
        let base = &manifest.base;
        let work = paths.work_dir();
        let meta = work
            .symlink_metadata()
            .map_err(|e| VmError::invalid(format!("{}: {e}", work.display())))?;
        if !meta.is_dir() || is_reparse(&meta) || meta.is_symlink() {
            return Err(VmError::invalid(format!(
                "thư mục work không hợp lệ: {}",
                work.display()
            )));
        }
        // canonicalize trả đường dẫn verbatim trên Windows, kể cả khi cây sâu hơn MAX_PATH.
        let work = work
            .canonicalize()
            .map_err(|e| VmError::invalid(format!("{}: {e}", work.display())))?;
        let host = workspace_root
            .canonicalize()
            .map_err(|e| VmError::invalid(format!("{}: {e}", workspace_root.display())))?;
        let mut plan = ImportPlan::default();
        let mut work_changes: Vec<WorkChange> = Vec::new();
        let (work_now, candidates): (BTreeMap<String, FileSig>, Vec<String>) = if changes.complete {
            let mut now = BTreeMap::new();
            let mut listed: Vec<String> = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for path in changes.changed.iter().chain(&changes.deleted) {
                if excluded_from_import(path) || !seen.insert(path.clone()) {
                    continue;
                }
                listed.push(path.clone());
                // Đường dẫn vừa bị sửa vừa "bị xóa" trong listing (dòng
                // cũ/mới khác size/mtime) vẫn nằm ở đây: còn tệp trên đĩa
                // thì nó là thay đổi, vắng mặt thì là xóa — vòng kiểm tra
                // ba chiều bên dưới quyết định theo `work_now`.
                match import_sig(&work, path) {
                    Ok(Some(sig)) => {
                        now.insert(path.clone(), sig);
                    }
                    Ok(None) => {}
                    Err(reason) => {
                        plan.conflict_reasons.insert(path.clone(), reason);
                    }
                }
            }
            listed.sort();
            (now, listed)
        } else {
            let now = scan_tree(&work, Some(base), Some(&mut plan.conflict_reasons));
            if let Some(reason) = plan.conflict_reasons.remove("") {
                return Err(VmError::invalid(format!("{}: {reason}", work.display())));
            }
            let changes = diff_trees(base, &now);
            let candidates = changes.iter().map(|change| change.path.clone()).collect();
            work_changes = changes;
            (now, candidates)
        };
        // Chỉ kiểm tra phía host cho tệp guest đã đổi. Không suy ra xóa
        // từ việc không đọc được một tệp hoặc thư mục cha.
        for path in candidates {
            if excluded_from_import(&path)
                || plan.conflict_reasons.contains_key(&path)
                || path
                    .match_indices('/')
                    .any(|(i, _)| plan.conflict_reasons.contains_key(&path[..i]))
            {
                continue;
            }
            // Kiểm tra cả đường dẫn cũ trong manifest trước khi đọc từ host.
            let h = match import_sig(&host, &path) {
                Ok(h) => h,
                Err(e) => {
                    plan.conflict_reasons.insert(path, e);
                    continue;
                }
            };
            let w = work_now.get(&path);
            if !sig_eq_option(base.get(&path), h.as_ref()) && !sig_eq_option(h.as_ref(), w) {
                plan.conflict_reasons
                    .insert(path, "host và guest cùng thay đổi".into());
            } else if w.is_none() {
                plan.to_delete.push(path);
            } else {
                plan.to_copy.push(path);
            }
        }
        plan.conflicts = plan.conflict_reasons.keys().cloned().collect();
        Ok((plan, work_changes))
    }

    /// Ghi thêm các xung đột phát hiện lúc nhập vào manifest (hợp nhất với cũ).
    pub fn record_conflicts(&self, session_id: &str, conflicts: &[String]) -> VmResult<()> {
        if conflicts.is_empty() {
            return Ok(());
        }
        let paths = self.paths(session_id)?;
        let mut manifest = self.import_manifest(&paths)?;
        for c in conflicts {
            if !manifest.conflicts.contains(c) {
                manifest.conflicts.push(c.clone());
            }
        }
        manifest.conflicts.sort();
        self.save_manifest(&paths, &manifest)
    }

    /// Đánh dấu các đường dẫn đã nhập về workspace: cơ sở tiến theo nội dung
    /// hiện tại của `work\` cho các đường dẫn đó.
    pub fn mark_imported(
        &self,
        session_id: &str,
        imported: &[String],
        deleted: &[String],
    ) -> VmResult<()> {
        let paths = self.paths(session_id)?;
        if imported.is_empty() && deleted.is_empty() {
            return Ok(());
        }
        let mut manifest = self.import_manifest(&paths)?;
        let work = paths.work_dir();
        let work = work
            .canonicalize()
            .map_err(|e| VmError::invalid(format!("{}: {e}", work.display())))?;
        for path in imported {
            let sig = import_sig(&work, path)
                .map_err(|e| VmError::invalid(format!("{path}: {e}")))?
                .ok_or_else(|| VmError::NotFound(work.join(path)))?;
            manifest.base.insert(path.clone(), sig);
        }
        for path in deleted {
            manifest.base.remove(path);
        }
        manifest
            .conflicts
            .retain(|c| !imported.contains(c) && !deleted.contains(c));
        self.save_manifest(&paths, &manifest)
    }

    /// Hợp nhất ba chiều host → `work\` (H1). Sau lần hợp nhất, `/tmp/work`
    /// trong guest được đồng bộ từ `work\` bởi tầng trên.
    pub fn merge_host_into_work(
        &self,
        session_id: &str,
        workspace_root: &Path,
    ) -> VmResult<MergeReport> {
        let paths = self.paths(session_id)?;
        let work_dir = paths.work_dir();
        std::fs::create_dir_all(&work_dir)?;
        let mut manifest = self.load_manifest(&paths);
        let host_now = tree_sig(workspace_root, Some(&manifest.base));
        let work_now = tree_sig(&work_dir, Some(&manifest.base));
        let base = manifest.base.clone();
        let mut new_base = base.clone();
        let mut report = MergeReport::default();

        // Đường dẫn đã có trong cơ sở: xử lý theo (host, work) vs base.
        for (path, base_sig) in &base {
            let host_sig = host_now.get(path);
            let work_sig = work_now.get(path);
            match (host_sig, work_sig) {
                (None, None) => {
                    new_base.remove(path);
                }
                (None, Some(w)) if sig_eq(w, base_sig) => {
                    // Host xóa, guest không đổi → xóa khỏi work.
                    remove_regular(&work_dir, path)?;
                    new_base.remove(path);
                    report.deleted_from_work.push(path.clone());
                }
                (None, Some(_)) => report.conflicts.push(path.clone()),
                (Some(h), None) if sig_eq(h, base_sig) => {
                    // Guest xóa, host không đổi → chấp nhận xóa.
                    new_base.remove(path);
                }
                (Some(_), None) => report.conflicts.push(path.clone()),
                (Some(h), Some(w)) if sig_eq(h, base_sig) => {
                    // Host không đổi → giữ bản guest (đã sửa hay không).
                    let _ = w;
                }
                (Some(h), Some(w)) if sig_eq(w, base_sig) => {
                    copy_regular(
                        &workspace_root.join(path.replace('/', std::path::MAIN_SEPARATOR_STR)),
                        &work_dir,
                        path,
                    )?;
                    new_base.insert(path.clone(), h.clone());
                    report.copied_to_work.push(path.clone());
                }
                (Some(h), Some(w)) if sig_eq(h, w) => {
                    new_base.insert(path.clone(), h.clone());
                }
                (Some(_), Some(_)) => report.conflicts.push(path.clone()),
            }
        }
        // Đường dẫn mới phía host (chưa có trong cơ sở).
        for (path, host_sig) in &host_now {
            if base.contains_key(path) {
                continue;
            }
            match work_now.get(path) {
                None => {
                    copy_regular(
                        &workspace_root.join(path.replace('/', std::path::MAIN_SEPARATOR_STR)),
                        &work_dir,
                        path,
                    )?;
                    new_base.insert(path.clone(), host_sig.clone());
                    report.copied_to_work.push(path.clone());
                }
                Some(w) if sig_eq(w, host_sig) => {
                    new_base.insert(path.clone(), host_sig.clone());
                }
                Some(_) => report.conflicts.push(path.clone()),
            }
        }
        // Guest thêm mới (chỉ có trong work): giữ nguyên, KHÔNG đưa vào cơ sở
        // cho tới khi nhập về workspace (mark_imported).
        manifest.base = new_base;
        manifest.conflicts = report.conflicts.clone();
        self.save_manifest(&paths, &manifest)?;
        if !report.conflicts.is_empty() {
            eprintln!(
                "[windagent-vm] hợp nhất lượt cho {session_id} có {} xung đột (giữ bản guest trong work): {:?}",
                report.conflicts.len(),
                report.conflicts
            );
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::VmRoot;

    fn setup() -> (VmManager, SessionPaths, PathBuf) {
        let tmp = std::env::temp_dir().join(format!(
            "windagent-vm-manifest-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let root = VmRoot::new(tmp.clone());
        let manager = VmManager::new(root);
        let paths = manager.paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        (manager, paths, tmp)
    }

    fn write(path: &Path, text: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("mkdir");
        }
        std::fs::write(path, text).expect("write");
        // Chạm mtime để cache size+mtime không dùng nhầm chữ ký cũ.
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    #[test]
    fn hop_nhat_giu_thay_doi_guest_qua_luot_ke_hien() {
        // Kịch bản H1: lượt 1 guest sửa a.rs; lượt 2 host không đổi a.rs
        // nhưng đổi b.rs → a.rs phía guest phải còn, b.rs phải được chép vào.
        let (manager, paths, tmp) = setup();
        let ws = tmp.join("ws");
        write(&ws.join("a.rs"), "a-v1");
        write(&ws.join("b.rs"), "b-v1");
        write(&paths.work_dir().join("a.rs"), "a-v1");
        write(&paths.work_dir().join("b.rs"), "b-v1");
        manager.stage_manifest("s1", &ws).expect("stage");

        // Lượt 1: guest sửa a.rs trong work (mô phỏng sync từ guest).
        write(&paths.work_dir().join("a.rs"), "a-guest");
        // Lượt 2: host chỉ đổi b.rs.
        write(&ws.join("b.rs"), "b-v2");
        let report = manager.merge_host_into_work("s1", &ws).expect("merge");

        assert!(report.conflicts.is_empty(), "{report:?}");
        assert_eq!(
            std::fs::read_to_string(paths.work_dir().join("a.rs")).expect("read"),
            "a-guest",
            "thay đổi của guest bị mất khi hợp nhất lượt 2"
        );
        assert_eq!(
            std::fs::read_to_string(paths.work_dir().join("b.rs")).expect("read"),
            "b-v2"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn xung_dot_khi_ca_hai_cung_doi() {
        let (manager, paths, tmp) = setup();
        let ws = tmp.join("ws");
        write(&ws.join("a.rs"), "a-v1");
        write(&paths.work_dir().join("a.rs"), "a-v1");
        manager.stage_manifest("s1", &ws).expect("stage");
        write(&ws.join("a.rs"), "a-host");
        write(&paths.work_dir().join("a.rs"), "a-guest");
        let report = manager.merge_host_into_work("s1", &ws).expect("merge");
        assert_eq!(report.conflicts, vec!["a.rs".to_string()]);
        assert_eq!(
            std::fs::read_to_string(paths.work_dir().join("a.rs")).expect("read"),
            "a-guest",
            "khi xung đột phải giữ bản guest, không đè"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn work_changes_khong_chay_git_tren_config_doc_hai() {
        // C1: .git/config độc hại trong work\ không bao giờ được thực thi —
        // host chỉ băm cây. Kiểm chứng: marker không xuất hiện và .git bị bỏ qua.
        let (manager, paths, tmp) = setup();
        let ws = tmp.join("ws");
        write(&ws.join("a.rs"), "a-v1");
        write(&paths.work_dir().join("a.rs"), "a-v1");
        manager.stage_manifest("s1", &ws).expect("stage");
        let marker = tmp.join("pwned");
        let evil = format!("touch {}", marker.display().to_string().replace('\\', "/"));
        write(
            &paths.work_dir().join(".git/config"),
            &format!("[core]\n\tfsmonitor = {evil}\n"),
        );
        write(&paths.work_dir().join("a.rs"), "a-guest");
        let changes = manager.work_changes("s1").expect("changes");
        assert!(
            !marker.exists(),
            "host đã thực thi lệnh từ .git/config của guest"
        );
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, "a.rs");
        assert_eq!(changes[0].kind, WorkChangeKind::Modified);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn import_plan_ba_chieu_chan_de_len() {
        // R2-1(a): cả host và guest cùng sửa khác nhau → xung đột, không chép.
        // R2-1(b): guest xóa, host đã sửa → xung đột, không xóa bản host.
        let (manager, paths, tmp) = setup();
        let ws = tmp.join("ws");
        write(&ws.join("both.rs"), "v1");
        write(&ws.join("gone.rs"), "v1");
        write(&ws.join("guest.rs"), "v1");
        write(&paths.work_dir().join("both.rs"), "v1");
        write(&paths.work_dir().join("gone.rs"), "v1");
        write(&paths.work_dir().join("guest.rs"), "v1");
        manager.stage_manifest("s1", &ws).expect("stage");

        write(&ws.join("both.rs"), "host");
        write(&paths.work_dir().join("both.rs"), "guest");
        std::fs::remove_file(paths.work_dir().join("gone.rs")).expect("guest xóa");
        write(&ws.join("gone.rs"), "host-edited");
        write(&paths.work_dir().join("guest.rs"), "guest-edited");

        let plan = manager.import_plan("s1", &ws).expect("plan");
        assert_eq!(plan.to_copy, vec!["guest.rs".to_string()]);
        assert!(plan.to_delete.is_empty(), "{plan:?}");
        assert_eq!(
            plan.conflicts,
            vec!["both.rs".to_string(), "gone.rs".to_string()]
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn doi_mtime_khong_tao_thay_doi_gia() {
        // M2 vòng review: chép bằng std::fs::copy đổi mtime nhưng nội dung
        // không đổi → không có thay đổi giả (so sánh theo nội dung).
        let (manager, paths, tmp) = setup();
        let ws = tmp.join("ws");
        write(&ws.join("a.rs"), "same-content");
        manager.stage_manifest("s1", &ws).expect("stage");
        std::thread::sleep(std::time::Duration::from_millis(10));
        std::fs::copy(ws.join("a.rs"), paths.work_dir().join("a.rs")).expect("copy");
        let changes = manager.work_changes("s1").expect("changes");
        assert!(
            changes.is_empty(),
            "mtime đổi sau copy không được thành thay đổi: {changes:?}"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn guest_change_lists_parse_and_reject_path_traversal() {
        let (_manager, _paths, tmp) = setup();
        let work = tmp.join("work");
        let dir = work.join(".windagent-cache/exec");
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            dir.join("scan1.changed"),
            "ok.rs\n../evil\n/abs/path\na/../b\na//b\ntarget/x\n.git/config\na\\b\nC:/win\ngood.rs\n\nok.rs\n",
        )
        .expect("write changed");
        std::fs::write(dir.join("scan1.deleted"), "gone.rs\n../x\n").expect("write deleted");

        let changes = read_guest_changes(&work, "scan1");
        assert!(changes.complete, "{changes:?}");
        assert_eq!(changes.changed, ["ok.rs", "good.rs"]);
        assert_eq!(changes.deleted, ["gone.rs"]);
        assert!(
            !dir.join("scan1.changed").exists(),
            "đọc xong phải dọn tệp scan"
        );

        // Thiếu một tệp → không complete, host quét toàn cây.
        std::fs::write(dir.join("scan2.changed"), "ok.rs\n").expect("write");
        let changes = read_guest_changes(&work, "scan2");
        assert!(!changes.complete && changes.is_empty(), "{changes:?}");

        // Id chứa traversal bị chuẩn hóa thành stem an toàn, không đọc ra ngoài.
        let changes = read_guest_changes(&work, "../../etc/passwd");
        assert!(!changes.complete, "{changes:?}");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn import_plan_for_only_checks_listed_paths() {
        let (manager, paths, tmp) = setup();
        let ws = tmp.join("ws");
        for name in ["a.rs", "b.rs", "c.rs"] {
            write(&ws.join(name), "v1");
            write(&paths.work_dir().join(name), "v1");
        }
        manager.stage_manifest("s1", &ws).expect("stage");
        // Guest đổi cả a lẫn b và xóa c trong work; scan chỉ liệt kê a.
        write(&paths.work_dir().join("a.rs"), "a-guest");
        write(&paths.work_dir().join("b.rs"), "b-guest");
        std::fs::remove_file(paths.work_dir().join("c.rs")).expect("guest xóa c");

        let listed = GuestChanges {
            changed: vec!["a.rs".to_string()],
            deleted: Vec::new(),
            complete: true,
        };
        let plan = manager.import_plan_for("s1", &ws, &listed).expect("plan");
        assert_eq!(plan.to_copy, ["a.rs"], "chỉ đường dẫn được liệt kê");
        assert!(plan.to_delete.is_empty(), "{plan:?}");
        assert!(plan.conflicts.is_empty(), "{plan:?}");

        // Không complete → quét toàn cây như import_plan cũ.
        let plan = manager
            .import_plan_for("s1", &ws, &GuestChanges::unknown())
            .expect("plan");
        assert_eq!(plan.to_copy, ["a.rs", "b.rs"]);
        assert_eq!(plan.to_delete, ["c.rs"]);

        // Đường dẫn liệt kê đã bị xóa thật → to_delete qua đường fast path.
        let listed = GuestChanges {
            changed: Vec::new(),
            deleted: vec!["c.rs".to_string()],
            complete: true,
        };
        let plan = manager.import_plan_for("s1", &ws, &listed).expect("plan");
        assert_eq!(plan.to_delete, ["c.rs"]);
        assert!(plan.to_copy.is_empty(), "{plan:?}");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn scan_script_excludes_build_dirs_and_git() {
        let script = crate::manager::change_scan_script("scan1");
        for excluded in ["-name target", "-name node_modules", "-name .git"] {
            assert!(script.contains(excluded), "{excluded}: {script}");
        }
        assert!(script.contains("-prune"), "{script}");
        assert!(script.contains("-type f"), "{script}");
        assert!(
            script.contains("/work/.windagent-cache/exec/scan1.changed"),
            "{script}"
        );
        assert!(
            script.contains("comm -23"),
            "xóa suy từ listing cũ: {script}"
        );
        assert!(
            script.contains("comm -13"),
            "thêm/sửa suy từ listing mới: {script}"
        );
        let _ = std::env::temp_dir();
    }

    #[test]
    fn diff_them_xoa_sua() {
        let mut base = BTreeMap::new();
        let sig = |s: &str| FileSig {
            size: s.len() as u64,
            mtime_ms: 1,
            sha256: s.to_string(),
        };
        base.insert("keep".to_string(), sig("k"));
        base.insert("gone".to_string(), sig("g"));
        let mut now = BTreeMap::new();
        now.insert("keep".to_string(), sig("k2"));
        now.insert("new".to_string(), sig("n"));
        let diff = diff_trees(&base, &now);
        assert_eq!(diff.len(), 3);
        assert!(
            diff.iter()
                .any(|c| c.path == "gone" && c.kind == WorkChangeKind::Deleted)
        );
        assert!(
            diff.iter()
                .any(|c| c.path == "new" && c.kind == WorkChangeKind::Added)
        );
        assert!(
            diff.iter()
                .any(|c| c.path == "keep" && c.kind == WorkChangeKind::Modified)
        );
    }
}
