//! `.windagent/worktree.toml` of a repository: which ignored folders and files a
//! new worktree gets, which scripts run, and the base to compare with.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::repo::run_git;
use crate::{CommandResult, RunStatus};

/// Đường dẫn tệp cấu hình, tương đối so với gốc checkout chính.
pub const WORKTREE_CONFIG_PATH: &str = ".windagent/worktree.toml";
/// Giới hạn toàn tệp cấu hình (theo Orca): lớn hơn thì bỏ qua kèm cảnh báo.
pub const MAX_CONFIG_BYTES: u64 = 256 * 1024;
/// Giới hạn một script (theo Orca).
pub const MAX_SCRIPT_BYTES: usize = 64 * 1024;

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
    pub(super) fn new(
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
pub(super) fn read_config_file(main_root: &Path) -> Option<ParsedWorktreeConfig> {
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

fn git_exit_code(result: &Result<CommandResult, String>) -> Option<i32> {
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

#[cfg(test)]
mod tests {
    use super::super::fixtures::*;
    use super::*;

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
}
