//! PH16 (TASK-ORCH-016): cấu hình worktree theo repo
//! (`.windagent/worktree.toml`).
//!
//! - `shared`: thư mục bị Git bỏ qua ở checkout chính được nối vào worktree
//!   bằng junction (Windows) hoặc symlink (nơi khác).
//! - `copy`: tệp/thư mục bị Git bỏ qua ở checkout chính được sao chép độc lập.
//! - `[scripts] setup` / `archive`: chạy qua đường chạy lệnh + sandbox sẵn có
//!   của host (`windagent_agent::run_command` với `SandboxSpec`), có thời hạn
//!   mặc định 600 giây, log lại qua `HostLog`.
//! - `base`: ref nền để tính cảnh báo base tụt (PH08 chèn vào preamble).
//!
//! Danh sách junction đã tạo được ghi vào tệp trạng thái cạnh worktree
//! (`<worktree>.worktree-state.json`) và được gỡ trước khi xóa cây worktree,
//! nên nội dung đích ở checkout chính không bao giờ bị xóa theo.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use windagent_agent::exec::SandboxSpec;
use windagent_agent::{RunSpec, RunStatus, Shell, run_command};
use windagent_policy::{CanonicalPath, CommandContext};
use windagent_protocol::v3::SandboxMode;

use crate::state::HostState;
use crate::subagents::run_git;

/// Đường dẫn tệp cấu hình, tương đối so với gốc checkout chính.
pub const WORKTREE_CONFIG_PATH: &str = ".windagent/worktree.toml";
/// Giới hạn toàn tệp cấu hình (theo Orca): lớn hơn thì bỏ qua kèm cảnh báo.
pub const MAX_CONFIG_BYTES: u64 = 256 * 1024;
/// Giới hạn một script (theo Orca).
pub const MAX_SCRIPT_BYTES: usize = 64 * 1024;
/// Thời hạn mặc định cho script setup/archive (PH16).
pub const DEFAULT_SCRIPT_TIMEOUT: Duration = Duration::from_secs(600);
/// Số tiêu đề commit gần nhất ở cảnh báo base tụt.
pub const BASE_BEHIND_SUBJECT_LIMIT: usize = 5;
const LOG_TAIL_CHARS: usize = 4000;
const MANIFEST_VERSION: u32 = 1;

// ---------------------------------------------------------------------------
// Trạng thái setup
// ---------------------------------------------------------------------------

/// Trạng thái script setup của một worktree (PH16).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupState {
    /// Không cấu hình script setup (hoặc không có tệp cấu hình).
    #[default]
    NotApplicable,
    /// Script đang chạy (ghi trong tệp trạng thái; host chết giữa chừng sẽ
    /// còn lại `running`).
    Running,
    /// Script kết thúc với mã 0.
    Succeeded,
    /// Script lỗi, quá thời hạn, bị hủy hoặc không spawn được.
    Failed,
}

// ---------------------------------------------------------------------------
// Cấu hình và cảnh báo có cấu trúc
// ---------------------------------------------------------------------------

/// Cảnh báo có cấu trúc khi đọc/áp dụng cấu hình worktree. Không bao giờ làm
/// hỏng việc tạo worktree; mục không hợp lệ chỉ bị bỏ qua.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeConfigWarning {
    /// Mã loại cảnh báo: `invalid_toml`, `invalid_type`, `unknown_key`,
    /// `absolute_path`, `parent_traversal`, `invalid_path`, `cargo_target`,
    /// `duplicate`, `missing`, `not_directory`, `tracked`, `not_ignored`,
    /// `git_check_failed`, `already_shared`, `destination_exists`,
    /// `link_failed`, `copy_failed`, `manifest_write_failed`,
    /// `config_too_large`, `read_failed`, `invalid_base`, `script_too_large`.
    pub code: String,
    /// Trường cấu hình liên quan: `file`, `shared`, `copy`, `base`,
    /// `scripts.setup`, `scripts.archive`.
    pub field: String,
    /// Đường dẫn (đã chuẩn hóa nếu có) hoặc rỗng với cảnh báo mức tệp.
    pub path: String,
    pub message: String,
}

impl WorktreeConfigWarning {
    fn new(
        code: &str,
        field: &str,
        path: &str,
        message: impl Into<String>,
    ) -> WorktreeConfigWarning {
        WorktreeConfigWarning {
            code: code.to_string(),
            field: field.to_string(),
            path: path.to_string(),
            message: message.into(),
        }
    }
}

/// Script setup/archive đọc từ `[scripts]`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorktreeScripts {
    pub setup: Option<String>,
    pub archive: Option<String>,
}

/// Cấu hình đã qua kiểm tra cú pháp đường dẫn; `shared`/`copy` chỉ còn các
/// đường hợp lệ về cú pháp, sẵn sàng cho bước kiểm tra filesystem/Git.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorktreeConfig {
    pub shared: Vec<String>,
    pub copy: Vec<String>,
    pub base: Option<String>,
    pub scripts: WorktreeScripts,
}

impl WorktreeConfig {
    /// Không có mục nào để áp dụng (shared/copy/script đều rỗng).
    pub fn is_empty(&self) -> bool {
        self.shared.is_empty()
            && self.copy.is_empty()
            && self.scripts.setup.is_none()
            && self.scripts.archive.is_none()
    }
}

/// Kết quả đọc tệp cấu hình: cấu hình + cảnh báo có cấu trúc.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedWorktreeConfig {
    pub config: WorktreeConfig,
    pub warnings: Vec<WorktreeConfigWarning>,
}

fn has_drive_prefix(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// Chuẩn hóa và kiểm tra cú pháp một đường tương đối trong repo.
///
/// Chỉ nhận đường tương đối, không `..`, không tuyệt đối/ổ đĩa, không đoạn
/// rỗng/`.`, không `.git`, không đoạn `target` (thư mục target của Cargo luôn
/// riêng theo Q5). Trả về đường đã chuẩn hóa với dấu `/`.
pub fn normalize_entry_path(raw: &str) -> Result<String, (&'static str, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(("empty_path", "Đường rỗng.".to_string()));
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') || has_drive_prefix(trimmed) {
        return Err((
            "absolute_path",
            "Chỉ nhận đường tương đối trong repo, không nhận đường tuyệt đối hay ổ đĩa."
                .to_string(),
        ));
    }
    let replaced = trimmed.replace('\\', "/");
    let mut path = replaced.as_str();
    while let Some(rest) = path.strip_prefix("./") {
        path = rest;
    }
    let path = path.trim_end_matches('/');
    if path.is_empty() {
        return Err((
            "invalid_path",
            "Đường phải trỏ tới một mục trong repo.".to_string(),
        ));
    }
    let mut segments = Vec::new();
    for segment in path.split('/') {
        if segment == ".." {
            return Err((
                "parent_traversal",
                "Đường không được chứa đoạn '..'.".to_string(),
            ));
        }
        if segment.is_empty() || segment == "." {
            return Err((
                "invalid_path",
                "Đường không được có đoạn rỗng hoặc '.'.".to_string(),
            ));
        }
        if segment.eq_ignore_ascii_case(".git") {
            return Err((
                "invalid_path",
                "Đường không được trỏ vào thư mục .git.".to_string(),
            ));
        }
        if segment.chars().any(char::is_control) {
            return Err(("invalid_path", "Đường chứa ký tự điều khiển.".to_string()));
        }
        segments.push(segment);
    }
    if segments.iter().any(|s| s.eq_ignore_ascii_case("target")) {
        return Err((
            "cargo_target",
            "Thư mục target của Cargo không bao giờ được chia sẻ hay sao chép (Q5: target/ riêng mỗi worker)."
                .to_string(),
        ));
    }
    Ok(segments.join("/"))
}

fn path_key(path: &str) -> String {
    if cfg!(windows) {
        path.to_ascii_lowercase()
    } else {
        path.to_string()
    }
}

