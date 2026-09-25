//! P17 workspace scan: deterministic file discovery, content hashing and the
//! local-only `.wind/` exclusion. Content hashes — not mtimes or git
//! revisions — decide invalidation, because a dirty workspace must still be
//! understood.

use crate::intelligence::IntelligenceError;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use wind_code_intelligence::{ConfigKind, ContentHash, DocumentationKind, Language, ParseStatus};

/// Directories never scanned (build output, VCS metadata, the index itself and
/// benchmark runs). P28 hardens this list so retrieval cannot be contaminated
/// by dependency trees, coverage output or benchmark artifacts.
const SKIP_DIRS: &[&str] = &[
    ".git",
    ".wind",
    ".windagent",
    "config",
    "target",
    "node_modules",
    ".venv",
    "venv",
    "__pycache__",
    "dist",
    "build",
    "coverage",
    "benchmark_runs",
    "benchmark_datasets",
    "benchmark_preflight",
    ".idea",
    ".vscode",
    ".cache",
];

/// The local ignore file read from the workspace root.
pub const WINDIGNORE_FILE: &str = ".windignore";

/// `.windignore` rules parsed once per scan (P28). The format is intentionally
/// small and dependency-free: blank lines and `#` comments are dropped, a
/// trailing `/` marks a directory rule, `*` is a wildcard, an interior `/`
/// anchors the rule to the workspace-relative path, and a bare token matches a
/// file or directory name at any depth.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindIgnore {
    rules: Vec<String>,
}

