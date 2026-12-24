//! Đóng gói mã workspace đưa vào máy ảo guest và nhập thay đổi từ guest về
//! host qua ChangeSet ba chiều (G7 P6 · ADR-G7-005 quyết định 6–7, REQ-G7-010,
//! TC-G7-012).
//!
//! Ranh giới an toàn bắt buộc (kế thừa bài học C1 từ G6):
//! - Host KHÔNG bao giờ chạy `git` trên bất kỳ dữ liệu nào do guest kiểm soát
//!   (module này không gọi `Command` ở bất cứ đường nào).
//! - Host KHÔNG bao giờ đi theo symlink hay NTFS reparse point, không mount
//!   hay ghi tệp tạm vào thư mục guest có quyền ghi.
//! - Mọi đường dẫn không an toàn (`..`, tuyệt đối, dấu `\`, dấu `:`/ADS, tên
//!   thiết bị dành riêng của Windows, `.git/`, thư mục bỏ qua) bị loại bỏ có
//!   lý do trước khi chạm tới hệ thống tệp của host.
//! - Tệp `symlink`, `special`, nhị phân, > 16 MiB, sai hash hoặc xung đột ba
//!   chiều đều trở thành xung đột có lý do, không ghi đè workspace host.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use ignore::WalkBuilder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use windagent_agent_api::guest::{
    GUEST_EXPORT_MAX_FILE_BYTES, GuestBaseFile, GuestChangeChunk, GuestChangeEntry,
    GuestChangeKind, GuestChangesExportResult,
};
use windagent_policy::{CanonicalPath, is_secret_path};
use windagent_text::decode_base64;
use windagent_types::{ChangeSetId, SessionId, ToolCallId, TurnId, VersionToken};
use windagent_workspace::{ChangeSet, ChangeSetDraft, Edit, Workspace};
use windagent_workspace_api::ChangeSource;

/// Các thư mục luôn bị loại khỏi gói workspace và đường nhập về host.
pub const PACK_SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".windagent",
    ".windagent-cache",
    ".windagent-synced",
];

/// Lỗi thao tác đóng gói/nhập mã vào ra máy ảo.
#[derive(Debug)]
pub enum GuestIoError {
    Invalid(String),
    Io { context: String, source: io::Error },
    Workspace(String),
}

impl GuestIoError {
    fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }

    fn io(context: impl Into<String>, source: io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }
}

impl fmt::Display for GuestIoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(msg) => write!(f, "{msg}"),
            Self::Io { context, source } => write!(f, "{context}: {source}"),
            Self::Workspace(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for GuestIoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Tùy chọn đóng gói workspace trên host để đưa vào máy ảo guest.
#[derive(Debug, Clone)]
pub struct PackOptions {
    /// Kèm thư mục `.git/` vào gói tar để guest giữ lịch sử git (mặc định: `true`).
    /// Các tệp trong `.git/` KHÔNG được đưa vào `PackManifest.files`.
    pub include_git: bool,
    /// Danh sách thư mục bí mật bổ sung (ngoài `SECRET_DIRS` mặc định của
    /// workspace) theo quy tắc `windagent_policy::is_secret_path`.
    pub secret_dirs: Vec<PathBuf>,
    /// Mã định danh cơ sở tùy chọn; nếu `None`, tự sinh UUID v4.
    pub base_id: Option<String>,
}

impl Default for PackOptions {
    fn default() -> Self {
        Self {
            include_git: true,
            secret_dirs: Vec::new(),
            base_id: None,
        }
    }
}

/// Một bản ghi tệp trong [`PackManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackFileEntry {
    pub rel_path: String,
    pub sha256: String,
    pub size: u64,
}

/// Manifest cơ sở lưu phía host (ngoài mọi share) dùng làm gốc cho so sánh ba
/// chiều khi nhập thay đổi từ guest về workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackManifest {
    pub base_id: String,
    pub files: Vec<PackFileEntry>,
}

impl PackManifest {
    /// Chuyển sang danh sách `base_files` gửi kèm yêu cầu RPC `changes/export`.
    #[must_use]
    pub fn to_base_files(&self) -> Vec<GuestBaseFile> {
        self.files
            .iter()
            .map(|entry| GuestBaseFile {
                rel: entry.rel_path.clone(),
                sha256: entry.sha256.clone(),
            })
            .collect()
    }

    #[must_use]
    pub fn as_map(&self) -> BTreeMap<&str, &PackFileEntry> {
        self.files
            .iter()
            .map(|entry| (entry.rel_path.as_str(), entry))
            .collect()
    }
}

/// Lệnh chạy trong guest để giải nén tar từ stdin (P5 chuyển qua guestd).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestUnpackCommand {
    /// Argv truyền cho guestd (`["/bin/sh", "-c", "mkdir -p -- \"$1\" && tar -x -C \"$1\" --no-same-owner", "--", <work>]`).
    pub argv: Vec<String>,
    /// Dữ liệu tar ustar đưa vào stdin của lệnh.
    pub stdin_bytes: Vec<u8>,
    /// Manifest cơ sở lưu phía host tương ứng với `stdin_bytes`.
    pub manifest: PackManifest,
}

/// Dữ liệu guest xuất ra từ RPC `changes/export` (bảng metadata + các khối base64).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuestExportData {
    pub entries: Vec<GuestChangeEntry>,
    pub chunks: Vec<GuestChangeChunk>,
}

impl GuestExportData {
    #[must_use]
    pub fn from_rpc(result: GuestChangesExportResult, chunks: Vec<GuestChangeChunk>) -> Self {
        Self {
            entries: result.entries,
            chunks,
        }
    }
}

/// Thông tin quy nguồn cho ChangeSet khi nhập từ guest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuestImportOrigin {
    pub session_id: Option<SessionId>,
    pub turn_id: Option<TurnId>,
    pub tool_call_id: Option<ToolCallId>,
}

/// Báo cáo kết quả nhập thay đổi từ guest về workspace host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuestImportReport {
    /// ID ChangeSet đã commit (`None` nếu không có tệp nào hợp lệ để áp).
    pub changeset_id: Option<ChangeSetId>,
    /// Các đường dẫn đã tạo hoặc cập nhật thành công qua ChangeSet.
    pub applied: Vec<String>,
    /// Các đường dẫn đã xóa thành công qua ChangeSet.
    pub deleted: Vec<String>,
    /// Các đường dẫn xung đột (kèm lý do) — KHÔNG ghi đè trên host.
    pub conflicts: BTreeMap<String, String>,
    /// Các đường dẫn bị loại bỏ do không an toàn hoặc thuộc vùng cấm (kèm lý do).
    pub rejected: BTreeMap<String, String>,
    /// Bản manifest cơ sở sau khi cập nhật các tệp đã áp/xóa thành công.
    pub updated_base: PackManifest,
}

