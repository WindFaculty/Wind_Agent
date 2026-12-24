//! Tree listing, grep and glob with `ignore` semantics (DES-G3-040).

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use ignore::overrides::{Override, OverrideBuilder};
use ignore::{Match, WalkBuilder};
use regex::RegexBuilder;
use windagent_workspace_api::TreeEntryKind;

use crate::error::WorkspaceError;
use crate::paths::{ResolvedPath, is_secret_file, path_string};
use crate::registry::Workspace;

/// Largest file scanned by [`grep`].
pub const GREP_FILE_LIMIT: u64 = 2 * 1024 * 1024;
/// Largest tree depth the engine accepts, per API-G3-003.
pub const MAX_TREE_DEPTH: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    pub path: String,
    pub kind: TreeEntryKind,
    pub ignored: bool,
    pub secret: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrepMatch {
    pub path: String,
    pub line: u64,
    pub preview: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GrepResult {
    pub matches: Vec<GrepMatch>,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct GrepOptions<'a> {
    pub pattern: &'a str,
    pub glob: Option<&'a str>,
    pub case_insensitive: bool,
    pub max_results: usize,
    /// Only pass `true` after the user approved reading secret files.
    pub include_secret: bool,
    /// Workspace-relative path prefix (a directory or a file, `/` separators);
    /// only matches at or below it count toward `max_results`. `None` (or
    /// `""`/`"."`) searches the whole workspace.
    pub path_prefix: Option<&'a str>,
}

impl Default for GrepOptions<'_> {
    fn default() -> Self {
        Self {
            pattern: "",
            glob: None,
            case_insensitive: false,
            max_results: 100,
            include_secret: false,
            path_prefix: None,
        }
    }
}

/// Normalises a `path_prefix` to a lowercase workspace-relative prefix, or
/// `None` when it scopes nothing (`None`, empty, `"."`).
fn normalized_prefix(prefix: Option<&str>) -> Option<String> {
    let prefix = prefix?.trim().replace('\\', "/");
    let prefix = prefix.trim_start_matches("./").trim_end_matches('/');
    if prefix.is_empty() || prefix == "." {
        return None;
    }
    Some(prefix.to_lowercase())
}

/// Whether workspace-relative `display` is at or under `prefix`
/// (case-insensitive, like the old post-filter in the agent grep tool).
fn in_prefix_scope(display: &str, prefix: Option<&str>) -> bool {
    let Some(prefix) = normalized_prefix(prefix) else {
        return true;
    };
    let display = display.replace('\\', "/").to_lowercase();
    display == prefix || display.starts_with(&format!("{prefix}/"))
}

/// Lists `dir` up to `depth` levels below it.
pub fn list_tree(
    workspace: &Workspace,
    dir: &ResolvedPath,
    depth: u32,
    include_ignored: bool,
) -> Result<Vec<TreeEntry>, WorkspaceError> {
    if !dir.absolute.is_dir() {
        return Err(WorkspaceError::InvalidParams(format!(
            "not a directory: {}",
            dir.display
        )));
    }
    if dir.outside {
        return Err(WorkspaceError::OutsideWorkspace {
            path: dir.display.clone(),
        });
    }
    let depth = depth.min(MAX_TREE_DEPTH);
    if depth == 0 {
        return Ok(Vec::new());
    }
    let visible = if include_ignored {
        Some(collect_paths(workspace, &dir.absolute, depth, false)?)
    } else {
        None
    };
    let mut entries = Vec::new();
    for (relative, is_dir) in walk_entries(
        workspace,
        &dir.absolute,
        Some(depth as usize),
        include_ignored,
    )? {
        let Some(relative_path) = relative else {
            continue;
        };
        let absolute = workspace.root().join(&relative_path);
        let ignored = visible
            .as_ref()
            .map(|visible| !visible.contains(&relative_path))
            .unwrap_or(false);
        entries.push(TreeEntry {
            path: path_string(&relative_path),
            kind: if is_dir {
                TreeEntryKind::Directory
            } else {
                TreeEntryKind::File
            },
            ignored,
            secret: !is_dir && is_secret_file(&absolute),
        });
    }
    entries.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(entries)
}

/// Files of the workspace, relative to its root: ignore rules apply and, unless
/// `include_secret`, secret files are left out.
pub fn walk_files(
    workspace: &Workspace,
    include_secret: bool,
) -> Result<Vec<std::path::PathBuf>, WorkspaceError> {
    let mut files = Vec::new();
    for (relative, is_dir) in walk_entries(workspace, workspace.root(), None, false)? {
        if is_dir {
            continue;
        }
        let Some(relative) = relative else { continue };
        if !include_secret && is_secret_file(&workspace.root().join(&relative)) {
            continue;
        }
        files.push(relative);
    }
    Ok(files)
}

fn collect_paths(
    workspace: &Workspace,
    root: &Path,
    depth: u32,
    include_ignored: bool,
) -> Result<HashSet<std::path::PathBuf>, WorkspaceError> {
    let mut paths = HashSet::new();
    for (relative, _) in walk_entries(workspace, root, Some(depth as usize), include_ignored)? {
        if let Some(relative) = relative {
            paths.insert(relative);
        }
    }
    Ok(paths)
}

