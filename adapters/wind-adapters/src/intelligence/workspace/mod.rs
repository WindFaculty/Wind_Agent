//! P17 workspace scan: deterministic file discovery, content hashing and the
//! local-only `.wind/` exclusion. Content hashes — not mtimes or git
//! revisions — decide invalidation, because a dirty workspace must still be
//! understood.

use crate::intelligence::IntelligenceError;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use wind_code_intelligence::{ConfigKind, ContentHash, DocumentationKind, Language, ParseStatus};

/// Directories never scanned (build output, VCS metadata, the index itself).
const SKIP_DIRS: &[&str] = &[
    ".git",
    ".wind",
    "target",
    "node_modules",
    ".venv",
    "__pycache__",
    "dist",
    "build",
    ".idea",
    ".vscode",
    ".cache",
];

/// What a locked-in workspace file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScannedKind {
    Source(Language),
    Config(ConfigKind),
    Documentation(DocumentationKind),
}

/// One file discovered by the scan.
#[derive(Debug, Clone)]
pub struct ScannedFile {
    /// Workspace-relative, `/`-normalized.
    pub path: String,
    pub kind: ScannedKind,
    pub content: Option<String>,
    pub content_hash: ContentHash,
    /// Size in bytes.
    pub size: u64,
    /// Informational only; hash decides invalidation.
    pub modified_fingerprint: String,
}

impl ScannedFile {
    /// The parse status before parsing: unreadable content skips the parser.
    pub fn initial_parse_status(&self) -> ParseStatus {
        if self.content.is_some() {
            ParseStatus::Parsed
        } else {
            ParseStatus::Failed
        }
    }
}

/// Scan a workspace root deterministically: files sorted by path, content read
/// once, hashed with SHA-256.
pub fn scan_workspace(root: &Path) -> Result<Vec<ScannedFile>, IntelligenceError> {
    let mut files = Vec::new();
    scan_dir(root, root, &mut files)?;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

fn scan_dir(
    root: &Path,
    directory: &Path,
    files: &mut Vec<ScannedFile>,
) -> Result<(), IntelligenceError> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) => {
            return Err(IntelligenceError::Io {
                message: format!("cannot read {}: {error}", directory.display()),
            })
        }
    };
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| IntelligenceError::Io {
            message: format!("cannot read {}: {error}", directory.display()),
        })?;
        paths.push(entry.path());
    }
    paths.sort();

    for path in paths {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_string();
        if path.is_dir() {
            if SKIP_DIRS.contains(&name.as_str()) || name.starts_with('.') {
                continue;
            }
            scan_dir(root, &path, files)?;
            continue;
        }
        let Some(relative) = relative_path(root, &path) else {
            continue;
        };
        let Some(kind) = classify(&relative) else {
            continue;
        };
        files.push(read_file(&relative, &path, kind)?);
    }
    Ok(())
}

fn classify(path: &str) -> Option<ScannedKind> {
    use wind_code_intelligence::language;
    if let Some(language) = language::language_for_path(path) {
        return Some(ScannedKind::Source(language));
    }
    if language::is_config_path(path) {
        return Some(ScannedKind::Config(ConfigKind::CargoManifest));
    }
    if language::is_documentation_path(path) {
        return Some(ScannedKind::Documentation(language::documentation_kind(
            path,
        )));
    }
    None
}

fn read_file(
    relative: &str,
    path: &Path,
    kind: ScannedKind,
) -> Result<ScannedFile, IntelligenceError> {
    let bytes = fs::read(path).map_err(|error| IntelligenceError::Io {
        message: format!("cannot read {}: {error}", path.display()),
    })?;
    let digest = Sha256::digest(&bytes);
    let content_hash =
        ContentHash::new(format!("{digest:x}")).map_err(|error| IntelligenceError::Storage {
            message: error.to_string(),
        })?;
    let modified_fingerprint = fs::metadata(path)
        .ok()
        .and_then(|metadata| metadata.modified().ok())
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis().to_string())
        .unwrap_or_default();
    Ok(ScannedFile {
        path: relative.to_string(),
        kind,
        content: String::from_utf8(bytes).ok(),
        content_hash,
        size: fs::metadata(path)
            .map(|metadata| metadata.len())
            .unwrap_or(0),
        modified_fingerprint,
    })
}

fn relative_path(root: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?;
    let text = relative.to_string_lossy().replace('\\', "/");
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// P17.2: WindAgent keeps `.wind/` local-only. In a git repository the entry
/// is added once to `.git/info/exclude` (never committed); a marker check
/// prevents duplicate lines. Returns `true` when the file was changed.
pub fn ensure_wind_excluded(root: &Path) -> Result<bool, IntelligenceError> {
    let Some(git_dir) = git_dir(root)? else {
        return Ok(false);
    };
    let exclude = git_dir.join("info").join("exclude");
    if let Some(parent) = exclude.parent() {
        fs::create_dir_all(parent).map_err(|error| IntelligenceError::Io {
            message: format!("cannot create {}: {error}", parent.display()),
        })?;
    }
    let mut text = fs::read_to_string(&exclude).unwrap_or_default();
    if text.lines().any(|line| line.trim() == ".wind/") {
        return Ok(false);
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(".wind/\n");
    fs::write(&exclude, text).map_err(|error| IntelligenceError::Io {
        message: format!("cannot write {}: {error}", exclude.display()),
    })?;
    Ok(true)
}

/// The repository git directory, following a worktree `.git` file.
fn git_dir(root: &Path) -> Result<Option<PathBuf>, IntelligenceError> {
    let dot_git = root.join(".git");
    if dot_git.is_dir() {
        return Ok(Some(dot_git));
    }
    if !dot_git.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(&dot_git).map_err(|error| IntelligenceError::Io {
        message: format!("cannot read {}: {error}", dot_git.display()),
    })?;
    let Some(target) = text.trim().strip_prefix("gitdir:") else {
        return Ok(None);
    };
    let target = PathBuf::from(target.trim());
    let target = if target.is_absolute() {
        target
    } else {
        root.join(target)
    };
    Ok(Some(target))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_is_sorted_and_skips_build_output() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("b.rs"), "fn b() {}").unwrap();
        fs::write(dir.path().join("a.rs"), "fn a() {}").unwrap();
        fs::write(dir.path().join("README.md"), "# hi").unwrap();
        fs::create_dir_all(dir.path().join("target")).unwrap();
        fs::write(dir.path().join("target").join("junk.rs"), "fn x() {}").unwrap();

        let files = scan_workspace(dir.path()).unwrap();
        let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, vec!["README.md", "a.rs", "b.rs"]);
        assert!(matches!(
            files[0].kind,
            ScannedKind::Documentation(DocumentationKind::Readme)
        ));
    }

    #[test]
    fn git_exclude_is_added_once() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".git").join("info")).unwrap();
        assert!(ensure_wind_excluded(dir.path()).unwrap());
        assert!(
            !ensure_wind_excluded(dir.path()).unwrap(),
            "marker prevents duplicates"
        );
        let text = fs::read_to_string(dir.path().join(".git/info/exclude")).unwrap();
        assert_eq!(text.matches(".wind/").count(), 1);
    }
}