fn is_reparse(meta: &Metadata) -> bool {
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

fn file_mtime_secs(meta: &Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn file_tar_mode(meta: &Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m = meta.permissions().mode() & 0o7777;
        if m == 0 { 0o644 } else { m }
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0o644
    }
}

fn is_pack_skip_dir_name(name: &str) -> bool {
    PACK_SKIP_DIRS
        .iter()
        .any(|dir| name.eq_ignore_ascii_case(dir))
        || name.contains(".wa-tmp-")
}

fn build_secret_dirs(root: &Path, extra: &[PathBuf]) -> Vec<CanonicalPath> {
    let mut dirs = Vec::with_capacity(windagent_workspace::paths::SECRET_DIRS.len() + extra.len());
    for name in windagent_workspace::paths::SECRET_DIRS {
        dirs.push(CanonicalPath::new(&root.join(name).to_string_lossy()));
    }
    for dir in extra {
        let joined = if dir.is_absolute() {
            dir.clone()
        } else {
            root.join(dir)
        };
        dirs.push(CanonicalPath::new(&joined.to_string_lossy()));
    }
    dirs
}

fn is_secret_for_pack(abs_path: &Path, secret_dirs: &[CanonicalPath]) -> bool {
    if windagent_workspace::paths::is_secret_file(abs_path) {
        return true;
    }
    let abs_str = abs_path.to_string_lossy();
    is_secret_path(&abs_str, secret_dirs)
}

/// Đóng gói workspace tại `root` thành luồng tar ustar ghi vào `writer`, đồng
/// thời trả [`PackManifest`] làm cơ sở cho so sánh ba chiều khi nhập về.
///
/// Bao gồm mọi tệp tracked + untracked không bị `.gitignore` bỏ qua (dùng
/// crate `ignore`, không gọi `git`), bỏ tệp bí mật theo quy tắc policy/workspace
/// (`.env*`, khóa, `secret_dirs`), bỏ `target/`, `node_modules/`, `.windagent/`,
/// `.windagent-cache/`. Không bao giờ đi theo hoặc đóng gói symlink.
pub fn pack_workspace_to_writer<W: Write>(
    root: &Path,
    opts: &PackOptions,
    writer: W,
) -> Result<PackManifest, GuestIoError> {
    let root_meta = fs::symlink_metadata(root)
        .map_err(|e| GuestIoError::io(format!("đọc metadata workspace {}", root.display()), e))?;
    if root_meta.file_type().is_symlink() || is_reparse(&root_meta) || !root_meta.is_dir() {
        return Err(GuestIoError::invalid(format!(
            "thư mục workspace không hợp lệ: {}",
            root.display()
        )));
    }
    let canonical_root = root
        .canonicalize()
        .map_err(|e| GuestIoError::io(format!("chuẩn hóa đường dẫn {}", root.display()), e))?;
    let secret_dirs = build_secret_dirs(&canonical_root, &opts.secret_dirs);

    // 1. Quét cây workspace theo luật `.gitignore` (không đi theo symlink).
    let mut workspace_files: Vec<(String, PathBuf)> = Vec::new();
    let mut builder = WalkBuilder::new(&canonical_root);
    builder
        .hidden(false)
        .git_ignore(true)
        .git_exclude(true)
        .git_global(false)
        .ignore(false)
        .parents(false)
        .require_git(false)
        .follow_links(false)
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            let name = entry.file_name().to_string_lossy();
            let is_dir = entry.file_type().is_some_and(|ft| ft.is_dir());
            if is_dir && is_pack_skip_dir_name(&name) {
                return false;
            }
            // Không đi vào symlink/reparse point.
            if entry.path_is_symlink() {
                return false;
            }
            if let Ok(meta) = fs::symlink_metadata(entry.path())
                && (meta.file_type().is_symlink() || is_reparse(&meta))
            {
                return false;
            }
            true
        });

    for item in builder.build() {
        let entry = item.map_err(|e| {
            GuestIoError::invalid(format!("lỗi duyệt workspace {}: {e}", root.display()))
        })?;
        if entry.depth() == 0 {
            continue;
        }
        let abs_path = entry.path();
        let meta = match fs::symlink_metadata(abs_path) {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() || is_reparse(&meta) || !meta.is_file() {
            continue;
        }
        if is_secret_for_pack(abs_path, &secret_dirs) {
            continue;
        }
        let Ok(rel_path) = abs_path.strip_prefix(&canonical_root) else {
            continue;
        };
        let rel = rel_path.to_string_lossy().replace('\\', "/");
        if rel.is_empty()
            || rel
                .split('/')
                .any(|part| is_pack_skip_dir_name(part) || part.eq_ignore_ascii_case(".git"))
        {
            continue;
        }
        workspace_files.push((rel, abs_path.to_path_buf()));
    }
    workspace_files.sort_by(|a, b| a.0.cmp(&b.0));

    // 2. Nếu `include_git`, gom các tệp thường trong `.git/` (chỉ ghi vào tar,
    //    KHÔNG đưa vào `PackManifest.files`).
    let mut git_files: Vec<(String, PathBuf)> = Vec::new();
    if opts.include_git {
        let git_dir = canonical_root.join(".git");
        if let Ok(meta) = fs::symlink_metadata(&git_dir)
            && !meta.file_type().is_symlink()
            && !is_reparse(&meta)
            && meta.is_dir()
        {
            collect_regular_files_raw(&canonical_root, &git_dir, &secret_dirs, &mut git_files)?;
            git_files.sort_by(|a, b| a.0.cmp(&b.0));
        }
    }

    // 3. Ghi toàn bộ thư mục cha và tệp vào luồng tar ustar, vừa ghi vừa băm SHA-256.
    let mut tar = UstarWriter::new(writer);
    let mut emitted_dirs: BTreeSet<String> = BTreeSet::new();
    let mut manifest_files: Vec<PackFileEntry> = Vec::with_capacity(workspace_files.len());

    for (rel, abs_path) in workspace_files {
        emit_parent_dirs(&mut tar, &rel, &mut emitted_dirs)?;
        let (sha256, size) = write_regular_file_to_tar(&mut tar, &rel, &abs_path)?;
        manifest_files.push(PackFileEntry {
            rel_path: rel,
            sha256,
            size,
        });
    }

    for (rel, abs_path) in git_files {
        emit_parent_dirs(&mut tar, &rel, &mut emitted_dirs)?;
        let _ = write_regular_file_to_tar(&mut tar, &rel, &abs_path)?;
    }

    tar.finish()
        .map_err(|e| GuestIoError::io("kết thúc luồng tar", e))?;

    Ok(PackManifest {
        base_id: opts
            .base_id
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
        files: manifest_files,
    })
}

/// Đóng gói workspace tại `root` thành `(tar_bytes, PackManifest)`.
pub fn pack_workspace(
    root: &Path,
    opts: &PackOptions,
) -> Result<(Vec<u8>, PackManifest), GuestIoError> {
    let mut buf = Vec::new();
    let manifest = pack_workspace_to_writer(root, opts, &mut buf)?;
    Ok((buf, manifest))
}

fn collect_regular_files_raw(
    canonical_root: &Path,
    start_dir: &Path,
    secret_dirs: &[CanonicalPath],
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), GuestIoError> {
    let mut stack = vec![start_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir)
            .map_err(|e| GuestIoError::io(format!("đọc thư mục {}", dir.display()), e))?;
        for item in entries {
            let entry = item.map_err(|e| {
                GuestIoError::io(format!("đọc mục trong thư mục {}", dir.display()), e)
            })?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path)
                .map_err(|e| GuestIoError::io(format!("đọc metadata {}", path.display()), e))?;
            if meta.file_type().is_symlink() || is_reparse(&meta) {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
                continue;
            }
            if !meta.is_file() || is_secret_for_pack(&path, secret_dirs) {
                continue;
            }
            if let Ok(rel) = path.strip_prefix(canonical_root) {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if !rel_str.is_empty() {
                    out.push((rel_str, path));
                }
            }
        }
    }
    Ok(())
}

fn emit_parent_dirs<W: Write>(
    tar: &mut UstarWriter<W>,
    rel: &str,
    emitted: &mut BTreeSet<String>,
) -> Result<(), GuestIoError> {
    let mut prefix = String::new();
    let parts: Vec<&str> = rel.split('/').collect();
    if parts.len() <= 1 {
        return Ok(());
    }
    for part in &parts[..parts.len() - 1] {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(part);
        if emitted.insert(prefix.clone()) {
            tar.write_dir(&prefix, 0o755, 0)
                .map_err(|e| GuestIoError::io(format!("ghi mục thư mục tar `{prefix}`"), e))?;
        }
    }
    Ok(())
}

fn write_regular_file_to_tar<W: Write>(
    tar: &mut UstarWriter<W>,
    rel: &str,
    abs_path: &Path,
) -> Result<(String, u64), GuestIoError> {
    let meta = fs::symlink_metadata(abs_path)
        .map_err(|e| GuestIoError::io(format!("đọc metadata `{rel}`"), e))?;
    if meta.file_type().is_symlink() || is_reparse(&meta) || !meta.is_file() {
        return Err(GuestIoError::invalid(format!(
            "tệp `{rel}` không còn là tệp thường khi đóng gói"
        )));
    }
    let mut file =
        File::open(abs_path).map_err(|e| GuestIoError::io(format!("mở tệp `{rel}`"), e))?;
    let opened_meta = file
        .metadata()
        .map_err(|e| GuestIoError::io(format!("đọc metadata mở `{rel}`"), e))?;
    let size = opened_meta.len();
    let mode = file_tar_mode(&opened_meta);
    let mtime = file_mtime_secs(&opened_meta);

    let sha256 = tar
        .write_file_from_reader(rel, &mut file, size, mode, mtime)
        .map_err(|e| GuestIoError::io(format!("ghi tệp `{rel}` vào tar"), e))?;
    Ok((sha256, size))
}

// ---------------------------------------------------------------------------
// Dựng lệnh giải nén tar trong guest (Yêu cầu 4)
// ---------------------------------------------------------------------------

/// Dựng argv cho guest để tạo thư mục `guest_work_dir` và giải nén luồng tar
/// từ stdin: `mkdir -p <work> && tar -x -C <work> --no-same-owner`.
///
/// Truyền đường dẫn qua tham số vị trí `$1` để tránh lỗi shell-injection.
pub fn build_guest_unpack_argv(guest_work_dir: &str) -> Result<Vec<String>, GuestIoError> {
    if guest_work_dir.is_empty() || guest_work_dir.contains('\0') {
        return Err(GuestIoError::invalid(
            "đường dẫn thư mục làm việc trong guest rỗng hoặc chứa byte NUL",
        ));
    }
    if !guest_work_dir.starts_with('/') {
        return Err(GuestIoError::invalid(format!(
            "đường dẫn thư mục làm việc trong guest phải tuyệt đối dạng POSIX: `{guest_work_dir}`"
        )));
    }
    if guest_work_dir.split('/').any(|part| part == "..") {
        return Err(GuestIoError::invalid(format!(
            "đường dẫn thư mục làm việc trong guest không được chứa `..`: `{guest_work_dir}`"
        )));
    }
    Ok(vec![
        "/bin/sh".to_string(),
        "-c".to_string(),
        "mkdir -p -- \"$1\" && tar -x -C \"$1\" --no-same-owner".to_string(),
        "--".to_string(),
        guest_work_dir.to_string(),
    ])
}

/// Đóng gói workspace và dựng sẵn lệnh giải nén trong guest (`argv` + tar bytes
/// + `PackManifest`). Việc truyền qua guestd do P5 thực hiện.
pub fn pack_workspace_for_guest(
    root: &Path,
    guest_work_dir: &str,
    opts: &PackOptions,
) -> Result<GuestUnpackCommand, GuestIoError> {
    let argv = build_guest_unpack_argv(guest_work_dir)?;
    let (stdin_bytes, manifest) = pack_workspace(root, opts)?;
    Ok(GuestUnpackCommand {
        argv,
        stdin_bytes,
        manifest,
    })
}