/// Yields `(relative path, is_dir)` for every entry below `root`.
fn walk_entries(
    workspace: &Workspace,
    root: &Path,
    max_depth: Option<usize>,
    include_ignored: bool,
) -> Result<Vec<(Option<std::path::PathBuf>, bool)>, WorkspaceError> {
    let mut builder = WalkBuilder::new(root);
    builder.max_depth(max_depth);
    builder.require_git(false);
    if include_ignored {
        builder
            .hidden(false)
            .ignore(false)
            .git_ignore(false)
            .git_global(false)
            .git_exclude(false)
            .parents(false);
    }
    builder.filter_entry(|entry| {
        if entry.depth() == 0 {
            return true;
        }
        let name = entry.file_name().to_string_lossy();
        !is_internal_name(&name)
    });
    let mut entries = Vec::new();
    for result in builder.build() {
        let entry = result.map_err(|error| WorkspaceError::Internal(error.to_string()))?;
        if entry.depth() == 0 {
            continue;
        }
        let relative = workspace.relative_of(entry.path());
        entries.push((
            relative,
            entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false),
        ));
    }
    Ok(entries)
}

fn is_internal_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(".git")
        || name.eq_ignore_ascii_case(".windagent")
        || name.contains(".wa-tmp-")
}

fn build_glob(workspace: &Workspace, pattern: &str) -> Result<Override, WorkspaceError> {
    let mut builder = OverrideBuilder::new(workspace.root());
    builder.add(pattern).map_err(|error| {
        WorkspaceError::InvalidParams(format!("invalid glob {pattern}: {error}"))
    })?;
    builder
        .build()
        .map_err(|error| WorkspaceError::InvalidParams(format!("invalid glob {pattern}: {error}")))
}

/// Regex search over non-ignored text files.
pub fn grep(
    workspace: &Workspace,
    options: &GrepOptions<'_>,
) -> Result<GrepResult, WorkspaceError> {
    if options.pattern.is_empty() {
        return Err(WorkspaceError::InvalidParams(
            "search pattern is empty".to_string(),
        ));
    }
    let regex = RegexBuilder::new(options.pattern)
        .case_insensitive(options.case_insensitive)
        .build()
        .map_err(|error| WorkspaceError::InvalidParams(format!("invalid regex: {error}")))?;
    let glob = match options.glob {
        Some(pattern) => Some(build_glob(workspace, pattern)?),
        None => None,
    };
    let limit = options.max_results.max(1);
    let mut result = GrepResult::default();
    'files: for relative in walk_files(workspace, options.include_secret)? {
        // Phạm vi đường dẫn áp trước khi đếm về phía `max_results`: nếu lọc
        // sau, thư mục khác đã chiếm hết hạn mức thì tìm trong thư mục con
        // không còn kết quả nào (bug đã xác nhận).
        if !in_prefix_scope(&path_string(&relative), options.path_prefix) {
            continue;
        }
        let absolute = workspace.root().join(&relative);
        if let Some(glob) = &glob
            && !matches!(glob.matched(&absolute, false), Match::Whitelist(_))
        {
            continue;
        }
        let metadata = match fs::metadata(&absolute) {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        if !metadata.is_file() || metadata.len() > GREP_FILE_LIMIT {
            continue;
        }
        let bytes = match fs::read(&absolute) {
            Ok(bytes) => bytes,
            Err(_) => continue,
        };
        if bytes[..bytes.len().min(8192)].contains(&0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        let display = path_string(&relative);
        for (index, line) in text.split('\n').enumerate() {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if regex.is_match(line) {
                let preview = truncate_preview(line);
                result.matches.push(GrepMatch {
                    path: display.clone(),
                    line: (index + 1) as u64,
                    preview,
                });
                if result.matches.len() >= limit {
                    result.truncated = true;
                    break 'files;
                }
            }
        }
    }
    Ok(result)
}

pub fn truncate_preview(line: &str) -> String {
    const MAX: usize = 300;
    if line.chars().count() <= MAX {
        return line.to_string();
    }
    let mut preview: String = line.chars().take(MAX).collect();
    preview.push('…');
    preview
}

/// Glob over non-ignored files. Secret files are excluded.
pub fn glob(workspace: &Workspace, pattern: &str) -> Result<Vec<String>, WorkspaceError> {
    if pattern.is_empty() {
        return Err(WorkspaceError::InvalidParams(
            "glob pattern is empty".to_string(),
        ));
    }
    let matcher = build_glob(workspace, pattern)?;
    let mut matches = Vec::new();
    for relative in walk_files(workspace, false)? {
        let absolute = workspace.root().join(&relative);
        if matches!(matcher.matched(&absolute, false), Match::Whitelist(_)) {
            matches.push(path_string(&relative));
        }
    }
    matches.sort();
    Ok(matches)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_names_are_always_skipped() {
        assert!(is_internal_name(".git"));
        assert!(is_internal_name(".windagent"));
        assert!(is_internal_name(".a.txt.wa-tmp-123"));
        assert!(!is_internal_name("src"));
        assert!(!is_internal_name(".gitignore"));
    }

    #[test]
    fn prefix_scope_matches_at_or_below_case_insensitively() {
        assert!(in_prefix_scope("b/sub/x.txt", Some("b/sub")));
        assert!(in_prefix_scope("B/Sub/x.txt", Some("b/sub")));
        assert!(in_prefix_scope("b/sub", Some("b/sub")));
        assert!(in_prefix_scope("b/sub/x.txt", Some("b/sub/")));
        assert!(!in_prefix_scope("b/other/x.txt", Some("b/sub")));
        assert!(!in_prefix_scope("b/subx/x.txt", Some("b/sub")));
        assert!(in_prefix_scope("anything.txt", None));
        assert!(in_prefix_scope("anything.txt", Some(".")));
        assert!(in_prefix_scope("anything.txt", Some("")));
    }
}