impl WindIgnore {
    /// Read `<root>/.windignore`. A missing file yields an empty rule set.
    pub fn load(root: &Path) -> Result<Self, IntelligenceError> {
        let path = root.join(WINDIGNORE_FILE);
        match fs::read_to_string(&path) {
            Ok(text) => Ok(Self::parse(&text)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(IntelligenceError::Io {
                message: format!("cannot read {}: {error}", path.display()),
            }),
        }
    }

    /// Parse raw `.windignore` text into normalized rules.
    pub fn parse(text: &str) -> Self {
        let rules = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(ToString::to_string)
            .collect();
        Self { rules }
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// True when any rule ignores the `/`-normalized workspace-relative path.
    pub fn matches(&self, relative: &str, is_dir: bool) -> bool {
        let name = relative.rsplit('/').next().unwrap_or(relative);
        self.rules
            .iter()
            .any(|rule| rule_matches(rule, relative, name, is_dir))
    }
}

fn rule_matches(rule: &str, relative: &str, name: &str, is_dir: bool) -> bool {
    if let Some(directory) = rule.strip_suffix('/') {
        // Directory rule: descendants by path prefix, or the directory itself
        // (by segment name at any depth, or by relative path).
        return relative.starts_with(&format!("{directory}/"))
            || (is_dir && (name == directory || relative == directory));
    }
    if rule.contains('*') {
        return wildcard_match(rule, name) || wildcard_match(rule, relative);
    }
    if rule.contains('/') {
        return relative == rule || relative.starts_with(&format!("{rule}/"));
    }
    name == rule || relative == rule || relative.starts_with(&format!("{rule}/"))
}

/// Minimal glob supporting `*` (any run of characters, including `/`). No `?`,
/// no `**`, no character classes: nothing the syntax above needs.
fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut mark = 0usize;
    while t < text.len() {
        if p < pattern.len() && pattern[p] == text[t] {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            mark = t;
            p += 1;
        } else if let Some(star_index) = star {
            p = star_index + 1;
            mark += 1;
            t = mark;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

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
    let ignore = WindIgnore::load(root)?;
    let mut files = Vec::new();
    scan_dir(root, root, &ignore, &mut files)?;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

fn scan_dir(
    root: &Path,
    directory: &Path,
    ignore: &WindIgnore,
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
        let metadata = fs::symlink_metadata(&path).map_err(|error| IntelligenceError::Io {
            message: error.to_string(),
        })?;
        if is_link(&metadata) {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_string();
        let relative = relative_path(root, &path);
        if path.is_dir() {
            if SKIP_DIRS.contains(&name.as_str()) || name.starts_with('.') {
                continue;
            }
            if relative
                .as_deref()
                .is_some_and(|relative| ignore.matches(relative, true))
            {
                continue;
            }
            scan_dir(root, &path, ignore, files)?;
            continue;
        }
        let Some(relative) = relative else {
            continue;
        };
        if ignore.matches(&relative, false) {
            continue;
        }
        let Some(kind) = classify(&relative) else {
            continue;
        };
        files.push(read_file(&relative, &path, kind)?);
    }
    Ok(())
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

/// Read only explicitly changed, indexable files without traversing the tree.
pub fn scan_changed(root: &Path, paths: &[String]) -> Result<Vec<ScannedFile>, IntelligenceError> {
    let ignore = WindIgnore::load(root)?;
    let mut files = Vec::new();
    for relative in paths {
        let normalized = relative.replace('\\', "/");
        let components: Vec<_> = std::path::Path::new(&normalized).components().collect();
        if components
            .iter()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
        {
            continue;
        }
        let mut path = root.to_path_buf();
        let mut prefix = String::new();
        let mut excluded = false;
        for (index, part) in components.iter().enumerate() {
            let name = part.as_os_str().to_string_lossy();
            let directory = index + 1 < components.len();
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(&name);
            path.push(part.as_os_str());
            if (directory && (SKIP_DIRS.contains(&name.as_ref()) || name.starts_with('.')))
                || ignore.matches(&prefix, directory)
                || fs::symlink_metadata(&path).is_ok_and(|metadata| is_link(&metadata))
            {
                excluded = true;
                break;
            }
        }
        if !excluded && path.is_file() {
            if let Some(kind) = classify(&normalized) {
                files.push(read_file(&normalized, &path, kind)?);
            }
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    files.dedup_by(|a, b| a.path == b.path);
    Ok(files)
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

    #[test]
    fn scan_skips_environment_coverage_and_benchmark_directories() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("lib.rs"), "fn lib() {}").unwrap();
        for skipped in [
            "venv",
            "coverage",
            "benchmark_runs",
            "benchmark_datasets",
            ".venv",
            "node_modules",
        ] {
            let nested = dir.path().join(skipped);
            fs::create_dir_all(&nested).unwrap();
            fs::write(nested.join("noise.rs"), "fn noise() {}").unwrap();
        }

        let files = scan_workspace(dir.path()).unwrap();
        let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, vec!["lib.rs"]);
    }

    #[test]
    fn windignore_rules_are_honored() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("keep.rs"), "fn keep() {}").unwrap();
        fs::write(dir.path().join("schema.generated.rs"), "fn generated() {}").unwrap();
        fs::write(dir.path().join("explicit.rs"), "fn explicit() {}").unwrap();
        fs::write(dir.path().join("notes.tmp"), "scratch").unwrap();
        fs::create_dir_all(dir.path().join("vendor")).unwrap();
        fs::write(dir.path().join("vendor").join("dep.rs"), "fn dep() {}").unwrap();
        fs::create_dir_all(dir.path().join("nested").join("temp")).unwrap();
        fs::write(
            dir.path().join("nested").join("temp").join("drop.rs"),
            "fn drop() {}",
        )
        .unwrap();
        fs::write(
            dir.path().join(WINDIGNORE_FILE),
            "# comment lines are ignored\n\n  vendor/  \ntemp/\n*.generated.rs\n*.tmp\nexplicit.rs\n",
        )
        .unwrap();

        let files = scan_workspace(dir.path()).unwrap();
        let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, vec!["keep.rs"]);
    }

    #[test]
    fn windignore_parse_drops_comments_and_blanks() {
        let ignore = WindIgnore::parse("# note\n\n  vendor/  \nkeep.rs\n");
        assert_eq!(ignore.rules, vec!["vendor/", "keep.rs"]);
        assert!(!ignore.is_empty());
        assert!(WindIgnore::default().is_empty());
    }

    #[test]
    fn windignore_path_and_name_rules_match_relative_paths() {
        let ignore = WindIgnore::parse("src/generated/\nbuild.rs\n");
        assert!(ignore.matches("src/generated", true));
        assert!(ignore.matches("src/generated/child.rs", false));
        assert!(ignore.matches("build.rs", false));
        assert!(!ignore.matches("src/main.rs", false));
    }
}