fn parse_path_list(
    table: &toml::Table,
    key: &str,
    warnings: &mut Vec<WorktreeConfigWarning>,
) -> Vec<String> {
    let Some(value) = table.get(key) else {
        return Vec::new();
    };
    let toml::Value::Array(items) = value else {
        warnings.push(WorktreeConfigWarning::new(
            "invalid_type",
            key,
            "",
            format!("`{key}` phải là mảng chuỗi đường dẫn; đã bỏ qua."),
        ));
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut kept = Vec::new();
    for item in items {
        let toml::Value::String(raw) = item else {
            warnings.push(WorktreeConfigWarning::new(
                "invalid_type",
                key,
                "",
                format!("Mục trong `{key}` không phải chuỗi; đã bỏ qua."),
            ));
            continue;
        };
        match normalize_entry_path(raw) {
            Ok(path) => {
                if seen.insert(path_key(&path)) {
                    kept.push(path);
                } else {
                    warnings.push(WorktreeConfigWarning::new(
                        "duplicate",
                        key,
                        &path,
                        "Đường bị trùng trong cùng danh sách; giữ mục đầu tiên.",
                    ));
                }
            }
            Err((code, message)) => {
                warnings.push(WorktreeConfigWarning::new(code, key, raw.trim(), message));
            }
        }
    }
    kept
}

fn parse_script(
    scripts: &toml::Table,
    key: &str,
    field: &str,
    warnings: &mut Vec<WorktreeConfigWarning>,
) -> Option<String> {
    let value = scripts.get(key)?;
    let toml::Value::String(text) = value else {
        warnings.push(WorktreeConfigWarning::new(
            "invalid_type",
            field,
            "",
            format!("`scripts.{key}` phải là chuỗi; đã bỏ qua."),
        ));
        return None;
    };
    if text.len() > MAX_SCRIPT_BYTES {
        warnings.push(WorktreeConfigWarning::new(
            "script_too_large",
            field,
            "",
            format!("`scripts.{key}` vượt quá {MAX_SCRIPT_BYTES} byte; đã bỏ qua."),
        ));
        return None;
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_string())
}

/// Hàm thuần: đọc nội dung `.windagent/worktree.toml` thành cấu hình + cảnh
/// báo. Không chạm filesystem hay Git; bước kiểm tra tồn tại/bị bỏ qua nằm ở
/// [`load_validated_config`].
pub fn parse_worktree_config(text: &str) -> ParsedWorktreeConfig {
    let mut warnings = Vec::new();
    let mut config = WorktreeConfig::default();
    let table: toml::Table = match text.parse::<toml::Table>() {
        Ok(table) => table,
        Err(error) => {
            warnings.push(WorktreeConfigWarning::new(
                "invalid_toml",
                "file",
                "",
                format!("Không đọc được {WORKTREE_CONFIG_PATH}: {error}"),
            ));
            return ParsedWorktreeConfig { config, warnings };
        }
    };
    for key in table.keys() {
        if !matches!(key.as_str(), "shared" | "copy" | "base" | "scripts") {
            warnings.push(WorktreeConfigWarning::new(
                "unknown_key",
                "file",
                key,
                format!("Khóa `{key}` không được hỗ trợ; đã bỏ qua."),
            ));
        }
    }
    config.shared = parse_path_list(&table, "shared", &mut warnings);
    config.copy = parse_path_list(&table, "copy", &mut warnings);
    if let Some(value) = table.get("base") {
        match value {
            toml::Value::String(base) => {
                let base = base.trim();
                if base.is_empty() || base.starts_with('-') {
                    warnings.push(WorktreeConfigWarning::new(
                        "invalid_base",
                        "base",
                        base,
                        "`base` phải là tên ref Git hợp lệ; đã bỏ qua.",
                    ));
                } else {
                    config.base = Some(base.to_string());
                }
            }
            _ => warnings.push(WorktreeConfigWarning::new(
                "invalid_type",
                "base",
                "",
                "`base` phải là chuỗi tên ref Git; đã bỏ qua.",
            )),
        }
    }
    if let Some(value) = table.get("scripts") {
        match value {
            toml::Value::Table(scripts) => {
                for key in scripts.keys() {
                    if !matches!(key.as_str(), "setup" | "archive") {
                        warnings.push(WorktreeConfigWarning::new(
                            "unknown_key",
                            "scripts",
                            key,
                            format!("Khóa `scripts.{key}` không được hỗ trợ; đã bỏ qua."),
                        ));
                    }
                }
                config.scripts.setup =
                    parse_script(scripts, "setup", "scripts.setup", &mut warnings);
                config.scripts.archive =
                    parse_script(scripts, "archive", "scripts.archive", &mut warnings);
            }
            _ => warnings.push(WorktreeConfigWarning::new(
                "invalid_type",
                "scripts",
                "",
                "`scripts` phải là bảng TOML; đã bỏ qua.",
            )),
        }
    }
    ParsedWorktreeConfig { config, warnings }
}

fn config_file_path(main_root: &Path) -> PathBuf {
    main_root.join(".windagent").join("worktree.toml")
}

/// Đọc tệp cấu hình (chưa kiểm tra filesystem/Git). `None` khi tệp không tồn
/// tại (hành vi y như trước PH16).
fn read_config_file(main_root: &Path) -> Option<ParsedWorktreeConfig> {
    let path = config_file_path(main_root);
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            return Some(ParsedWorktreeConfig {
                config: WorktreeConfig::default(),
                warnings: vec![WorktreeConfigWarning::new(
                    "read_failed",
                    "file",
                    "",
                    format!("Không đọc được {}: {error}", path.display()),
                )],
            });
        }
    };
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Some(ParsedWorktreeConfig {
            config: WorktreeConfig::default(),
            warnings: vec![WorktreeConfigWarning::new(
                "read_failed",
                "file",
                "",
                format!(
                    "{} phải là tệp thường (không phải liên kết).",
                    path.display()
                ),
            )],
        });
    }
    if metadata.len() > MAX_CONFIG_BYTES {
        return Some(ParsedWorktreeConfig {
            config: WorktreeConfig::default(),
            warnings: vec![WorktreeConfigWarning::new(
                "config_too_large",
                "file",
                "",
                format!("{WORKTREE_CONFIG_PATH} vượt quá {MAX_CONFIG_BYTES} byte; đã bỏ qua."),
            )],
        });
    }
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            return Some(ParsedWorktreeConfig {
                config: WorktreeConfig::default(),
                warnings: vec![WorktreeConfigWarning::new(
                    "read_failed",
                    "file",
                    "",
                    format!("Không đọc được {}: {error}", path.display()),
                )],
            });
        }
    };
    Some(parse_worktree_config(&text))
}

fn command_stdout(result: &windagent_agent::CommandResult) -> String {
    let mut text = result.head.clone();
    if result.truncated {
        text.push_str(&result.tail);
    }
    text
}

async fn git_stdout(root: &Path, args: &[&str], cancel: &CancellationToken) -> Option<String> {
    let result = run_git(root, args, cancel.child_token()).await.ok()?;
    matches!(result.status, RunStatus::Exited { code: 0 }).then(|| command_stdout(&result))
}

fn git_exit_code(result: &Result<windagent_agent::CommandResult, String>) -> Option<i32> {
    match result {
        Ok(result) => match result.status {
            RunStatus::Exited { code } => Some(code),
            _ => None,
        },
        Err(_) => None,
    }
}

/// Kiểm tra một đường đã chuẩn hóa theo quy tắc PH16: tồn tại ở checkout
/// chính, (với `shared`) là thư mục, không bị Git theo dõi và bị Git bỏ qua.
async fn check_entry(
    main_root: &Path,
    rel: &str,
    field: &str,
    require_dir: bool,
    cancel: &CancellationToken,
) -> Result<(), WorktreeConfigWarning> {
    let source = main_root.join(rel);
    let metadata = match std::fs::metadata(&source) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(WorktreeConfigWarning::new(
                "missing",
                field,
                rel,
                "Đường không tồn tại ở checkout chính; đã bỏ qua.",
            ));
        }
        Err(error) => {
            return Err(WorktreeConfigWarning::new(
                "missing",
                field,
                rel,
                format!("Không đọc được đường ở checkout chính: {error}"),
            ));
        }
    };
    let tracked = run_git(
        main_root,
        &["ls-files", "--error-unmatch", "--", rel],
        cancel.child_token(),
    )
    .await;
    if git_exit_code(&tracked) == Some(0) {
        return Err(WorktreeConfigWarning::new(
            "tracked",
            field,
            rel,
            "Đường được Git theo dõi (không bị bỏ qua); đã bỏ qua.",
        ));
    }
    let ignored = run_git(
        main_root,
        &["check-ignore", "-q", "--", rel],
        cancel.child_token(),
    )
    .await;
    match git_exit_code(&ignored) {
        Some(0) => {}
        Some(1) => {
            return Err(WorktreeConfigWarning::new(
                "not_ignored",
                field,
                rel,
                "Đường không bị Git bỏ qua (không có trong .gitignore/.git/info/exclude); đã bỏ qua.",
            ));
        }
        _ => {
            return Err(WorktreeConfigWarning::new(
                "git_check_failed",
                field,
                rel,
                "Không chạy được git check-ignore; đã bỏ qua.",
            ));
        }
    }
    if require_dir && !metadata.is_dir() {
        return Err(WorktreeConfigWarning::new(
            "not_directory",
            field,
            rel,
            "`shared` chỉ nhận thư mục; đã bỏ qua.",
        ));
    }
    Ok(())
}

async fn validate_config(
    main_root: &Path,
    parsed: &mut ParsedWorktreeConfig,
    cancel: &CancellationToken,
) {
    let mut shared_keys = HashSet::new();
    let mut shared = Vec::new();
    for rel in std::mem::take(&mut parsed.config.shared) {
        match check_entry(main_root, &rel, "shared", true, cancel).await {
            Ok(()) => {
                shared_keys.insert(path_key(&rel));
                shared.push(rel);
            }
            Err(warning) => parsed.warnings.push(warning),
        }
    }
    parsed.config.shared = shared;
    let mut copy = Vec::new();
    for rel in std::mem::take(&mut parsed.config.copy) {
        if shared_keys.contains(&path_key(&rel)) {
            parsed.warnings.push(WorktreeConfigWarning::new(
                "already_shared",
                "copy",
                &rel,
                "Đường đã được chia sẻ qua `shared`; không sao chép lại.",
            ));
            continue;
        }
        match check_entry(main_root, &rel, "copy", false, cancel).await {
            Ok(()) => copy.push(rel),
            Err(warning) => parsed.warnings.push(warning),
        }
    }
    parsed.config.copy = copy;
}

/// Đọc + kiểm tra đầy đủ cấu hình từ checkout chính. `None` khi không có tệp
/// cấu hình (hành vi cũ).
pub async fn load_validated_config(
    main_root: &Path,
    cancel: &CancellationToken,
) -> Option<ParsedWorktreeConfig> {
    let mut parsed = read_config_file(main_root)?;
    validate_config(main_root, &mut parsed, cancel).await;
    Some(parsed)
}