// ---------------------------------------------------------------------------
// Nhập thay đổi từ guest về workspace host qua ChangeSet ba chiều (Yêu cầu 3)
// ---------------------------------------------------------------------------

/// Kiểm tra đường dẫn tương đối do guest gửi về. Mọi đường dẫn không an toàn
/// đều bị loại bỏ có lý do trước khi chạm tới hệ thống tệp host.
pub fn validate_guest_import_path(rel: &str) -> Result<(), String> {
    if rel.is_empty() || rel.contains('\0') {
        return Err("đường dẫn rỗng hoặc chứa byte NUL".into());
    }
    if rel.contains('\\') {
        return Err("đường dẫn chứa dấu gạch chéo ngược '\\'".into());
    }
    if rel.starts_with('/') || Path::new(rel).is_absolute() {
        return Err("đường dẫn tuyệt đối bị từ chối".into());
    }
    if rel.contains(':') {
        return Err("đường dẫn chứa dấu ':' (ADS hoặc tiền tố ổ đĩa Windows)".into());
    }
    for part in rel.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err("đường dẫn chứa thành phần rỗng, '.' hoặc '..'".into());
        }
        if part.eq_ignore_ascii_case(".git") {
            return Err("đường dẫn trong .git/ bị cấm nhập về host".into());
        }
        if is_pack_skip_dir_name(part) {
            return Err(format!("đường dẫn thuộc thư mục bị loại trừ `{part}`"));
        }
        if windagent_platform::fs::is_device_name(part) {
            return Err(format!(
                "tên thiết bị dành riêng của Windows `{part}` bị từ chối"
            ));
        }
        if part.ends_with('.') || part.ends_with(' ') {
            return Err(format!(
                "thành phần đường dẫn `{part}` kết thúc bằng dấu chấm hoặc khoảng trắng"
            ));
        }
    }
    if windagent_vm::manifest::excluded_from_import(rel) {
        return Err("đường dẫn thuộc thư mục cache/bỏ qua khi nhập".into());
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct HostFileState {
    sha256: String,
    size: u64,
}

/// Kiểm tra trạng thái hiện tại của `rel` trên host mà KHÔNG đi theo symlink
/// hoặc NTFS reparse point ở bất kỳ thành phần nào trên đường dẫn.
fn inspect_host_file(root: &Path, rel: &str) -> Result<Option<HostFileState>, String> {
    let mut cur = root.to_path_buf();
    let mut parts = rel.split('/').peekable();
    while let Some(part) = parts.next() {
        cur.push(part);
        let meta = match fs::symlink_metadata(&cur) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(format!("không đọc được metadata đích: {err}")),
        };
        if meta.file_type().is_symlink() || is_reparse(&meta) {
            return Err("đích hoặc thư mục cha trên host là symlink/reparse point".into());
        }
        if parts.peek().is_some() {
            if !meta.is_dir() {
                return Err("thư mục cha trên host không phải thư mục".into());
            }
        } else {
            if !meta.is_file() {
                return Err("đích trên host không phải tệp thường".into());
            }
            if meta.len() > GUEST_EXPORT_MAX_FILE_BYTES {
                return Err("tệp đích trên host vượt giới hạn 16 MiB".into());
            }
            if cfg!(windows) && meta.permissions().readonly() {
                return Err("tệp đích trên host ở trạng thái chỉ đọc".into());
            }
            let sha256 = hash_file_streaming(&cur)
                .map_err(|err| format!("không đọc được tệp đích trên host: {err}"))?;
            return Ok(Some(HostFileState {
                sha256,
                size: meta.len(),
            }));
        }
    }
    Ok(None)
}

fn hash_file_streaming(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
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

fn sha256_bytes(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn same_sig(a: Option<(&str, u64)>, b: Option<(&str, u64)>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some((ha, sa)), Some((hb, sb))) => sa == sb && ha.eq_ignore_ascii_case(hb),
        _ => false,
    }
}

fn reassemble_chunks(
    entry: &GuestChangeEntry,
    chunks: &[&GuestChangeChunk],
) -> Result<Vec<u8>, String> {
    if entry.size.get() > GUEST_EXPORT_MAX_FILE_BYTES {
        return Err(format!(
            "tệp vượt giới hạn 16 MiB ({} byte)",
            entry.size.get()
        ));
    }
    if entry.content_omitted {
        return Err("guest không gửi nội dung tệp (content_omitted)".into());
    }
    if chunks.is_empty() {
        if entry.size.get() == 0 {
            return Ok(Vec::new());
        }
        return Err("thiếu các khối nội dung (changes/chunk) từ guest".into());
    }

    let mut ordered: Vec<&GuestChangeChunk> = chunks.to_vec();
    ordered.sort_by_key(|c| c.chunk_index.get());

    let mut out = Vec::with_capacity(entry.size.get().min(1024 * 1024) as usize);
    let mut saw_eof = false;
    for (expected_idx, chunk) in ordered.iter().enumerate() {
        if saw_eof {
            return Err("nhận thêm khối dữ liệu sau cờ eof".into());
        }
        if chunk.chunk_index.get() != expected_idx as u64 {
            return Err(format!(
                "thứ tự chunk không liên tục (kỳ vọng {expected_idx}, nhận {})",
                chunk.chunk_index.get()
            ));
        }
        let decoded = decode_base64(&chunk.data_base64)
            .map_err(|reason| format!("khối base64 không hợp lệ: {reason}"))?;
        let next_len = (out.len() as u64).saturating_add(decoded.len() as u64);
        if next_len > GUEST_EXPORT_MAX_FILE_BYTES {
            return Err("tổng kích thước khối vượt giới hạn 16 MiB".into());
        }
        out.extend_from_slice(&decoded);
        if chunk.eof {
            saw_eof = true;
        }
    }
    if !saw_eof {
        return Err("luồng chunk thiếu cờ kết thúc eof".into());
    }
    if out.len() as u64 != entry.size.get() {
        return Err(format!(
            "kích thước giải mã ({} byte) không khớp metadata ({} byte)",
            out.len(),
            entry.size.get()
        ));
    }
    let actual_sha = sha256_bytes(&out);
    if let Some(expected_sha) = &entry.sha256
        && !expected_sha.eq_ignore_ascii_case(&actual_sha)
    {
        return Err("mã băm SHA-256 không khớp nội dung giải mã".into());
    }
    Ok(out)
}

fn host_version_token(
    workspace: &Workspace,
    rel: &str,
    allow_binary: bool,
) -> Result<VersionToken, String> {
    let resolved = windagent_workspace::resolve(workspace, rel, None).map_err(|e| e.to_string())?;
    match windagent_workspace::read_text(workspace, &resolved).map_err(|e| e.to_string())? {
        windagent_workspace::ReadResult::Text(read) => Ok(read.version),
        windagent_workspace::ReadResult::Binary(bin) if allow_binary => Ok(bin.version),
        windagent_workspace::ReadResult::Binary(_) => Err("tệp đích trên host là nhị phân".into()),
    }
}

fn merge_drafts(
    drafts: Vec<ChangeSetDraft>,
    origin: &GuestImportOrigin,
) -> Result<ChangeSet, String> {
    let mut iter = drafts.into_iter();
    let mut changeset = iter
        .next()
        .ok_or_else(|| "không có thao tác hợp lệ để tạo ChangeSet".to_string())?
        .build()
        .map_err(|e| e.to_string())?;
    for draft in iter {
        changeset
            .ops
            .extend(draft.build().map_err(|e| e.to_string())?.ops);
    }
    changeset.source = ChangeSource::Agent;
    changeset.session_id = origin.session_id.clone();
    changeset.turn_id = origin.turn_id.clone();
    changeset.tool_call_id = origin.tool_call_id.clone();
    Ok(changeset)
}

/// Nhập thay đổi do `changes/export` của guest trả về vào `workspace` bằng
/// so sánh ba chiều (cơ sở `base` / host hiện tại / guest) và commit một
/// `ChangeSet` duy nhất (nguồn `Agent`, gắn `session_id`).
pub async fn import_guest_changes(
    workspace: &Arc<Workspace>,
    session_id: Option<SessionId>,
    base: &PackManifest,
    changes: &GuestExportData,
) -> Result<GuestImportReport, GuestIoError> {
    import_guest_changes_with_origin(
        workspace,
        GuestImportOrigin {
            session_id,
            turn_id: None,
            tool_call_id: None,
        },
        base,
        changes,
    )
    .await
}