// ---------------------------------------------------------------------------
// Tệp trạng thái worktree (danh sách junction đã tạo)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WorktreeManifest {
    pub version: u32,
    #[serde(default)]
    pub worktree_id: String,
    #[serde(default)]
    pub main_root: String,
    /// Đường tương đối của các junction/symlink đã tạo trong worktree.
    #[serde(default)]
    pub links: Vec<String>,
    #[serde(default)]
    pub copies: Vec<String>,
    #[serde(default)]
    pub setup_state: SetupState,
    #[serde(default)]
    pub setup_log_tail: Option<String>,
    #[serde(default)]
    pub warnings: Vec<WorktreeConfigWarning>,
}

/// Tệp trạng thái nằm cạnh thư mục worktree, ngoài cây worktree để agent
/// không sửa được và để không lọt vào snapshot/diff.
pub(crate) fn manifest_path(worktree_path: &Path) -> PathBuf {
    let parent = worktree_path.parent().unwrap_or_else(|| Path::new("."));
    let name = worktree_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("worktree");
    parent.join(format!("{name}.worktree-state.json"))
}

fn write_manifest(worktree_path: &Path, manifest: &WorktreeManifest) -> Result<(), String> {
    let path = manifest_path(worktree_path);
    let bytes = serde_json::to_vec_pretty(manifest).map_err(|error| error.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes).map_err(|error| error.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|error| {
        let _ = std::fs::remove_file(&tmp);
        error.to_string()
    })
}

/// Reads the manifest strictly: `Ok(None)` when the file does not exist,
/// `Err` when it exists but cannot be read or parsed (FIX-3: a corrupt
/// manifest must stop removal instead of skipping the unlink step).
fn read_manifest_strict(worktree_path: &Path) -> Result<Option<WorktreeManifest>, String> {
    let path = manifest_path(worktree_path);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!(
                "Không đọc được tệp trạng thái worktree {}: {error}",
                path.display()
            ));
        }
    };
    serde_json::from_str::<WorktreeManifest>(&text)
        .map(Some)
        .map_err(|error| {
            format!(
                "Tệp trạng thái worktree {} bị hỏng: {error}",
                path.display()
            )
        })
}

pub(crate) fn read_manifest(worktree_path: &Path) -> Option<WorktreeManifest> {
    read_manifest_strict(worktree_path).ok().flatten()
}

/// Thông tin worktree đọc lại từ tệp trạng thái (cho `open_existing_worktree`).
#[derive(Debug, Clone, Default)]
pub(crate) struct WorktreeMeta {
    pub setup_state: SetupState,
    pub setup_log_tail: Option<String>,
    pub warnings: Vec<WorktreeConfigWarning>,
}

pub(crate) fn load_meta(worktree_path: &Path) -> WorktreeMeta {
    match read_manifest(worktree_path) {
        Some(manifest) => WorktreeMeta {
            setup_state: manifest.setup_state,
            setup_log_tail: manifest.setup_log_tail,
            warnings: manifest.warnings,
        },
        None => WorktreeMeta::default(),
    }
}