/// Phiên bản đầy đủ của [`import_guest_changes`] cho phép gắn thêm `turn_id`
/// và `tool_call_id` vào `ChangeSet`.
pub async fn import_guest_changes_with_origin(
    workspace: &Arc<Workspace>,
    origin: GuestImportOrigin,
    base: &PackManifest,
    changes: &GuestExportData,
) -> Result<GuestImportReport, GuestIoError> {
    let mut base_map: BTreeMap<String, PackFileEntry> = base
        .files
        .iter()
        .map(|entry| (entry.rel_path.clone(), entry.clone()))
        .collect();

    let mut chunks_by_rel: HashMap<&str, Vec<&GuestChangeChunk>> = HashMap::new();
    for chunk in &changes.chunks {
        chunks_by_rel
            .entry(chunk.rel.as_str())
            .or_default()
            .push(chunk);
    }

    let mut rejected: BTreeMap<String, String> = BTreeMap::new();
    let mut conflicts: BTreeMap<String, String> = BTreeMap::new();
    let mut seen_ci: HashSet<String> = HashSet::new();

    let mut drafts: Vec<ChangeSetDraft> = Vec::new();
    let mut applied: Vec<String> = Vec::new();
    let mut deleted: Vec<String> = Vec::new();

    for entry in &changes.entries {
        // 1. Kiểm tra an toàn đường dẫn TRƯỚC khi chạm tới hệ thống tệp.
        if let Err(reason) = validate_guest_import_path(&entry.rel) {
            rejected.insert(entry.rel.clone(), reason);
            continue;
        }
        if !seen_ci.insert(entry.rel.to_ascii_lowercase()) {
            conflicts.insert(
                entry.rel.clone(),
                "đường dẫn trùng lặp (không phân biệt hoa/thường)".into(),
            );
            continue;
        }

        // 2. Xử lý các loại tệp không được phép nhập (`symlink`, `special`).
        match entry.kind {
            GuestChangeKind::Symlink => {
                conflicts.insert(
                    entry.rel.clone(),
                    "guest báo symlink (không cho phép nhập symlink về host)".into(),
                );
                continue;
            }
            GuestChangeKind::Special => {
                conflicts.insert(
                    entry.rel.clone(),
                    "guest báo tệp đặc biệt (không phải tệp thường)".into(),
                );
                continue;
            }
            GuestChangeKind::Added | GuestChangeKind::Modified | GuestChangeKind::Deleted => {}
        }

        // 3. Nếu thêm/sửa, kiểm tra kích thước, ghép khối base64, kiểm tra nhị phân/UTF-8.
        let guest_payload: Option<(String, String, u64)> = match entry.kind {
            GuestChangeKind::Deleted => None,
            GuestChangeKind::Added | GuestChangeKind::Modified => {
                let entry_chunks = chunks_by_rel
                    .get(entry.rel.as_str())
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let bytes = match reassemble_chunks(entry, entry_chunks) {
                    Ok(bytes) => bytes,
                    Err(reason) => {
                        conflicts.insert(entry.rel.clone(), reason);
                        continue;
                    }
                };
                if bytes.contains(&0) {
                    conflicts.insert(
                        entry.rel.clone(),
                        "tệp nhị phân (chứa byte NUL) không nhập tự động".into(),
                    );
                    continue;
                }
                let sha = sha256_bytes(&bytes);
                let size = bytes.len() as u64;
                let text = match String::from_utf8(bytes) {
                    Ok(text) => text,
                    Err(_) => {
                        conflicts.insert(
                            entry.rel.clone(),
                            "tệp nhị phân hoặc không phải UTF-8".into(),
                        );
                        continue;
                    }
                };
                Some((text, sha, size))
            }
            GuestChangeKind::Symlink | GuestChangeKind::Special => unreachable!(),
        };

        // 4. Đọc trạng thái host hiện tại (KHÔNG đi theo symlink/reparse).
        let host_now = match inspect_host_file(workspace.root(), &entry.rel) {
            Ok(state) => state,
            Err(reason) => {
                conflicts.insert(entry.rel.clone(), reason);
                continue;
            }
        };

        // 5. So sánh ba chiều: base / host_now / guest.
        let base_entry = base_map.get(&entry.rel);
        let base_sig = base_entry.map(|b| (b.sha256.as_str(), b.size));
        let host_sig = host_now.as_ref().map(|h| (h.sha256.as_str(), h.size));
        let guest_sig = guest_payload
            .as_ref()
            .map(|(_, sha, size)| (sha.as_str(), *size));

        // Host và guest đã giống hệt nhau: không cần áp, cập nhật cơ sở.
        if same_sig(host_sig, guest_sig) {
            match host_now {
                Some(h) => {
                    base_map.insert(
                        entry.rel.clone(),
                        PackFileEntry {
                            rel_path: entry.rel.clone(),
                            sha256: h.sha256,
                            size: h.size,
                        },
                    );
                }
                None => {
                    base_map.remove(&entry.rel);
                }
            }
            continue;
        }

        // Host đã thay đổi so với cơ sở và khác bản guest → xung đột ba chiều.
        if !same_sig(base_sig, host_sig) {
            let reason = match (base_sig, host_sig, guest_sig) {
                (Some(_), Some(_), None) => "xung đột ba chiều: guest xóa nhưng host đã sửa đổi",
                (Some(_), None, Some(_)) => "xung đột ba chiều: host đã xóa nhưng guest đã sửa đổi",
                (None, Some(_), Some(_)) => {
                    "xung đột ba chiều: cả host và guest cùng tạo tệp khác nhau"
                }
                _ => "xung đột ba chiều: cả host và guest cùng sửa đổi khác nhau",
            };
            conflicts.insert(entry.rel.clone(), reason.into());
            continue;
        }

        // Host không đổi so với cơ sở, guest đổi → dựng op ChangeSetDraft.
        let draft = ChangeSetDraft::new(Arc::clone(workspace))
            .source(ChangeSource::Agent)
            .session(origin.session_id.clone())
            .turn(origin.turn_id.clone())
            .tool_call(origin.tool_call_id.clone());

        match (host_now, guest_payload) {
            (Some(_), None) => {
                // Guest xóa, host không đổi.
                let token = match host_version_token(workspace, &entry.rel, true) {
                    Ok(t) => t,
                    Err(reason) => {
                        conflicts.insert(entry.rel.clone(), reason);
                        continue;
                    }
                };
                match draft.delete(&entry.rel, &token) {
                    Ok(built) => {
                        drafts.push(built);
                        deleted.push(entry.rel.clone());
                    }
                    Err(err) => {
                        conflicts.insert(entry.rel.clone(), format!("dựng op xóa lỗi: {err}"));
                    }
                }
            }
            (Some(_), Some((text, _, _))) => {
                // Guest sửa, host không đổi.
                let token = match host_version_token(workspace, &entry.rel, false) {
                    Ok(t) => t,
                    Err(reason) => {
                        conflicts.insert(entry.rel.clone(), reason);
                        continue;
                    }
                };
                match draft.update(&entry.rel, &token, Edit::Text(text)) {
                    Ok(built) => {
                        drafts.push(built);
                        applied.push(entry.rel.clone());
                    }
                    Err(err) => {
                        conflicts.insert(entry.rel.clone(), format!("dựng op cập nhật lỗi: {err}"));
                    }
                }
            }
            (None, Some((text, _, _))) => {
                // Guest tạo mới, host chưa có.
                match draft.create(&entry.rel, text) {
                    Ok(built) => {
                        drafts.push(built);
                        applied.push(entry.rel.clone());
                    }
                    Err(err) => {
                        conflicts.insert(entry.rel.clone(), format!("dựng op tạo tệp lỗi: {err}"));
                    }
                }
            }
            (None, None) => {}
        }
    }

    let changeset_id = if !drafts.is_empty() {
        let changeset = merge_drafts(drafts, &origin).map_err(GuestIoError::Workspace)?;
        // Ghi nhận kích thước + hash thực tế sau chuẩn hóa encoding của ChangeSet
        // để cập nhật `updated_base` chính xác sau khi commit thành công.
        let planned_post: Vec<(String, Option<(String, u64)>)> = changeset
            .ops
            .iter()
            .map(|op| {
                let rel = windagent_workspace::paths::path_string(&op.path);
                let post = op
                    .post_hash
                    .as_ref()
                    .zip(op.new_bytes.as_ref())
                    .map(|(h, b)| (h.clone(), b.len() as u64));
                (rel, post)
            })
            .collect();

        let committed = workspace
            .commit(changeset)
            .await
            .map_err(|e| GuestIoError::Workspace(format!("commit ChangeSet thất bại: {e}")))?;

        for (rel, post) in planned_post {
            match post {
                Some((sha256, size)) => {
                    base_map.insert(
                        rel.clone(),
                        PackFileEntry {
                            rel_path: rel,
                            sha256,
                            size,
                        },
                    );
                }
                None => {
                    base_map.remove(&rel);
                }
            }
        }
        Some(committed.id)
    } else {
        None
    };

    applied.sort();
    deleted.sort();

    let updated_base = PackManifest {
        base_id: base.base_id.clone(),
        files: base_map.into_values().collect(),
    };

    Ok(GuestImportReport {
        changeset_id,
        applied,
        deleted,
        conflicts,
        rejected,
        updated_base,
    })
}

// ---------------------------------------------------------------------------
// Writer tar ustar tối thiểu (chỉ tệp thường và thư mục, không symlink)
// ---------------------------------------------------------------------------

const TAR_BLOCK: usize = 512;

struct UstarWriter<W: Write> {
    inner: W,
}

impl<W: Write> UstarWriter<W> {
    fn new(inner: W) -> Self {
        Self { inner }
    }

    fn write_dir(&mut self, rel: &str, mode: u32, mtime: u64) -> io::Result<()> {
        let dir_name = if rel.ends_with('/') {
            rel.to_string()
        } else {
            format!("{rel}/")
        };
        self.write_header(&dir_name, b'5', 0, mode, mtime)
    }