// ---------------------------------------------------------------------------
// Liên kết thư mục: junction (Windows) / symlink (Unix)
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn create_dir_link(link: &Path, target: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
    const MAX_REPARSE_BUFFER: usize = 16 * 1024;

    let absolute = std::path::absolute(target).map_err(|error| error.to_string())?;
    let target_text = absolute.to_string_lossy();
    let target_text = target_text.trim_start_matches(r"\\?\");
    let substitute: Vec<u16> = format!(r"\??\{target_text}").encode_utf16().collect();
    let print: Vec<u16> = target_text.encode_utf16().collect();
    let substitute_bytes = substitute.len() * 2;
    let print_bytes = print.len() * 2;
    let data_length = 8 + substitute_bytes + 2 + print_bytes + 2;
    if data_length + 8 > MAX_REPARSE_BUFFER || data_length > u16::MAX as usize {
        return Err("đường dẫn quá dài cho junction".to_string());
    }
    let mut buffer = vec![0u8; 8 + data_length];
    buffer[0..4].copy_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buffer[4..6].copy_from_slice(&(data_length as u16).to_le_bytes());
    // buffer[6..8] là Reserved = 0.
    buffer[8..10].copy_from_slice(&0u16.to_le_bytes()); // SubstituteNameOffset
    buffer[10..12].copy_from_slice(&(substitute_bytes as u16).to_le_bytes());
    buffer[12..14].copy_from_slice(&((substitute_bytes + 2) as u16).to_le_bytes()); // PrintNameOffset
    buffer[14..16].copy_from_slice(&(print_bytes as u16).to_le_bytes());
    let mut offset = 16;
    for unit in &substitute {
        buffer[offset..offset + 2].copy_from_slice(&unit.to_le_bytes());
        offset += 2;
    }
    offset += 2; // NUL sau SubstituteName
    for unit in &print {
        buffer[offset..offset + 2].copy_from_slice(&unit.to_le_bytes());
        offset += 2;
    }

    std::fs::create_dir(link).map_err(|error| error.to_string())?;
    // `canonicalize` returns the verbatim `\\?\` path, so CreateFileW works
    // for worktree/profile paths longer than MAX_PATH (FIX-3).
    let wide_path = match std::fs::canonicalize(link) {
        Ok(path) => path,
        Err(error) => {
            let _ = std::fs::remove_dir(link);
            return Err(format!("Không chuẩn hóa được đường dẫn liên kết: {error}"));
        }
    };
    let wide: Vec<u16> = wide_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: các con trỏ đều hợp lệ, buffer sống trong suốt lời gọi, wide
    // kết thúc bằng NUL.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        let error = std::io::Error::last_os_error();
        let _ = std::fs::remove_dir(link);
        return Err(format!("CreateFileW thất bại: {error}"));
    }
    let mut returned = 0u32;
    // SAFETY: handle mở hợp lệ; buffer và độ dài khớp REPARSE_DATA_BUFFER kiểu
    // mount point.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_SET_REPARSE_POINT,
            buffer.as_ptr().cast(),
            buffer.len() as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    let error = std::io::Error::last_os_error();
    // SAFETY: đóng handle vừa mở.
    unsafe {
        CloseHandle(handle);
    }
    if ok == 0 {
        let _ = std::fs::remove_dir(link);
        return Err(format!(
            "DeviceIoControl(FSCTL_SET_REPARSE_POINT) thất bại: {error}"
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn create_dir_link(link: &Path, target: &Path) -> Result<(), String> {
    std::os::unix::fs::symlink(target, link).map_err(|error| error.to_string())
}

#[cfg(not(any(windows, unix)))]
fn create_dir_link(_link: &Path, _target: &Path) -> Result<(), String> {
    Err("nền tảng không hỗ trợ liên kết thư mục".to_string())
}

fn is_link(metadata: &std::fs::Metadata, path: &Path) -> bool {
    metadata.file_type().is_symlink() || windagent_platform::fs::is_reparse_point(path)
}

/// Gỡ đúng bản thân liên kết (junction/symlink), tuyệt đối không đệ quy vào
/// đích. Trả `Ok(true)` nếu đã gỡ một liên kết, `Ok(false)` nếu mục không tồn
/// tại hoặc không phải liên kết.
fn unlink_link(path: &Path) -> Result<bool, String> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.to_string()),
    };
    if !is_link(&metadata, path) {
        return Ok(false);
    }
    #[cfg(windows)]
    {
        // Junction và symlink thư mục gỡ bằng remove_dir; symlink tệp gỡ bằng
        // remove_file. Cả hai chỉ gỡ bản thân liên kết, không đụng đích.
        match std::fs::remove_dir(path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Err(dir_error) => match std::fs::remove_file(path) {
                Ok(()) => Ok(true),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
                Err(_) => Err(dir_error.to_string()),
            },
        }
    }
    #[cfg(not(windows))]
    {
        match std::fs::remove_file(path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Err(error) => Err(error.to_string()),
        }
    }
}

// ---------------------------------------------------------------------------
// Sao chép đệ quy
// ---------------------------------------------------------------------------

const MAX_COPY_DEPTH: u32 = 64;

fn copy_entry(source: &Path, destination: &Path, depth: u32) -> Result<(), String> {
    if depth > MAX_COPY_DEPTH {
        return Err("cây sao chép quá sâu (có thể có vòng liên kết)".to_string());
    }
    let link_meta = std::fs::symlink_metadata(source).map_err(|error| error.to_string())?;
    if is_link(&link_meta, source) {
        let target = std::fs::metadata(source).map_err(|error| error.to_string())?;
        if target.is_dir() {
            // Never follow directory symlinks/junctions while copying: they
            // could pull external trees in or loop (FIX-3).
            return Err(format!(
                "không sao chép thư mục liên kết (symlink/junction): {}",
                source.display()
            ));
        }
    }
    let metadata = std::fs::metadata(source).map_err(|error| error.to_string())?;
    if metadata.is_dir() {
        std::fs::create_dir_all(destination).map_err(|error| error.to_string())?;
        let entries = std::fs::read_dir(source).map_err(|error| error.to_string())?;
        for entry in entries {
            let entry = entry.map_err(|error| error.to_string())?;
            let name = entry.file_name();
            copy_entry(&entry.path(), &destination.join(name), depth + 1)?;
        }
        return Ok(());
    }
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::copy(source, destination)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

// ---------------------------------------------------------------------------
// Script setup/archive qua đường chạy lệnh + sandbox của host
// ---------------------------------------------------------------------------

/// Chọn backend sandbox giống host cho lệnh nền/eval (`eval_sandbox_mode`):
/// cấu hình `settings.sandbox` (mặc định restricted), hạ xuống `job_only` khi
/// lệnh được phân loại cài đặt/tải hoặc git remote, trừ khi quyền ghi
/// workspace đã bị thu hồi.
pub(crate) fn script_sandbox_mode(
    state: &HostState,
    worktree_root: &Path,
    script: &str,
) -> SandboxMode {
    let settings = state.settings_snapshot();
    let configured = settings
        .sandbox
        .as_ref()
        .map(|sandbox| sandbox.mode)
        .unwrap_or(SandboxMode::Restricted);
    if configured == SandboxMode::Restricted
        && windagent_platform::sandbox::is_workspace_write_revoked(
            state.profile_root.root(),
            worktree_root,
        )
        .unwrap_or(true)
    {
        return SandboxMode::Restricted;
    }
    let root = worktree_root.to_string_lossy();
    let workspace_root = CanonicalPath::new(&root);
    let secret_dirs: Vec<CanonicalPath> = windagent_workspace::SECRET_DIRS
        .iter()
        .map(|name| CanonicalPath::new(&worktree_root.join(name).to_string_lossy()))
        .collect();
    let context = CommandContext {
        workspace_root: &workspace_root,
        secret_dirs: &secret_dirs,
    };
    let classification = windagent_policy::classify(script, Shell::Pwsh, &context);
    match windagent_policy::sandbox_backend(configured, &classification, false) {
        windagent_policy::SandboxBackend::Restricted => SandboxMode::Restricted,
        windagent_policy::SandboxBackend::JobOnly => SandboxMode::JobOnly,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScriptOutcome {
    pub state: SetupState,
    pub exit_code: Option<i32>,
    pub status: &'static str,
    pub log_tail: String,
    pub duration_ms: u64,
}

fn tail_excerpt(text: &str) -> String {
    let trimmed = text.trim();
    let count = trimmed.chars().count();
    if count <= LOG_TAIL_CHARS {
        return trimmed.to_string();
    }
    let skip = count - LOG_TAIL_CHARS;
    trimmed.chars().skip(skip).collect()
}

/// Chạy một script worktree qua `windagent_agent::run_command` (Job Object,
/// môi trường đã lọc, sandbox restricted/job_only như lệnh host) trong
/// `worktree_root`, thời hạn [`DEFAULT_SCRIPT_TIMEOUT`].
pub(crate) async fn run_worktree_script(
    state: &HostState,
    worktree_root: &Path,
    script: &str,
    cancel: CancellationToken,
) -> ScriptOutcome {
    let mode = script_sandbox_mode(state, worktree_root, script);
    let mut spec = RunSpec::new(script.to_string(), Shell::Pwsh, worktree_root.to_path_buf());
    spec.timeout = DEFAULT_SCRIPT_TIMEOUT;
    spec.sandbox = Some(SandboxSpec {
        profile_root: state.profile_root.root().to_path_buf(),
        workspace_root: worktree_root.to_path_buf(),
        mode,
        network: false,
        fail_restricted_for_test: false,
    });
    let result = run_command(spec, None, cancel, |_| {}).await;
    match result {
        Ok(result) => {
            let duration_ms = u64::try_from(result.duration.as_millis()).unwrap_or(u64::MAX);
            let (state, status) = match result.status {
                RunStatus::Exited { code: 0 } => (SetupState::Succeeded, "exited"),
                RunStatus::Exited { .. } => (SetupState::Failed, "exited"),
                RunStatus::TimedOut => (SetupState::Failed, "timed_out"),
                RunStatus::Cancelled => (SetupState::Failed, "cancelled"),
            };
            let raw_tail = if result.tail.trim().is_empty() {
                result.head.as_str()
            } else {
                result.tail.as_str()
            };
            ScriptOutcome {
                state,
                exit_code: result.exit_code,
                status,
                log_tail: tail_excerpt(raw_tail),
                duration_ms,
            }
        }
        Err(error) => ScriptOutcome {
            state: SetupState::Failed,
            exit_code: None,
            status: "spawn_failed",
            log_tail: tail_excerpt(&error.to_string()),
            duration_ms: 0,
        },
    }
}

// ---------------------------------------------------------------------------
// Áp dụng khi tạo worktree
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub(crate) struct CreateApply {
    pub setup_state: SetupState,
    pub setup_log_tail: Option<String>,
    pub warnings: Vec<WorktreeConfigWarning>,
}

fn log_warning(state: &HostState, worktree_id: &str, warning: &WorktreeConfigWarning) {
    state.log.log(
        "worktree_config_warning",
        json!({
            "worktree_id": worktree_id,
            "code": warning.code,
            "field": warning.field,
            "path": warning.path,
            "message": warning.message,
        }),
    );
}

fn log_warnings(state: &HostState, worktree_id: &str, warnings: &[WorktreeConfigWarning]) {
    for warning in warnings {
        log_warning(state, worktree_id, warning);
    }
}

fn push_warning(
    state: &HostState,
    worktree_id: &str,
    warnings: &mut Vec<WorktreeConfigWarning>,
    code: &str,
    field: &str,
    path: &str,
    message: impl Into<String>,
) {
    let warning = WorktreeConfigWarning::new(code, field, path, message);
    log_warning(state, worktree_id, &warning);
    warnings.push(warning);
}

/// Áp dụng `.windagent/worktree.toml` ngay sau `git worktree add`: tạo
/// junction cho `shared`, sao chép `copy`, ghi tệp trạng thái, rồi chạy
/// `scripts.setup`. Không có tệp cấu hình → không làm gì (hành vi cũ).
pub(crate) async fn apply_on_create(
    state: &HostState,
    main_root: &Path,
    worktree_root: &Path,
    worktree_id: &str,
    cancel: &CancellationToken,
) -> CreateApply {
    let Some(mut parsed) = load_validated_config(main_root, cancel).await else {
        return CreateApply::default();
    };
    let mut warnings = std::mem::take(&mut parsed.warnings);
    let config = parsed.config;
    log_warnings(state, worktree_id, &warnings);
    if config.is_empty() {
        return CreateApply {
            setup_state: SetupState::NotApplicable,
            setup_log_tail: None,
            warnings,
        };
    }
    let mut manifest = WorktreeManifest {
        version: MANIFEST_VERSION,
        worktree_id: worktree_id.to_string(),
        main_root: main_root.to_string_lossy().into_owned(),
        // Ghi danh sách dự kiến TRƯỚC khi tạo liên kết để host chết giữa
        // chừng vẫn gỡ được ở lần dọn sau.
        links: config.shared.clone(),
        copies: config.copy.clone(),
        setup_state: SetupState::NotApplicable,
        setup_log_tail: None,
        warnings: warnings.clone(),
    };
    if let Err(error) = write_manifest(worktree_root, &manifest) {
        push_warning(
            state,
            worktree_id,
            &mut warnings,
            "manifest_write_failed",
            "file",
            "",
            format!("Không ghi được tệp trạng thái worktree; bỏ qua cấu hình: {error}"),
        );
        return CreateApply {
            setup_state: SetupState::NotApplicable,
            setup_log_tail: None,
            warnings,
        };
    }
    let mut links = Vec::new();
    for rel in &config.shared {
        let destination = worktree_root.join(rel);
        if std::fs::symlink_metadata(&destination).is_ok() {
            push_warning(
                state,
                worktree_id,
                &mut warnings,
                "destination_exists",
                "shared",
                rel,
                "Đích đã tồn tại trong worktree; không ghi đè liên kết.",
            );
            continue;
        }
        if let Some(parent) = destination.parent()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            push_warning(
                state,
                worktree_id,
                &mut warnings,
                "link_failed",
                "shared",
                rel,
                format!("Không tạo được thư mục cha: {error}"),
            );
            continue;
        }
        match create_dir_link(&destination, &main_root.join(rel)) {
            Ok(()) => links.push(rel.clone()),
            Err(error) => push_warning(
                state,
                worktree_id,
                &mut warnings,
                "link_failed",
                "shared",
                rel,
                format!("Không tạo được liên kết: {error}"),
            ),
        }
    }
    let mut copies = Vec::new();
    for rel in &config.copy {
        let destination = worktree_root.join(rel);
        if std::fs::symlink_metadata(&destination).is_ok() {
            push_warning(
                state,
                worktree_id,
                &mut warnings,
                "destination_exists",
                "copy",
                rel,
                "Đích đã tồn tại trong worktree; không ghi đè bản sao.",
            );
            continue;
        }
        match copy_entry(&main_root.join(rel), &destination, 0) {
            Ok(()) => copies.push(rel.clone()),
            Err(error) => {
                // Dọn phần sao chép dở (đích chưa tồn tại trước đó).
                if let Ok(metadata) = std::fs::symlink_metadata(&destination) {
                    if metadata.is_dir() {
                        let _ = std::fs::remove_dir_all(&destination);
                    } else {
                        let _ = std::fs::remove_file(&destination);
                    }
                }
                push_warning(
                    state,
                    worktree_id,
                    &mut warnings,
                    "copy_failed",
                    "copy",
                    rel,
                    format!("Sao chép thất bại: {error}"),
                );
            }
        }
    }
    manifest.links = links;
    manifest.copies = copies;
    manifest.warnings = warnings.clone();
    if let Err(error) = write_manifest(worktree_root, &manifest) {
        // Danh sách dự kiến vẫn còn trong tệp cũ nên việc gỡ liên kết vẫn an toàn.
        push_warning(
            state,
            worktree_id,
            &mut warnings,
            "manifest_write_failed",
            "file",
            "",
            format!("Không cập nhật được tệp trạng thái worktree: {error}"),
        );
    }
    let mut setup_state = SetupState::NotApplicable;
    let mut setup_log_tail = None;
    if let Some(script) = config.scripts.setup.as_deref() {
        manifest.setup_state = SetupState::Running;
        manifest.warnings = warnings.clone();
        let _ = write_manifest(worktree_root, &manifest);
        let outcome = run_worktree_script(state, worktree_root, script, cancel.child_token()).await;
        setup_state = outcome.state;
        setup_log_tail = Some(outcome.log_tail.clone());
        state.log.log(
            "worktree_setup",
            json!({
                "worktree_id": worktree_id,
                "state": outcome.state,
                "exit_code": outcome.exit_code,
                "status": outcome.status,
                "duration_ms": outcome.duration_ms,
                "log_tail": outcome.log_tail,
            }),
        );
        manifest.setup_state = outcome.state;
        manifest.setup_log_tail = Some(outcome.log_tail);
        manifest.warnings = warnings.clone();
        let _ = write_manifest(worktree_root, &manifest);
    }
    CreateApply {
        setup_state,
        setup_log_tail,
        warnings,
    }
}

// ---------------------------------------------------------------------------
// Gỡ worktree an toàn
// ---------------------------------------------------------------------------

fn unlink_manifest_links(worktree_root: &Path) -> Result<Vec<String>, String> {
    let Some(manifest) = read_manifest_strict(worktree_root)? else {
        return Ok(Vec::new());
    };
    let mut removed = Vec::new();
    for rel in &manifest.links {
        // Kiểm tra lại đường trong tệp trạng thái (phòng thủ: không cho `..`
        // hay đường tuyệt đối thoát khỏi cây worktree).
        let Ok(normalized) = normalize_entry_path(rel) else {
            continue;
        };
        let destination = worktree_root.join(&normalized);
        if unlink_link(&destination)
            .map_err(|error| format!("Không gỡ được liên kết {normalized}: {error}"))?
        {
            removed.push(normalized);
        }
    }
    Ok(removed)
}

/// Chạy `scripts.archive` (nếu có, đọc từ checkout chính) rồi gỡ mọi
/// junction/symlink đã ghi trong tệp trạng thái TRƯỚC khi cây worktree bị xóa.
/// Archive lỗi chỉ ghi log cảnh báo; lỗi gỡ liên kết trả `Err` để bên gọi
/// không xóa cây.
pub(crate) async fn prepare_removal(state: &HostState, worktree_root: &Path) -> Result<(), String> {
    let Some(manifest) = read_manifest_strict(worktree_root)? else {
        return Ok(());
    };
    let main_root = PathBuf::from(&manifest.main_root);
    if !manifest.main_root.is_empty()
        && main_root.is_dir()
        && worktree_root.is_dir()
        && let Some(parsed) = read_config_file(&main_root)
        && let Some(script) = parsed.config.scripts.archive.as_deref()
    {
        let outcome =
            run_worktree_script(state, worktree_root, script, state.shutdown.child_token()).await;
        state.log.log(
            "worktree_archive",
            json!({
                "worktree_id": manifest.worktree_id,
                "state": outcome.state,
                "exit_code": outcome.exit_code,
                "status": outcome.status,
                "duration_ms": outcome.duration_ms,
                "log_tail": outcome.log_tail,
            }),
        );
        if outcome.state != SetupState::Succeeded {
            state.log.log(
                "worktree_archive_failed",
                json!({
                    "worktree_id": manifest.worktree_id,
                    "log_tail": outcome.log_tail,
                }),
            );
        }
    }
    unlink_manifest_links(worktree_root)?;
    Ok(())
}

/// Xóa tệp trạng thái sau khi thư mục worktree đã bị xóa.
pub(crate) fn finish_removal(worktree_root: &Path) {
    let _ = std::fs::remove_file(manifest_path(worktree_root));
}

/// Dọn worktree vừa tạo khi script setup thất bại: gỡ liên kết trước, rồi
/// `git worktree remove --force`, rồi xóa phần còn sót.
pub(crate) async fn cleanup_failed_create(
    state: &std::sync::Arc<crate::state::HostState>,
    main_root: &Path,
    worktree_root: &Path,
) -> Result<(), String> {
    unlink_manifest_links(worktree_root)?;
    let _worktree_lock = crate::subagents::lock_worktree_repo(state, main_root).await;
    let _ = run_git(
        worktree_root,
        &[
            "worktree",
            "remove",
            "--force",
            worktree_root.to_string_lossy().as_ref(),
        ],
        CancellationToken::new(),
    )
    .await;
    match std::fs::remove_dir_all(worktree_root) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    finish_removal(worktree_root);
    let _ = run_git(main_root, &["worktree", "prune"], CancellationToken::new()).await;
    Ok(())
}

// ---------------------------------------------------------------------------
// Base tụt (PH16 cung cấp hàm; PH08 chèn vào preamble worker)
// ---------------------------------------------------------------------------

/// Kết quả tính base tụt của một worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseBehind {
    /// Ref nền (upstream hoặc `base` cấu hình).
    pub base: String,
    /// Số commit worktree HEAD đứng sau base.
    pub behind: u64,
    /// Tối đa 5 tiêu đề commit gần nhất trên base mà worktree chưa có.
    pub subjects: Vec<String>,
}

/// Hàm thuần: dựng [`BaseBehind`] từ số commit và tiêu đề; trả `None` khi
/// không tụt (`behind == 0`). Tiêu đề rỗng bị bỏ, tối đa
/// [`BASE_BEHIND_SUBJECT_LIMIT`] tiêu đề.
pub fn base_behind_from_parts(behind: u64, base: &str, subjects: &[String]) -> Option<BaseBehind> {
    if behind == 0 {
        return None;
    }
    let base = base.trim();
    if base.is_empty() {
        return None;
    }
    let subjects = subjects
        .iter()
        .map(|subject| subject.trim())
        .filter(|subject| !subject.is_empty())
        .take(BASE_BEHIND_SUBJECT_LIMIT)
        .map(str::to_string)
        .collect();
    Some(BaseBehind {
        base: base.to_string(),
        behind,
        subjects,
    })
}

/// Hàm thuần: câu cảnh báo preamble theo mẫu DES-ORCH-013 mục 12; `None` khi
/// không tụt.
pub fn base_behind_warning(info: &BaseBehind) -> Option<String> {
    if info.behind == 0 {
        return None;
    }
    let subjects = if info.subjects.is_empty() {
        "(none)".to_string()
    } else {
        info.subjects.join("; ")
    };
    Some(format!(
        "Your worktree HEAD is {} commits behind {}. The 5 most recent subjects on {} not in your worktree: {}. If any look relevant to your task, either pull them in or escalate to the coordinator before starting.",
        info.behind, info.base, info.base, subjects
    ))
}

fn is_hex_sha(value: &str) -> bool {
    value.len() >= 7 && value.chars().all(|c| c.is_ascii_hexdigit())
}

/// Tính base tụt bằng Git (chỉ đọc ref cục bộ, KHÔNG gọi mạng/fetch).
///
/// `configured_base` là `base` trong `.windagent/worktree.toml`; `None` thì
/// dùng upstream của nhánh hiện tại ở checkout chính, không có upstream thì
/// trả `None`. Trả `None` khi worktree không tụt hoặc không xác định được
/// base/HEAD.
pub async fn worktree_base_behind(
    main_root: &Path,
    worktree_path: &Path,
    configured_base: Option<&str>,
    cancel: &CancellationToken,
) -> Option<BaseBehind> {
    let configured = configured_base
        .map(str::trim)
        .filter(|base| !base.is_empty());
    if configured.is_some_and(|base| base.starts_with('-')) {
        return None;
    }
    let base_label = match configured {
        Some(base) => base.to_string(),
        None => {
            let upstream = git_stdout(
                main_root,
                &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
                cancel,
            )
            .await?;
            let name = upstream.trim().to_string();
            if name.is_empty() {
                return None;
            }
            name
        }
    };
    let base_sha = git_stdout(
        main_root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{base_label}^{{commit}}"),
        ],
        cancel,
    )
    .await?;
    let base_sha = base_sha.trim();
    if !is_hex_sha(base_sha) {
        return None;
    }
    let head_sha = git_stdout(
        worktree_path,
        &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
        cancel,
    )
    .await?;
    let head_sha = head_sha.trim();
    if !is_hex_sha(head_sha) {
        return None;
    }
    let range = format!("{head_sha}..{base_sha}");
    let count_text = git_stdout(main_root, &["rev-list", "--count", &range], cancel).await?;
    let behind: u64 = count_text.trim().parse().ok()?;
    if behind == 0 {
        return None;
    }
    let log_text = git_stdout(
        main_root,
        &[
            "--no-pager",
            "log",
            "--no-color",
            "--format=%s",
            "-n",
            "5",
            &range,
        ],
        cancel,
    )
    .await?;
    let subjects: Vec<String> = log_text
        .lines()
        .map(|line| line.trim_end_matches('\r').trim().to_string())
        .filter(|line| !line.is_empty())
        .take(BASE_BEHIND_SUBJECT_LIMIT)
        .collect();
    base_behind_from_parts(behind, &base_label, &subjects)
}

/// Tiện ích cho PH08: dùng `base` trong `.windagent/worktree.toml` (nếu có),
/// không có thì upstream của nhánh hiện tại ở checkout chính.
pub async fn worktree_base_behind_configured(
    main_root: &Path,
    worktree_path: &Path,
    cancel: &CancellationToken,
) -> Option<BaseBehind> {
    let base = read_config_file(main_root).and_then(|parsed| parsed.config.base);
    worktree_base_behind(main_root, worktree_path, base.as_deref(), cancel).await
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::HostPaths;
    use crate::subagents::{create_worktree_from_head, remove_worktree};
    use std::process::Command;
    use std::sync::Arc;
    use windagent_protocol::Profile;

    fn warning_codes(warnings: &[WorktreeConfigWarning], field: &str, path: &str) -> Vec<String> {
        warnings
            .iter()
            .filter(|warning| warning.field == field && warning.path == path)
            .map(|warning| warning.code.clone())
            .collect()
    }

    #[test]
    fn parse_config_accepts_shared_copy_scripts_and_base() {
        let text = r#"
# cấu hình mẫu
shared = ["node_modules", ".cache/"]
copy = [".env", "./config/local.json"]
base = "main"

[scripts]
setup = "bun install --frozen-lockfile"
archive = 'Write-Output "bye"'
"#;
        let parsed = parse_worktree_config(text);
        assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);
        assert_eq!(parsed.config.shared, vec!["node_modules", ".cache"]);
        assert_eq!(parsed.config.copy, vec![".env", "config/local.json"]);
        assert_eq!(parsed.config.base.as_deref(), Some("main"));
        assert_eq!(
            parsed.config.scripts.setup.as_deref(),
            Some("bun install --frozen-lockfile")
        );
        assert_eq!(
            parsed.config.scripts.archive.as_deref(),
            Some("Write-Output \"bye\"")
        );
    }

    #[test]
    fn parse_config_drops_bad_paths_with_structured_warnings() {
        let text = r#"
shared = ["/etc", "../up", "C:\\abs", "\\\\server\\share", "target", "crates/app/target", ".git/config", "a//b", "node_modules", "node_modules"]
copy = [".env/", ".env", "x/../y", ".gitignore"]
"#;
        let parsed = parse_worktree_config(text);
        // Đường hợp lệ duy nhất được giữ lại.
        assert_eq!(parsed.config.shared, vec!["node_modules"]);
        assert_eq!(parsed.config.copy, vec![".env", ".gitignore"]);

        assert_eq!(
            warning_codes(&parsed.warnings, "shared", "/etc"),
            vec!["absolute_path"]
        );
        assert_eq!(
            warning_codes(&parsed.warnings, "shared", "C:\\abs"),
            vec!["absolute_path"]
        );
        assert_eq!(
            warning_codes(&parsed.warnings, "shared", "\\\\server\\share"),
            vec!["absolute_path"]
        );
        assert_eq!(
            warning_codes(&parsed.warnings, "shared", "../up"),
            vec!["parent_traversal"]
        );
        assert_eq!(
            warning_codes(&parsed.warnings, "shared", "target"),
            vec!["cargo_target"]
        );
        assert_eq!(
            warning_codes(&parsed.warnings, "shared", "crates/app/target"),
            vec!["cargo_target"]
        );
        assert_eq!(
            warning_codes(&parsed.warnings, "shared", ".git/config"),
            vec!["invalid_path"]
        );
        assert_eq!(
            warning_codes(&parsed.warnings, "shared", "a//b"),
            vec!["invalid_path"]
        );
        // Mục trùng bị bỏ với cảnh báo `duplicate`: `node_modules` ở shared,
        // `.env` (sau khi `.env/` chuẩn hóa) ở copy.
        assert_eq!(
            warning_codes(&parsed.warnings, "shared", "node_modules"),
            vec!["duplicate"]
        );
        assert_eq!(
            warning_codes(&parsed.warnings, "copy", ".env"),
            vec!["duplicate"]
        );
        // copy `x/../y` bị bỏ vì có `..`.
        assert_eq!(
            warning_codes(&parsed.warnings, "copy", "x/../y"),
            vec!["parent_traversal"]
        );
    }

    #[test]
    fn parse_config_warns_on_wrong_types_and_invalid_base() {
        let text = r#"
shared = "node_modules"
copy = [1]
base = "-bad"
unknown = true

[scripts]
setup = 5
"#;
        let parsed = parse_worktree_config(text);
        assert!(parsed.config.shared.is_empty());
        assert!(parsed.config.copy.is_empty());
        assert!(parsed.config.base.is_none());
        assert!(parsed.config.scripts.setup.is_none());
        assert!(
            parsed
                .warnings
                .iter()
                .any(|warning| warning.code == "invalid_type" && warning.field == "shared")
        );
        assert!(
            parsed
                .warnings
                .iter()
                .any(|warning| warning.code == "invalid_type" && warning.field == "copy")
        );
        assert!(
            parsed
                .warnings
                .iter()
                .any(|warning| warning.code == "invalid_type" && warning.field == "scripts.setup")
        );
        assert!(
            parsed
                .warnings
                .iter()
                .any(|warning| warning.code == "invalid_base" && warning.field == "base")
        );
        assert!(
            parsed
                .warnings
                .iter()
                .any(|warning| warning.code == "unknown_key" && warning.path == "unknown")
        );
    }

    #[test]
    fn parse_config_reports_invalid_toml_without_failing() {
        let parsed = parse_worktree_config("shared = [\"node_modules\"");
        assert!(parsed.config.is_empty());
        assert_eq!(parsed.warnings.len(), 1);
        assert_eq!(parsed.warnings[0].code, "invalid_toml");
        assert_eq!(parsed.warnings[0].field, "file");
    }

    #[cfg(windows)]
    fn git_command(repo: &Path, args: &[&str]) -> std::process::Output {
        use std::os::windows::process::CommandExt;
        Command::new("git")
            .creation_flags(0x0800_0000)
            .args(args)
            .current_dir(repo)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .expect("git")
    }

    #[cfg(windows)]
    fn git_ok(repo: &Path, args: &[&str]) -> String {
        let output = git_command(repo, args);
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    #[cfg(windows)]
    fn write_file(root: &Path, relative: &str, content: &str) {
        let target = root.join(relative);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).expect("create parent");
        }
        std::fs::write(target, content).expect("write fixture");
    }

    #[cfg(windows)]
    fn init_repo(root: &Path, files: &[(&str, &str)]) {
        for (relative, content) in files {
            write_file(root, relative, content);
        }
        git_ok(root, &["init", "--quiet", "-b", "main"]);
        git_ok(root, &["add", "."]);
        git_ok(root, &["commit", "--quiet", "-m", "init"]);
    }

    #[cfg(windows)]
    fn open_state(base: &Path) -> Arc<HostState> {
        let paths = HostPaths::from_root(Profile::Dev, &base.join("profile")).expect("host paths");
        HostState::new(paths).expect("HostState")
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn validate_config_warns_missing_tracked_not_ignored_and_not_directory() {
        let temp = tempfile::tempdir().expect("temp");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        init_repo(
            &repo,
            &[
                (".gitignore", "node_modules/\n.env\nignored-dir/\n"),
                ("tracked.txt", "tracked"),
                ("node_modules/a.txt", "shared"),
                ("ignored-dir/b.txt", "ignored"),
                (".env", "SECRET=1"),
            ],
        );
        // Tệp không được theo dõi và không bị bỏ qua.
        write_file(&repo, "plain.txt", "plain");
        write_file(
            &repo,
            WORKTREE_CONFIG_PATH,
            r#"
shared = ["node_modules", "ignored-dir", "tracked.txt", "plain.txt", "ghost", ".env"]
copy = [".env", "ghost2"]
"#,
        );
        let parsed = load_validated_config(&repo, &CancellationToken::new())
            .await
            .expect("config file exists");
        assert_eq!(parsed.config.shared, vec!["node_modules", "ignored-dir"]);
        assert_eq!(parsed.config.copy, vec![".env"]);
        assert_eq!(
            warning_codes(&parsed.warnings, "shared", "tracked.txt"),
            vec!["tracked"]
        );
        assert_eq!(
            warning_codes(&parsed.warnings, "shared", "plain.txt"),
            vec!["not_ignored"]
        );
        assert_eq!(
            warning_codes(&parsed.warnings, "shared", "ghost"),
            vec!["missing"]
        );
        assert_eq!(
            warning_codes(&parsed.warnings, "shared", ".env"),
            vec!["not_directory"]
        );
        assert_eq!(
            warning_codes(&parsed.warnings, "copy", "ghost2"),
            vec!["missing"]
        );
        // Không có tệp cấu hình → None (hành vi cũ).
        let empty = temp.path().join("no-config");
        std::fs::create_dir_all(&empty).expect("dir");
        assert!(
            load_validated_config(&empty, &CancellationToken::new())
                .await
                .is_none()
        );
    }

    #[test]
    fn base_behind_pure_summary_is_none_when_not_behind_and_caps_subjects() {
        assert!(base_behind_from_parts(0, "origin/main", &["x".to_string()]).is_none());
        let subjects: Vec<String> = (1..=7).map(|index| format!("subject {index}")).collect();
        let summary = base_behind_from_parts(3, "origin/main", &subjects).expect("behind");
        assert_eq!(summary.behind, 3);
        assert_eq!(summary.base, "origin/main");
        assert_eq!(summary.subjects.len(), 5);
        assert_eq!(summary.subjects[0], "subject 1");
        assert_eq!(summary.subjects[4], "subject 5");
        let warning = base_behind_warning(&summary).expect("warning");
        assert_eq!(
            warning,
            "Your worktree HEAD is 3 commits behind origin/main. The 5 most recent subjects on origin/main not in your worktree: subject 1; subject 2; subject 3; subject 4; subject 5. If any look relevant to your task, either pull them in or escalate to the coordinator before starting."
        );
        // Không tụt thì không bao giờ có cảnh báo.
        assert!(
            base_behind_warning(&BaseBehind {
                base: "main".to_string(),
                behind: 0,
                subjects: vec!["x".to_string()],
            })
            .is_none()
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn base_behind_git_counts_commits_and_subjects() {
        let temp = tempfile::tempdir().expect("temp");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        init_repo(&repo, &[("a.txt", "0")]);
        let first = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        let old_worktree = temp.path().join("wt-old");
        git_ok(
            &repo,
            &[
                "worktree",
                "add",
                "--detach",
                old_worktree.to_string_lossy().as_ref(),
                &first,
            ],
        );
        for (index, subject) in ["fix one", "fix two", "fix three"].iter().enumerate() {
            write_file(&repo, "a.txt", &format!("change {index}"));
            git_ok(&repo, &["commit", "--quiet", "-am", subject]);
        }
        let cancel = CancellationToken::new();
        let behind = worktree_base_behind(&repo, &old_worktree, Some("main"), &cancel)
            .await
            .expect("worktree is behind main");
        assert_eq!(behind.base, "main");
        assert_eq!(behind.behind, 3);
        assert_eq!(behind.subjects, vec!["fix three", "fix two", "fix one"]);

        // Không có `base` cấu hình và nhánh chính không có upstream → bỏ qua.
        assert!(
            worktree_base_behind(&repo, &old_worktree, None, &cancel)
                .await
                .is_none()
        );
        // Có upstream cục bộ (không mạng) → dùng upstream làm base.
        git_ok(&repo, &["branch", "base-ref", "main"]);
        git_ok(&repo, &["branch", "--set-upstream-to=base-ref", "main"]);
        let behind = worktree_base_behind(&repo, &old_worktree, None, &cancel)
            .await
            .expect("worktree is behind upstream");
        assert_eq!(behind.base, "base-ref");
        assert_eq!(behind.behind, 3);

        // `base` cấu hình trong .windagent/worktree.toml được dùng khi có.
        write_file(&repo, WORKTREE_CONFIG_PATH, "base = \"base-ref\"\n");
        let behind = worktree_base_behind_configured(&repo, &old_worktree, &cancel)
            .await
            .expect("worktree is behind configured base");
        assert_eq!(behind.base, "base-ref");
        assert_eq!(behind.behind, 3);

        // Worktree ở đúng đầu base → None (không bao giờ cảnh báo khi N = 0).
        let tip_worktree = temp.path().join("wt-tip");
        git_ok(
            &repo,
            &[
                "worktree",
                "add",
                "--detach",
                tip_worktree.to_string_lossy().as_ref(),
                "main",
            ],
        );
        assert!(
            worktree_base_behind(&repo, &tip_worktree, Some("main"), &cancel)
                .await
                .is_none()
        );
    }

    #[cfg(windows)]
    fn worktree_list(repo: &Path) -> String {
        git_ok(repo, &["worktree", "list"])
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn f16_worktree_shares_junction_copies_env_and_removal_keeps_main_content() {
        let temp = tempfile::tempdir().expect("temp");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        init_repo(
            &repo,
            &[
                (".gitignore", "node_modules/\n.env\n"),
                ("tracked.txt", "tracked-main"),
                (
                    WORKTREE_CONFIG_PATH,
                    "shared = [\"node_modules\", \"tracked.txt\"]\ncopy = [\".env\"]\n",
                ),
                ("node_modules/a.txt", "shared-content"),
                (".env", "SECRET=main"),
            ],
        );
        let state = open_state(temp.path());
        let workspace = state.registry.open(&repo).expect("open workspace");
        let cancel = CancellationToken::new();
        let created = create_worktree_from_head(&state, &workspace, "wt-f16", &cancel)
            .await
            .expect("create worktree");
        assert_eq!(created.setup_state, SetupState::NotApplicable);
        assert_eq!(
            warning_codes(&created.config_warnings, "shared", "tracked.txt"),
            vec!["tracked"]
        );

        let wt = created.path.clone();
        // node_modules là junction (reparse point) tới checkout chính.
        let shared_meta = std::fs::symlink_metadata(wt.join("node_modules")).expect("meta");
        assert!(
            shared_meta.file_type().is_symlink(),
            "node_modules phải là liên kết"
        );
        assert!(
            windagent_platform::fs::is_reparse_point(&wt.join("node_modules")),
            "node_modules phải là reparse point (junction)"
        );
        assert_eq!(
            std::fs::read_to_string(wt.join("node_modules/a.txt")).expect("read shared"),
            "shared-content"
        );

        // .env là bản sao độc lập: sửa bản sao không đổi bản gốc và ngược lại.
        let env_meta = std::fs::symlink_metadata(wt.join(".env")).expect("env meta");
        assert!(
            !env_meta.file_type().is_symlink(),
            ".env phải là tệp thường"
        );
        assert!(!windagent_platform::fs::is_reparse_point(&wt.join(".env")));
        assert_eq!(
            std::fs::read_to_string(wt.join(".env")).expect("read env"),
            "SECRET=main"
        );
        std::fs::write(wt.join(".env"), "SECRET=worktree").expect("write wt env");
        assert_eq!(
            std::fs::read_to_string(repo.join(".env")).expect("read main env"),
            "SECRET=main"
        );
        std::fs::write(repo.join(".env"), "SECRET=main-2").expect("write main env");
        assert_eq!(
            std::fs::read_to_string(wt.join(".env")).expect("read wt env"),
            "SECRET=worktree"
        );

        // Đường được Git theo dõi bị bỏ qua: không phải liên kết.
        let tracked_meta = std::fs::symlink_metadata(wt.join("tracked.txt")).expect("tracked");
        assert!(!tracked_meta.file_type().is_symlink());
        assert!(!windagent_platform::fs::is_reparse_point(
            &wt.join("tracked.txt")
        ));
        assert_eq!(
            std::fs::read_to_string(wt.join("tracked.txt")).expect("read tracked"),
            "tracked-main"
        );

        let manifest = manifest_path(&wt);
        assert!(manifest.is_file(), "phải có tệp trạng thái worktree");

        remove_worktree(&state, &wt, &created.workspace_id)
            .await
            .expect("remove worktree");
        assert!(!wt.exists(), "worktree phải bị xóa");
        assert!(!manifest.exists(), "tệp trạng thái phải bị xóa");
        // Bất biến an toàn: nội dung đích của junction ở checkout chính còn nguyên.
        assert_eq!(
            std::fs::read_to_string(repo.join("node_modules/a.txt")).expect("main shared kept"),
            "shared-content"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join(".env")).expect("main env kept"),
            "SECRET=main-2"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("tracked.txt")).expect("main tracked kept"),
            "tracked-main"
        );
        assert!(
            !worktree_list(&repo).contains("wt-f16"),
            "git worktree list không được còn wt-f16"
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn f16_setup_failure_returns_log_tail_and_removes_worktree() {
        let temp = tempfile::tempdir().expect("temp");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        init_repo(
            &repo,
            &[
                (".gitignore", "node_modules/\n"),
                (
                    WORKTREE_CONFIG_PATH,
                    "shared = [\"node_modules\"]\n[scripts]\nsetup = \"Write-Output 'boom-setup-tail'; exit 1\"\n",
                ),
                ("node_modules/a.txt", "shared-content"),
            ],
        );
        let state = open_state(temp.path());
        let workspace = state.registry.open(&repo).expect("open workspace");
        let error = create_worktree_from_head(
            &state,
            &workspace,
            "wt-setup-fail",
            &CancellationToken::new(),
        )
        .await
        .err()
        .expect("setup failure must fail creation");
        assert!(
            error.contains("boom-setup-tail"),
            "lỗi phải kèm đuôi log: {error}"
        );
        let wt = state
            .profile_root
            .root()
            .join("worktrees")
            .join("wt-setup-fail");
        assert!(!wt.exists(), "worktree lỗi setup phải bị dọn");
        assert!(!manifest_path(&wt).exists(), "tệp trạng thái phải bị dọn");
        assert_eq!(
            std::fs::read_to_string(repo.join("node_modules/a.txt")).expect("main shared kept"),
            "shared-content"
        );
        assert!(
            !worktree_list(&repo).contains("wt-setup-fail"),
            "git worktree list không được còn wt-setup-fail"
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn f16_archive_runs_before_removal_and_failure_only_warns() {
        let temp = tempfile::tempdir().expect("temp");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        init_repo(
            &repo,
            &[
                (".gitignore", "node_modules/\n"),
                (
                    WORKTREE_CONFIG_PATH,
                    "[scripts]\narchive = \"Set-Content -Path 'archive-marker.txt' -Value archived\"\n",
                ),
            ],
        );
        let state = open_state(temp.path());
        let workspace = state.registry.open(&repo).expect("open workspace");
        let cancel = CancellationToken::new();
        let created = create_worktree_from_head(&state, &workspace, "wt-archive", &cancel)
            .await
            .expect("create worktree");
        assert!(
            !created.path.join("archive-marker.txt").exists(),
            "archive chỉ chạy khi xóa"
        );
        // Archive chạy trong thư mục worktree, trước khi cây bị xóa.
        crate::worktree::prepare_removal(&state, &created.path)
            .await
            .expect("prepare removal");
        assert_eq!(
            std::fs::read_to_string(created.path.join("archive-marker.txt"))
                .expect("archive marker")
                .trim(),
            "archived"
        );
        remove_worktree(&state, &created.path, &created.workspace_id)
            .await
            .expect("remove worktree");
        assert!(!created.path.exists());
        assert!(
            !worktree_list(&repo).contains("wt-archive"),
            "git worktree list không được còn wt-archive"
        );

        // Archive lỗi: chỉ cảnh báo, vẫn xóa worktree.
        write_file(
            &repo,
            WORKTREE_CONFIG_PATH,
            "[scripts]\narchive = \"Write-Output 'archive-fail'; exit 1\"\n",
        );
        let created = create_worktree_from_head(&state, &workspace, "wt-archive-fail", &cancel)
            .await
            .expect("create worktree");
        remove_worktree(&state, &created.path, &created.workspace_id)
            .await
            .expect("archive failure must not block removal");
        assert!(!created.path.exists(), "worktree vẫn phải bị xóa");
        assert!(
            !worktree_list(&repo).contains("wt-archive-fail"),
            "git worktree list không được còn wt-archive-fail"
        );
        // Có log cảnh báo archive lỗi trong HostLog.
        let logs = std::fs::read_dir(state.profile_root.logs_dir())
            .map(|entries| {
                entries
                    .flatten()
                    .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        assert!(
            logs.contains("worktree_archive_failed"),
            "phải ghi log worktree_archive_failed: {logs}"
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn no_config_file_keeps_legacy_behaviour() {
        let temp = tempfile::tempdir().expect("temp");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        init_repo(&repo, &[("a.txt", "a")]);
        let state = open_state(temp.path());
        let workspace = state.registry.open(&repo).expect("open workspace");
        let created =
            create_worktree_from_head(&state, &workspace, "wt-plain", &CancellationToken::new())
                .await
                .expect("create worktree");
        assert!(created.config_warnings.is_empty());
        assert_eq!(created.setup_state, SetupState::NotApplicable);
        assert!(
            !manifest_path(&created.path).exists(),
            "không có tệp cấu hình thì không ghi tệp trạng thái"
        );
        remove_worktree(&state, &created.path, &created.workspace_id)
            .await
            .expect("remove worktree");
        assert!(!created.path.exists());
    }
    #[cfg(windows)]
    #[tokio::test]
    async fn corrupt_manifest_stops_removal_and_keeps_worktree() {
        let temp = tempfile::tempdir().expect("temp");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        init_repo(
            &repo,
            &[
                (".gitignore", "node_modules/\n"),
                (WORKTREE_CONFIG_PATH, "shared = [\"node_modules\"]\n"),
                ("node_modules/a.txt", "shared-content"),
            ],
        );
        let state = open_state(temp.path());
        let workspace = state.registry.open(&repo).expect("open workspace");
        let created = create_worktree_from_head(
            &state,
            &workspace,
            "wt-corrupt-manifest",
            &CancellationToken::new(),
        )
        .await
        .expect("create worktree");
        let manifest_file = manifest_path(&created.path);
        let good = std::fs::read_to_string(&manifest_file).expect("manifest");
        std::fs::write(&manifest_file, "not-json").expect("corrupt manifest");

        let error = remove_worktree(&state, &created.path, &created.workspace_id)
            .await
            .expect_err("corrupt manifest must stop removal");
        assert!(
            error.contains("hỏng") || error.contains("trạng thái"),
            "{error}"
        );
        assert!(created.path.is_dir(), "worktree phải còn nguyên");
        assert!(manifest_file.is_file(), "manifest hỏng phải được giữ lại");
        assert_eq!(
            std::fs::read_to_string(repo.join("node_modules/a.txt")).expect("main shared kept"),
            "shared-content"
        );

        // Restoring a valid manifest lets the removal finish safely.
        std::fs::write(&manifest_file, good).expect("restore manifest");
        remove_worktree(&state, &created.path, &created.workspace_id)
            .await
            .expect("remove worktree after restore");
        assert!(!created.path.exists());
        assert_eq!(
            std::fs::read_to_string(repo.join("node_modules/a.txt")).expect("main shared kept"),
            "shared-content"
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn copy_does_not_follow_directory_symlink() {
        let temp = tempfile::tempdir().expect("temp");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        init_repo(
            &repo,
            &[
                (".gitignore", "linked-dir/\ntarget-dir/\n"),
                (WORKTREE_CONFIG_PATH, "copy = [\"linked-dir\"]\n"),
                ("target-dir/secret.txt", "external-content"),
            ],
        );
        // A directory junction (symlink) in the copy list must not be followed.
        create_dir_link(&repo.join("linked-dir"), &repo.join("target-dir"))
            .expect("source junction");
        let state = open_state(temp.path());
        let workspace = state.registry.open(&repo).expect("open workspace");
        let created = create_worktree_from_head(
            &state,
            &workspace,
            "wt-copy-symlink",
            &CancellationToken::new(),
        )
        .await
        .expect("create worktree");
        assert!(
            created
                .config_warnings
                .iter()
                .any(|warning| warning.code == "copy_failed" && warning.path == "linked-dir"),
            "{:?}",
            created.config_warnings
        );
        assert!(
            std::fs::symlink_metadata(created.path.join("linked-dir")).is_err(),
            "không được tạo bản sao từ thư mục liên kết"
        );
        assert!(
            !created.path.join("target-dir").exists(),
            "nội dung đích của liên kết không được sao chép"
        );
        remove_worktree(&state, &created.path, &created.workspace_id)
            .await
            .expect("remove worktree");
        let _ = std::fs::remove_dir(repo.join("linked-dir"));
    }

    #[cfg(windows)]
    #[test]
    fn create_dir_link_supports_long_paths() {
        let temp = tempfile::tempdir().expect("temp");
        let mut deep = temp.path().to_path_buf();
        for index in 0..18 {
            deep.push(format!("segment-{index:02}-abcdefghij"));
        }
        let target = deep.join("target");
        let link = deep.join("link");
        std::fs::create_dir_all(&target).expect("long target dir");
        assert!(link.to_string_lossy().len() > 260, "{}", link.display());
        create_dir_link(&link, &target).expect("junction on long path");
        // `windagent_platform::fs::is_reparse_point` uses a non-verbatim
        // GetFileAttributesW call (fails past MAX_PATH); std's symlink_metadata
        // handles long paths and reports the junction as a symlink.
        assert!(
            std::fs::symlink_metadata(&link)
                .expect("link metadata")
                .file_type()
                .is_symlink()
        );
        assert!(std::fs::remove_dir(&link).is_ok());
        assert!(
            std::fs::metadata(&target)
                .expect("target still exists")
                .is_dir()
        );
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_worktree_creates_and_removes_are_serialized() {
        let temp = tempfile::tempdir().expect("temp");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        init_repo(&repo, &[("README.md", "base\n")]);
        let state = open_state(temp.path());
        let workspace = state.registry.open(&repo).expect("open workspace");
        let cancel = CancellationToken::new();

        // The main checkout and a linked worktree resolve to the same lock key.
        let probe = create_worktree_from_head(&state, &workspace, "wt-key-probe", &cancel)
            .await
            .expect("probe worktree");
        let repo_key = crate::subagents::worktree_repo_key(&repo).await;
        assert_eq!(
            repo_key,
            crate::subagents::worktree_repo_key(&probe.path).await
        );
        // The worktree key is the common `.git` dir, distinct from the
        // workspace-root key used by commit/push: holding the root lock must
        // not block worktree creation (and there is no reentrant deadlock).
        assert_ne!(repo_key, repo.canonicalize().expect("canonical repo root"));
        let root_guard = state
            .git
            .lock_root(&repo.canonicalize().expect("canonical repo root"))
            .await;
        let unlocked = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            create_worktree_from_head(&state, &workspace, "wt-root-lock", &cancel),
        )
        .await
        .expect("root lock must not block worktree creation")
        .expect("create with root lock held");
        drop(root_guard);
        remove_worktree(&state, &unlocked.path, &unlocked.workspace_id)
            .await
            .expect("remove root-lock probe");
        remove_worktree(&state, &probe.path, &probe.workspace_id)
            .await
            .expect("remove probe");

        // Concurrent worktree creation on one repo used to fail with git's
        // `failed to read .git/worktrees/<id>/commondir` race; the per-repo
        // lock serializes the admin commands.
        let mut handles = Vec::new();
        for index in 0..8 {
            let state = Arc::clone(&state);
            let workspace = Arc::clone(&workspace);
            handles.push(tokio::spawn(async move {
                let id = format!("wt-par-{index}");
                let created =
                    create_worktree_from_head(&state, &workspace, &id, &CancellationToken::new())
                        .await;
                (
                    id,
                    created.map(|worktree| (worktree.path, worktree.workspace_id)),
                )
            }));
        }
        let mut created = Vec::new();
        for handle in handles {
            let (id, result) = handle.await.expect("join create");
            let (path, workspace_id) = result.unwrap_or_else(|error| panic!("{id}: {error}"));
            created.push((path, workspace_id));
        }
        let list = worktree_list(&repo);
        for index in 0..8 {
            assert!(
                list.contains(&format!("wt-par-{index}")),
                "missing wt-par-{index} in {list}"
            );
        }

        let mut removals = Vec::new();
        for (path, workspace_id) in created {
            let state = Arc::clone(&state);
            removals.push(tokio::spawn(async move {
                remove_worktree(&state, &path, &workspace_id).await
            }));
        }
        for handle in removals {
            handle
                .await
                .expect("join remove")
                .expect("concurrent remove worktree");
        }
        let list = worktree_list(&repo);
        assert!(!list.contains("wt-par-"), "worktrees remain: {list}");
    }
}