    fn write_file_from_reader<R: Read>(
        &mut self,
        rel: &str,
        reader: &mut R,
        size: u64,
        mode: u32,
        mtime: u64,
    ) -> io::Result<String> {
        self.write_header(rel, b'0', size, mode, mtime)?;
        let mut hasher = Sha256::new();
        let mut remaining = size;
        let mut buf = [0u8; 64 * 1024];
        while remaining > 0 {
            let to_read = (remaining as usize).min(buf.len());
            let n = reader.read(&mut buf[..to_read])?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!("tệp `{rel}` ngắn hơn kích thước khai báo ({size} byte)"),
                ));
            }
            hasher.update(&buf[..n]);
            self.inner.write_all(&buf[..n])?;
            remaining -= n as u64;
        }
        let rem = (size as usize) % TAR_BLOCK;
        if rem != 0 {
            let pad = [0u8; TAR_BLOCK];
            self.inner.write_all(&pad[..TAR_BLOCK - rem])?;
        }
        Ok(hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect())
    }

    fn write_header(
        &mut self,
        path: &str,
        typeflag: u8,
        size: u64,
        mode: u32,
        mtime: u64,
    ) -> io::Result<()> {
        let split = split_ustar_path(path);
        let need_pax = split.is_none() || size > 0o777_7777_7777;
        if need_pax {
            let mut pax = Vec::new();
            append_pax_record(&mut pax, "path", path);
            if size > 0o777_7777_7777 {
                append_pax_record(&mut pax, "size", &size.to_string());
            }
            let pax_name = format!("PaxHeaders.0/{}", truncate_bytes(path, 80));
            let pax_header = build_ustar_header(&pax_name, "", b'x', pax.len() as u64, 0o644, 0)?;
            self.inner.write_all(&pax_header)?;
            self.inner.write_all(&pax)?;
            let rem = pax.len() % TAR_BLOCK;
            if rem != 0 {
                let pad = [0u8; TAR_BLOCK];
                self.inner.write_all(&pad[..TAR_BLOCK - rem])?;
            }
        }

        let (prefix, name) = split.unwrap_or_else(|| ("", truncate_bytes(path, 100)));
        let header_size = if size > 0o777_7777_7777 { 0 } else { size };
        let header = build_ustar_header(name, prefix, typeflag, header_size, mode, mtime)?;
        self.inner.write_all(&header)
    }

    fn finish(mut self) -> io::Result<()> {
        let zeros = [0u8; TAR_BLOCK * 2];
        self.inner.write_all(&zeros)?;
        self.inner.flush()
    }
}

fn split_ustar_path(path: &str) -> Option<(&str, &str)> {
    let bytes = path.as_bytes();
    if bytes.len() <= 100 {
        return Some(("", path));
    }
    if bytes.len() > 256 {
        return None;
    }
    // Tìm dấu `/` sao cho prefix <= 155 byte và name <= 100 byte.
    for (idx, b) in bytes.iter().enumerate() {
        if *b == b'/' {
            let prefix_len = idx;
            let name_len = bytes.len() - idx - 1;
            if prefix_len > 0 && prefix_len <= 155 && name_len > 0 && name_len <= 100 {
                return Some((&path[..idx], &path[idx + 1..]));
            }
        }
    }
    None
}

fn truncate_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn append_pax_record(buf: &mut Vec<u8>, key: &str, value: &str) {
    // Định dạng PAX: "<len> <key>=<value>\n", trong đó <len> gồm cả độ dài chữ số của chính nó.
    let body = format!(" {key}={value}\n");
    let mut total = body.len() + 1;
    loop {
        let digits = total.to_string().len();
        let candidate = digits + body.len();
        if candidate == total {
            break;
        }
        total = candidate;
    }
    buf.extend_from_slice(total.to_string().as_bytes());
    buf.extend_from_slice(body.as_bytes());
}

fn write_octal(slot: &mut [u8], value: u64) -> io::Result<()> {
    let width = slot.len() - 1;
    let formatted = format!("{value:0width$o}");
    if formatted.len() > width {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("giá trị bát phân vượt quá trường tar ({value})"),
        ));
    }
    slot[..width].copy_from_slice(formatted.as_bytes());
    slot[width] = 0;
    Ok(())
}

fn build_ustar_header(
    name: &str,
    prefix: &str,
    typeflag: u8,
    size: u64,
    mode: u32,
    mtime: u64,
) -> io::Result<[u8; TAR_BLOCK]> {
    if name.len() > 100 || prefix.len() > 155 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "tên hoặc tiền tố đường dẫn vượt giới hạn header ustar",
        ));
    }
    let mut block = [0u8; TAR_BLOCK];
    block[..name.len()].copy_from_slice(name.as_bytes());
    write_octal(&mut block[100..108], u64::from(mode & 0o7777))?;
    write_octal(&mut block[108..116], 0)?; // uid
    write_octal(&mut block[116..124], 0)?; // gid
    write_octal(&mut block[124..136], size)?;
    write_octal(&mut block[136..148], mtime)?;
    // Trường checksum tạm điền 8 khoảng trắng trước khi tính tổng.
    block[148..156].fill(b' ');
    block[156] = typeflag;
    block[257..263].copy_from_slice(b"ustar\0");
    block[263..265].copy_from_slice(b"00");
    block[265..269].copy_from_slice(b"root");
    block[297..301].copy_from_slice(b"root");
    write_octal(&mut block[329..337], 0)?; // devmajor
    write_octal(&mut block[337..345], 0)?; // devminor
    block[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());

    let checksum: u32 = block.iter().map(|&b| u32::from(b)).sum();
    let chk_str = format!("{checksum:06o}");
    block[148..154].copy_from_slice(chk_str.as_bytes());
    block[154] = 0;
    block[155] = b' ';

    Ok(block)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_agent_api::guest::GuestChangesExportParams;
    use windagent_guest_runtime::export::export_changes;
    use windagent_store::ProfileRoot;
    use windagent_text::encode_base64;
    use windagent_types::SafeU64;
    use windagent_workspace::WorkspaceRegistry;

    // -----------------------------------------------------------------------
    // Reader ustar + PAX tối thiểu cho kiểm thử đóng gói & vòng tròn
    // -----------------------------------------------------------------------

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct TarEntry {
        path: String,
        typeflag: u8,
        data: Vec<u8>,
    }

    fn parse_octal(field: &[u8]) -> u64 {
        let text = std::str::from_utf8(field)
            .unwrap_or("")
            .trim_matches(['\0', ' ']);
        if text.is_empty() {
            return 0;
        }
        u64::from_str_radix(text, 8).expect("valid octal")
    }

    fn read_cstr(field: &[u8]) -> String {
        let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
        String::from_utf8_lossy(&field[..end]).into_owned()
    }

    fn parse_pax_path(data: &[u8]) -> Option<String> {
        let mut cursor = data;
        while !cursor.is_empty() {
            let sp = cursor.iter().position(|&b| b == b' ')?;
            let len: usize = std::str::from_utf8(&cursor[..sp]).ok()?.parse().ok()?;
            if len > cursor.len() || len <= sp + 1 {
                return None;
            }
            let record = &cursor[sp + 1..len];
            let record = record.strip_suffix(b"\n").unwrap_or(record);
            if let Some(val) = record.strip_prefix(b"path=") {
                return Some(String::from_utf8_lossy(val).into_owned());
            }
            cursor = &cursor[len..];
        }
        None
    }

    fn read_tar_entries(tar_bytes: &[u8]) -> Vec<TarEntry> {
        assert_eq!(tar_bytes.len() % TAR_BLOCK, 0, "tar phải là bội 512 byte");
        let mut entries = Vec::new();
        let mut offset = 0usize;
        let mut pax_path: Option<String> = None;

        while offset + TAR_BLOCK <= tar_bytes.len() {
            let header = &tar_bytes[offset..offset + TAR_BLOCK];
            offset += TAR_BLOCK;
            if header.iter().all(|&b| b == 0) {
                break;
            }
            assert_eq!(&header[257..263], b"ustar\0", "thiếu magic ustar");
            // Xác minh checksum.
            let stored = parse_octal(&header[148..156]);
            let mut copy = [0u8; TAR_BLOCK];
            copy.copy_from_slice(header);
            copy[148..156].fill(b' ');
            let computed: u64 = copy.iter().map(|&b| u64::from(b)).sum();
            assert_eq!(stored, computed, "sai checksum header tar");

            let typeflag = header[156];
            let size = parse_octal(&header[124..136]) as usize;
            let data = tar_bytes[offset..offset + size].to_vec();
            let padded = size.div_ceil(TAR_BLOCK) * TAR_BLOCK;
            offset += padded;

            if typeflag == b'x' {
                pax_path = parse_pax_path(&data);
                continue;
            }
            let name = read_cstr(&header[..100]);
            let prefix = read_cstr(&header[345..500]);
            let path = pax_path.take().unwrap_or_else(|| {
                if prefix.is_empty() {
                    name
                } else {
                    format!("{prefix}/{name}")
                }
            });
            entries.push(TarEntry {
                path,
                typeflag,
                data,
            });
        }
        entries
    }

    fn unpack_tar_to_dir(tar_bytes: &[u8], dest: &Path) {
        fs::create_dir_all(dest).expect("create dest");
        for entry in read_tar_entries(tar_bytes) {
            assert!(
                matches!(entry.typeflag, b'0' | b'5'),
                "tar chỉ được chứa tệp thường/thư mục, gặp typeflag={}",
                entry.typeflag
            );
            let clean = entry.path.trim_end_matches('/');
            if clean.is_empty() {
                continue;
            }
            let target = dest.join(clean.replace('/', std::path::MAIN_SEPARATOR_STR));
            if entry.typeflag == b'5' {
                fs::create_dir_all(&target).expect("mkdir");
            } else {
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).expect("mkdir parent");
                }
                fs::write(&target, &entry.data).expect("write unpacked file");
            }
        }
    }

    fn open_test_workspace(temp: &tempfile::TempDir, name: &str) -> Arc<Workspace> {
        let profile = ProfileRoot::new(temp.path().join(format!("{name}-profile")));
        let ws_root = temp.path().join(format!("{name}-ws"));
        fs::create_dir_all(&ws_root).expect("create ws root");
        let registry = WorkspaceRegistry::new(profile);
        registry.open(&ws_root).expect("open workspace")
    }

    fn chunk_for(rel: &str, bytes: &[u8]) -> GuestChangeChunk {
        GuestChangeChunk {
            export_id: Some("test".into()),
            rel: rel.to_string(),
            chunk_index: SafeU64::new(0),
            data_base64: encode_base64(bytes),
            eof: true,
        }
    }

    // -----------------------------------------------------------------------
    // 1. Unit test `pack_workspace`
    // -----------------------------------------------------------------------

    #[test]
    fn pack_workspace_respects_gitignore_secrets_and_skip_dirs_with_exact_sha256() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("repo");
        fs::create_dir_all(root.join("src")).expect("src");
        fs::create_dir_all(root.join("target/debug")).expect("target");
        fs::create_dir_all(root.join("node_modules/pkg")).expect("node_modules");
        fs::create_dir_all(root.join(".windagent-cache")).expect("cache");
        fs::create_dir_all(root.join(".git/refs")).expect("git");
        fs::create_dir_all(root.join("secrets")).expect("secrets dir");
        fs::create_dir_all(root.join("ignored_dir")).expect("ignored_dir");

        fs::write(root.join(".gitignore"), "*.log\nignored_dir/\n").expect("gitignore");
        fs::write(root.join("src/main.rs"), "fn main() {}\n").expect("main.rs");
        fs::write(root.join("untracked.txt"), "hello untracked\n").expect("untracked");
        fs::write(root.join("debug.log"), "should be ignored").expect("log");
        fs::write(root.join("ignored_dir/x.txt"), "ignored").expect("ignored file");
        fs::write(root.join(".env"), "API_KEY=secret").expect(".env");
        fs::write(root.join(".env.local"), "TOKEN=secret").expect(".env.local");
        fs::write(root.join("id_rsa"), "PRIVATE KEY").expect("id_rsa");
        fs::write(root.join("secrets/vault.sqlite3"), "sqlite secret").expect("secret sqlite");
        fs::write(root.join("target/debug/bin"), "build artifact").expect("target");
        fs::write(root.join("node_modules/pkg/a.js"), "pkg").expect("node_modules");
        fs::write(root.join(".windagent-cache/c"), "cache").expect("cache");
        fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").expect("HEAD");

        let (tar_bytes, manifest) = pack_workspace(
            &root,
            &PackOptions {
                include_git: true,
                secret_dirs: Vec::new(),
                base_id: Some("base-unit-1".into()),
            },
        )
        .expect("pack_workspace");

        assert_eq!(manifest.base_id, "base-unit-1");
        let manifest_paths: Vec<&str> =
            manifest.files.iter().map(|f| f.rel_path.as_str()).collect();
        assert_eq!(
            manifest_paths,
            vec![".gitignore", "src/main.rs", "untracked.txt"]
        );

        let by_path = manifest.as_map();
        assert_eq!(
            by_path["src/main.rs"].sha256,
            sha256_bytes(b"fn main() {}\n")
        );
        assert_eq!(by_path["src/main.rs"].size, b"fn main() {}\n".len() as u64);
        assert_eq!(
            by_path["untracked.txt"].sha256,
            sha256_bytes(b"hello untracked\n")
        );

        // Trong tar có đủ các tệp workspace VÀ `.git/HEAD`, không có tệp bị loại.
        let tar_entries = read_tar_entries(&tar_bytes);
        let tar_file_paths: BTreeSet<String> = tar_entries
            .iter()
            .filter(|e| e.typeflag == b'0')
            .map(|e| e.path.clone())
            .collect();
        assert!(tar_file_paths.contains(".gitignore"));
        assert!(tar_file_paths.contains("src/main.rs"));
        assert!(tar_file_paths.contains("untracked.txt"));
        assert!(tar_file_paths.contains(".git/HEAD"));
        assert!(!tar_file_paths.contains(".env"));
        assert!(!tar_file_paths.contains(".env.local"));
        assert!(!tar_file_paths.contains("id_rsa"));
        assert!(!tar_file_paths.contains("secrets/vault.sqlite3"));
        assert!(!tar_file_paths.contains("debug.log"));
        assert!(!tar_file_paths.contains("ignored_dir/x.txt"));
        assert!(!tar_file_paths.contains("target/debug/bin"));
        assert!(!tar_file_paths.contains("node_modules/pkg/a.js"));
        assert!(!tar_file_paths.contains(".windagent-cache/c"));

        // Tùy chọn `include_git: false` bỏ `.git/` khỏi tar.
        let (tar_no_git, _) = pack_workspace(
            &root,
            &PackOptions {
                include_git: false,
                ..PackOptions::default()
            },
        )
        .expect("pack without git");
        let no_git_paths: BTreeSet<String> = read_tar_entries(&tar_no_git)
            .into_iter()
            .filter(|e| e.typeflag == b'0')
            .map(|e| e.path)
            .collect();
        assert!(!no_git_paths.contains(".git/HEAD"));
    }

    #[test]
    fn guest_unpack_argv_validates_and_uses_safe_positional_param() {
        let argv = build_guest_unpack_argv("/agents/sess-1/work").expect("valid argv");
        assert_eq!(argv[0], "/bin/sh");
        assert_eq!(argv[1], "-c");
        assert!(argv[2].contains("mkdir -p"));
        assert!(argv[2].contains("tar -x -C"));
        assert!(argv[2].contains("--no-same-owner"));
        assert_eq!(argv[3], "--");
        assert_eq!(argv[4], "/agents/sess-1/work");

        assert!(build_guest_unpack_argv("").is_err());
        assert!(build_guest_unpack_argv("relative/work").is_err());
        assert!(build_guest_unpack_argv("/agents/../etc").is_err());
    }

    // -----------------------------------------------------------------------
    // 2. TC-G7-012 (func, không cần VM, giả lập đầu ra của `changes/export`)
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn tc_g7_012_rejects_unsafe_paths_conflicts_three_way_and_never_runs_git() {
        let temp = tempfile::tempdir().expect("tempdir");
        let ws = open_test_workspace(&temp, "tc-g7-012");
        let root = ws.root();

        // Chuẩn bị trạng thái cơ sở trên workspace host.
        fs::create_dir_all(root.join("src")).expect("src");
        fs::write(root.join("src/clean.rs"), "base clean\n").expect("clean");
        fs::write(root.join("src/both_edit.rs"), "base both\n").expect("both_edit");
        fs::write(root.join("src/del_vs_edit.rs"), "base del\n").expect("del_vs_edit");
        fs::write(root.join("src/edit_vs_del.rs"), "base edit\n").expect("edit_vs_del");
        fs::write(root.join("src/to_delete.rs"), "base remove\n").expect("to_delete");

        let (_, base) = pack_workspace(
            root,
            &PackOptions {
                include_git: false,
                ..PackOptions::default()
            },
        )
        .expect("base pack");

        // Tạo 3 trường hợp thay đổi phía host sau khi pack:
        // (1) cả hai sửa khác nhau; (2) guest xóa + host sửa; (3) host xóa + guest sửa.
        fs::write(root.join("src/both_edit.rs"), "host edit\n").expect("host both");
        fs::write(root.join("src/del_vs_edit.rs"), "host kept and edited\n").expect("host kept");
        fs::remove_file(root.join("src/edit_vs_del.rs")).expect("host deleted");

        // Giả lập đầu ra `changes/export` độc hại + hợp lệ + 3 trường hợp xung đột ba chiều.
        let valid_new = b"pub fn created() -> i32 { 42 }\n";
        let valid_mod = b"guest clean update\n";
        let both_guest = b"guest edit\n";
        let edit_vs_del_guest = b"guest modified deleted file\n";
        let evil_git_config = b"[core]\n\tfsmonitor = calc.exe\n";
        let binary_bytes = b"\x00\x01\x02PNG\x00binary";

        let export = GuestExportData {
            entries: vec![
                // Tấn công: symlink trỏ ra ngoài
                GuestChangeEntry {
                    rel: "escape_link".into(),
                    kind: GuestChangeKind::Symlink,
                    sha256: None,
                    size: SafeU64::new(0),
                    mode: 0o777,
                    content_omitted: true,
                },
                // Tấn công: tệp đặc biệt (FIFO/device)
                GuestChangeEntry {
                    rel: "fifo_pipe".into(),
                    kind: GuestChangeKind::Special,
                    sha256: None,
                    size: SafeU64::new(0),
                    mode: 0o600,
                    content_omitted: true,
                },
                // Tấn công C1: `.git/config` có fsmonitor
                GuestChangeEntry {
                    rel: ".git/config".into(),
                    kind: GuestChangeKind::Modified,
                    sha256: Some(sha256_bytes(evil_git_config)),
                    size: SafeU64::saturating(evil_git_config.len() as u64),
                    mode: 0o644,
                    content_omitted: false,
                },
                // Tấn công: tệp 20 MiB (> 16 MiB)
                GuestChangeEntry {
                    rel: "huge_20m.bin".into(),
                    kind: GuestChangeKind::Added,
                    sha256: None,
                    size: SafeU64::new(20 * 1024 * 1024),
                    mode: 0o644,
                    content_omitted: true,
                },
                // Tấn công: tên thiết bị Windows `con.txt`
                GuestChangeEntry {
                    rel: "sub/con.txt".into(),
                    kind: GuestChangeKind::Added,
                    sha256: Some(sha256_bytes(b"boom")),
                    size: SafeU64::new(4),
                    mode: 0o644,
                    content_omitted: false,
                },
                // Tấn công: path traversal `../x`
                GuestChangeEntry {
                    rel: "../x".into(),
                    kind: GuestChangeKind::Added,
                    sha256: Some(sha256_bytes(b"escape")),
                    size: SafeU64::new(6),
                    mode: 0o644,
                    content_omitted: false,
                },
                // Tấn công: đường dẫn tuyệt đối
                GuestChangeEntry {
                    rel: "/etc/passwd".into(),
                    kind: GuestChangeKind::Added,
                    sha256: Some(sha256_bytes(b"root")),
                    size: SafeU64::new(4),
                    mode: 0o644,
                    content_omitted: false,
                },
                // Tấn công: NTFS Alternate Data Stream `:`
                GuestChangeEntry {
                    rel: "note.txt:hidden".into(),
                    kind: GuestChangeKind::Added,
                    sha256: Some(sha256_bytes(b"ads")),
                    size: SafeU64::new(3),
                    mode: 0o644,
                    content_omitted: false,
                },
                // Tệp nhị phân
                GuestChangeEntry {
                    rel: "img.bin".into(),
                    kind: GuestChangeKind::Added,
                    sha256: Some(sha256_bytes(binary_bytes)),
                    size: SafeU64::saturating(binary_bytes.len() as u64),
                    mode: 0o644,
                    content_omitted: false,
                },
                // Xung đột ba chiều #1: cả hai sửa khác nhau
                GuestChangeEntry {
                    rel: "src/both_edit.rs".into(),
                    kind: GuestChangeKind::Modified,
                    sha256: Some(sha256_bytes(both_guest)),
                    size: SafeU64::saturating(both_guest.len() as u64),
                    mode: 0o644,
                    content_omitted: false,
                },
                // Xung đột ba chiều #2: guest xóa + host sửa
                GuestChangeEntry {
                    rel: "src/del_vs_edit.rs".into(),
                    kind: GuestChangeKind::Deleted,
                    sha256: None,
                    size: SafeU64::new(0),
                    mode: 0,
                    content_omitted: true,
                },
                // Xung đột ba chiều #3: host xóa + guest sửa
                GuestChangeEntry {
                    rel: "src/edit_vs_del.rs".into(),
                    kind: GuestChangeKind::Modified,
                    sha256: Some(sha256_bytes(edit_vs_del_guest)),
                    size: SafeU64::saturating(edit_vs_del_guest.len() as u64),
                    mode: 0o644,
                    content_omitted: false,
                },
                // Hợp lệ: sửa tệp khi host không đổi
                GuestChangeEntry {
                    rel: "src/clean.rs".into(),
                    kind: GuestChangeKind::Modified,
                    sha256: Some(sha256_bytes(valid_mod)),
                    size: SafeU64::saturating(valid_mod.len() as u64),
                    mode: 0o644,
                    content_omitted: false,
                },
                // Hợp lệ: thêm tệp mới trong thư mục con mới
                GuestChangeEntry {
                    rel: "src/new_mod/created.rs".into(),
                    kind: GuestChangeKind::Added,
                    sha256: Some(sha256_bytes(valid_new)),
                    size: SafeU64::saturating(valid_new.len() as u64),
                    mode: 0o644,
                    content_omitted: false,
                },
                // Hợp lệ: xóa tệp khi host không đổi
                GuestChangeEntry {
                    rel: "src/to_delete.rs".into(),
                    kind: GuestChangeKind::Deleted,
                    sha256: None,
                    size: SafeU64::new(0),
                    mode: 0,
                    content_omitted: true,
                },
            ],
            chunks: vec![
                chunk_for(".git/config", evil_git_config),
                chunk_for("sub/con.txt", b"boom"),
                chunk_for("../x", b"escape"),
                chunk_for("/etc/passwd", b"root"),
                chunk_for("note.txt:hidden", b"ads"),
                chunk_for("img.bin", binary_bytes),
                chunk_for("src/both_edit.rs", both_guest),
                chunk_for("src/edit_vs_del.rs", edit_vs_del_guest),
                chunk_for("src/clean.rs", valid_mod),
                chunk_for("src/new_mod/created.rs", valid_new),
            ],
        };

        // Module `guest_io` hoàn toàn không gọi `std::process::Command` / `git`.
        let report =
            import_guest_changes(&ws, Some(SessionId::from("sess-tc-g7-012")), &base, &export)
                .await
                .expect("import_guest_changes");

        // Đường dẫn bị loại bỏ có lý do.
        for bad in [
            ".git/config",
            "sub/con.txt",
            "../x",
            "/etc/passwd",
            "note.txt:hidden",
        ] {
            assert!(
                report.rejected.contains_key(bad),
                "phải loại bỏ `{bad}`, rejected={:?}",
                report.rejected
            );
            assert!(!report.rejected[bad].is_empty());
        }
        assert!(!root.join(".git/config").exists());
        assert!(!root.parent().expect("parent").join("x").exists());

        // Xung đột có lý do: symlink, special, >16 MiB, binary, và 3 trường hợp ba chiều.
        for conflict in [
            "escape_link",
            "fifo_pipe",
            "huge_20m.bin",
            "img.bin",
            "src/both_edit.rs",
            "src/del_vs_edit.rs",
            "src/edit_vs_del.rs",
        ] {
            assert!(
                report.conflicts.contains_key(conflict),
                "phải báo xung đột `{conflict}`, conflicts={:?}",
                report.conflicts
            );
            assert!(!report.conflicts[conflict].is_empty());
        }

        // Xác minh bản host KHÔNG bị ghi đè ở cả 3 trường hợp xung đột ba chiều.
        assert_eq!(
            fs::read_to_string(root.join("src/both_edit.rs")).expect("read both"),
            "host edit\n"
        );
        assert_eq!(
            fs::read_to_string(root.join("src/del_vs_edit.rs")).expect("read del_vs_edit"),
            "host kept and edited\n"
        );
        assert!(!root.join("src/edit_vs_del.rs").exists());

        // Tệp hợp lệ được áp đúng qua ChangeSet.
        assert!(report.changeset_id.is_some());
        assert_eq!(
            report.applied,
            vec!["src/clean.rs", "src/new_mod/created.rs"]
        );
        assert_eq!(report.deleted, vec!["src/to_delete.rs"]);
        assert_eq!(
            fs::read_to_string(root.join("src/clean.rs")).expect("read clean"),
            "guest clean update\n"
        );
        assert_eq!(
            fs::read_to_string(root.join("src/new_mod/created.rs")).expect("read created"),
            "pub fn created() -> i32 { 42 }\n"
        );
        assert!(!root.join("src/to_delete.rs").exists());

        // ChangeSet lưu trong review store mang nguồn Agent và gắn đúng session.
        let cs_id = report.changeset_id.expect("changeset_id");
        let stored = ws.changeset(&cs_id).expect("stored changeset");
        assert_eq!(stored.changeset.source, ChangeSource::Agent);
        assert_eq!(
            stored.changeset.session_id,
            Some(SessionId::from("sess-tc-g7-012"))
        );
    }

    // -----------------------------------------------------------------------
    // 3. Vòng tròn đầy đủ: pack -> giải nén -> sửa/thêm/xóa -> export -> import
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn roundtrip_pack_unpack_guest_export_and_import_changeset() {
        let temp = tempfile::tempdir().expect("tempdir");
        let ws = open_test_workspace(&temp, "roundtrip");
        let host_root = ws.root();

        fs::create_dir_all(host_root.join("src")).expect("src");
        fs::write(host_root.join("src/lib.rs"), "pub fn v() -> u32 { 1 }\n").expect("lib.rs");
        fs::write(host_root.join("src/old.rs"), "pub fn old() {}\n").expect("old.rs");
        fs::write(host_root.join("README.md"), "# Dự án mẫu\n").expect("readme");
        fs::write(host_root.join(".env"), "SECRET=do-not-pack\n").expect(".env");

        // Bước 1: Host đóng gói workspace -> tar + PackManifest + argv guest.
        let cmd = pack_workspace_for_guest(
            host_root,
            "/agents/sess-rt/work",
            &PackOptions {
                include_git: false,
                ..PackOptions::default()
            },
        )
        .expect("pack_workspace_for_guest");
        assert_eq!(
            cmd.argv.last().map(String::as_str),
            Some("/agents/sess-rt/work")
        );

        // Bước 2: Giải nén tar vào thư mục tạm mô phỏng `<root>/work` trong guest.
        let guest_work = temp.path().join("guest-work");
        unpack_tar_to_dir(&cmd.stdin_bytes, &guest_work);
        assert!(
            !guest_work.join(".env").exists(),
            ".env không được vào guest"
        );
        assert_eq!(
            fs::read_to_string(guest_work.join("src/lib.rs")).expect("guest lib.rs"),
            "pub fn v() -> u32 { 1 }\n"
        );

        // Bước 3: Guest sửa `src/lib.rs`, thêm `src/extra/new.rs`, xóa `src/old.rs`,
        //         và tạo rác trong `target/` (phải bị bỏ qua).
        fs::write(guest_work.join("src/lib.rs"), "pub fn v() -> u32 { 2 }\n").expect("edit lib");
        fs::create_dir_all(guest_work.join("src/extra")).expect("extra dir");
        fs::write(
            guest_work.join("src/extra/new.rs"),
            "pub fn added() -> bool { true }\n",
        )
        .expect("add new.rs");
        fs::remove_file(guest_work.join("src/old.rs")).expect("delete old.rs");
        fs::create_dir_all(guest_work.join("target/debug")).expect("target dir");
        fs::write(guest_work.join("target/debug/junk"), "artifact").expect("target junk");

        // Bước 4: Gọi trực tiếp hàm `export_changes` của `windagent-guest-runtime`.
        let exported = export_changes(
            &guest_work,
            &GuestChangesExportParams {
                base_files: cmd.manifest.to_base_files(),
                chunk_bytes: Some(SafeU64::new(8)),
                export_id: Some("rt-1".into()),
            },
        )
        .expect("guest export_changes");

        // Bước 5: Host nhập thay đổi về workspace qua `import_guest_changes`.
        let payload = GuestExportData::from_rpc(exported.result, exported.chunks);
        let report = import_guest_changes(
            &ws,
            Some(SessionId::from("sess-rt")),
            &cmd.manifest,
            &payload,
        )
        .await
        .expect("import_guest_changes");

        assert!(report.rejected.is_empty(), "rejected={:?}", report.rejected);
        assert!(
            report.conflicts.is_empty(),
            "conflicts={:?}",
            report.conflicts
        );
        assert!(report.changeset_id.is_some());
        assert_eq!(report.applied, vec!["src/extra/new.rs", "src/lib.rs"]);
        assert_eq!(report.deleted, vec!["src/old.rs"]);

        // Xác minh kết quả cuối trên workspace host.
        assert_eq!(
            fs::read_to_string(host_root.join("src/lib.rs")).expect("host lib.rs"),
            "pub fn v() -> u32 { 2 }\n"
        );
        assert_eq!(
            fs::read_to_string(host_root.join("src/extra/new.rs")).expect("host new.rs"),
            "pub fn added() -> bool { true }\n"
        );
        assert!(!host_root.join("src/old.rs").exists());
        assert_eq!(
            fs::read_to_string(host_root.join("README.md")).expect("host readme"),
            "# Dự án mẫu\n"
        );
        assert_eq!(
            fs::read_to_string(host_root.join(".env")).expect("host .env untouched"),
            "SECRET=do-not-pack\n"
        );
        assert!(!host_root.join("target").exists());

        // Xác minh `updated_base`: nếu export lại lần nữa với `updated_base`, không còn thay đổi nào.
        let exported_again = export_changes(
            &guest_work,
            &GuestChangesExportParams {
                base_files: report.updated_base.to_base_files(),
                chunk_bytes: None,
                export_id: Some("rt-2".into()),
            },
        )
        .expect("second export");
        assert!(
            exported_again.result.entries.is_empty(),
            "sau khi nhập xong, lần export kế tiếp phải rỗng: {:?}",
            exported_again.result.entries
        );
    }

    #[test]
    fn pack_workspace_handles_custom_secret_dirs_and_long_paths_ustar_and_pax() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("long-repo");
        fs::create_dir_all(root.join("vault")).expect("vault");
        fs::write(root.join("vault/db.sqlite3"), "secret db").expect("db.sqlite3");
        fs::write(root.join("vault/readme.txt"), "public note").expect("readme");

        // Đường dẫn > 100 byte nhưng tách được vào ustar prefix + name.
        let mid_dir =
            "a_very_long_directory_name_segment_one/b_very_long_directory_name_segment_two";
        let mid_rel = format!("{mid_dir}/file_with_long_name_exceeding_hundred_bytes.txt");
        assert!(mid_rel.len() > 100 && mid_rel.len() <= 255);
        fs::create_dir_all(root.join(mid_dir)).expect("mid dir");
        fs::write(root.join(&mid_rel), "mid path content\n").expect("mid file");

        // Đường dẫn có một thành phần > 100 byte bắt buộc dùng PAX extended header.
        let pax_name = format!("{}.txt", "x".repeat(110));
        fs::write(root.join(&pax_name), "pax path content\n").expect("pax file");

        let (tar_bytes, manifest) = pack_workspace(
            &root,
            &PackOptions {
                include_git: false,
                secret_dirs: vec![PathBuf::from("vault")],
                base_id: Some("long-base".into()),
            },
        )
        .expect("pack long paths");

        let by_path = manifest.as_map();
        assert!(!by_path.contains_key("vault/db.sqlite3"));
        assert!(by_path.contains_key("vault/readme.txt"));
        assert!(by_path.contains_key(mid_rel.as_str()));
        assert!(by_path.contains_key(pax_name.as_str()));

        let unpacked = temp.path().join("unpacked");
        unpack_tar_to_dir(&tar_bytes, &unpacked);
        assert_eq!(
            fs::read_to_string(unpacked.join(&mid_rel)).expect("unpacked mid"),
            "mid path content\n"
        );
        assert_eq!(
            fs::read_to_string(unpacked.join(&pax_name)).expect("unpacked pax"),
            "pax path content\n"
        );
    }

    #[tokio::test]
    async fn import_guest_changes_conflicts_on_bad_chunks_hash_mismatch_and_ci_duplicates() {
        let temp = tempfile::tempdir().expect("tempdir");
        let ws = open_test_workspace(&temp, "chunk-errors");
        let base = PackManifest {
            base_id: "b1".into(),
            files: Vec::new(),
        };

        let export = GuestExportData {
            entries: vec![
                // Sai SHA-256 so với nội dung thực
                GuestChangeEntry {
                    rel: "bad_hash.txt".into(),
                    kind: GuestChangeKind::Added,
                    sha256: Some("0".repeat(64)),
                    size: SafeU64::new(5),
                    mode: 0o644,
                    content_omitted: false,
                },
                // Thiếu cờ eof
                GuestChangeEntry {
                    rel: "no_eof.txt".into(),
                    kind: GuestChangeKind::Added,
                    sha256: Some(sha256_bytes(b"hello")),
                    size: SafeU64::new(5),
                    mode: 0o644,
                    content_omitted: false,
                },
                // Base64 hỏng
                GuestChangeEntry {
                    rel: "bad_b64.txt".into(),
                    kind: GuestChangeKind::Added,
                    sha256: None,
                    size: SafeU64::new(3),
                    mode: 0o644,
                    content_omitted: false,
                },
                // Trùng đường dẫn không phân biệt hoa/thường
                GuestChangeEntry {
                    rel: "Dup.txt".into(),
                    kind: GuestChangeKind::Added,
                    sha256: Some(sha256_bytes(b"one\n")),
                    size: SafeU64::new(4),
                    mode: 0o644,
                    content_omitted: false,
                },
                GuestChangeEntry {
                    rel: "dup.txt".into(),
                    kind: GuestChangeKind::Added,
                    sha256: Some(sha256_bytes(b"two\n")),
                    size: SafeU64::new(4),
                    mode: 0o644,
                    content_omitted: false,
                },
            ],
            chunks: vec![
                chunk_for("bad_hash.txt", b"hello"),
                GuestChangeChunk {
                    export_id: None,
                    rel: "no_eof.txt".into(),
                    chunk_index: SafeU64::new(0),
                    data_base64: encode_base64(b"hello"),
                    eof: false,
                },
                GuestChangeChunk {
                    export_id: None,
                    rel: "bad_b64.txt".into(),
                    chunk_index: SafeU64::new(0),
                    data_base64: "!!!invalid!!!".into(),
                    eof: true,
                },
                chunk_for("Dup.txt", b"one\n"),
                chunk_for("dup.txt", b"two\n"),
            ],
        };

        let report = import_guest_changes(&ws, None, &base, &export)
            .await
            .expect("import");

        assert!(report.conflicts.contains_key("bad_hash.txt"));
        assert!(report.conflicts.contains_key("no_eof.txt"));
        assert!(report.conflicts.contains_key("bad_b64.txt"));
        assert!(report.conflicts.contains_key("dup.txt"));
        assert_eq!(report.applied, vec!["Dup.txt"]);
        assert_eq!(
            fs::read_to_string(ws.root().join("Dup.txt")).expect("read Dup.txt"),
            "one\n"
        );
    }
}
