//! Workspace deliverable capture (WP03, AC01).
//!
//! A coding turn must return a *real* deliverable, not just a session state:
//! when a goal mutates a sandbox workspace, the control plane reports the
//! files that changed and a bounded textual patch a client can render or
//! apply. This module owns only the filesystem observation: it snapshots a
//! workspace before and after the turn and derives an added/modified/removed
//! patch. It never trusts the model's claim of completion — verification still
//! decides `COMPLETED` in the coding loop.

use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;

/// Directories that never belong to a user deliverable.
const SKIP_DIRS: [&str; 5] = [".wind", ".git", "target", "node_modules", ".venv"];
/// Largest file the snapshot reads (larger files are ignored, not truncated).
const MAX_FILE_BYTES: u64 = 256 * 1024;
/// Largest patch payload returned on the wire (keeps the frame well bounded).
const MAX_PATCH_BYTES: usize = 256 * 1024;
/// Hard cap on the number of files a snapshot walks.
const MAX_FILES: usize = 4_000;

/// A textual snapshot of the workspace files relevant to a deliverable.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspaceSnapshot {
    files: BTreeMap<String, String>,
}

impl WorkspaceSnapshot {
    /// Capture every readable UTF-8 file under `root`, skipping runtime/tool
    /// directories and oversized/binary files. A missing or unreadable root
    /// yields an empty snapshot rather than an error.
    pub fn capture(root: &Path) -> Self {
        let mut files = BTreeMap::new();
        walk(root, root, &mut files, &mut 0);
        Self { files }
    }

    pub fn files(&self) -> &BTreeMap<String, String> {
        &self.files
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

fn walk(root: &Path, dir: &Path, files: &mut BTreeMap<String, String>, seen: &mut usize) {
    if *seen >= MAX_FILES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if *seen >= MAX_FILES {
            return;
        }
        let path = entry.path();
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.is_dir() {
            let name = entry.file_name().to_string_lossy().to_string();
            if SKIP_DIRS.contains(&name.as_str()) {
                continue;
            }
            walk(root, &path, files, seen);
            continue;
        }
        if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
            continue;
        }
        let Ok(relative) = path.strip_prefix(root) else {
            continue;
        };
        let key = relative.to_string_lossy().replace('\\', "/");
        if let Ok(content) = std::fs::read_to_string(&path) {
            *seen += 1;
            files.insert(key, content);
        }
    }
}

/// One file entry of a derived patch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FilePatch {
    pub path: String,
    /// `added`, `modified` or `removed`.
    pub change: &'static str,
    pub diff: String,
}

/// A bounded patch a client can render or apply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkspacePatch {
    pub files: Vec<FilePatch>,
    /// True when the patch hit its byte cap and later changes were dropped.
    pub truncated: bool,
}

impl WorkspacePatch {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn changed_paths(&self) -> Vec<String> {
        self.files.iter().map(|file| file.path.clone()).collect()
    }
}

/// Derive a patch from two snapshots. Ordering is deterministic (path order).
pub fn diff(before: &WorkspaceSnapshot, after: &WorkspaceSnapshot) -> WorkspacePatch {
    let mut files = Vec::new();
    let mut used = 0usize;
    let mut truncated = false;

    for (path, after_content) in &after.files {
        let change = match before.files.get(path) {
            None => Some("added"),
            Some(before_content) if before_content != after_content => Some("modified"),
            _ => None,
        };
        let Some(change) = change else {
            continue;
        };
        let diff = render_diff(path, change, before.files.get(path), after_content);
        if used + diff.len() > MAX_PATCH_BYTES {
            truncated = true;
            break;
        }
        used += diff.len();
        files.push(FilePatch {
            path: path.clone(),
            change,
            diff,
        });
    }

    if !truncated {
        for (path, before_content) in &before.files {
            if after.files.contains_key(path) {
                continue;
            }
            let diff = render_diff(path, "removed", Some(before_content), "");
            if used + diff.len() > MAX_PATCH_BYTES {
                truncated = true;
                break;
            }
            used += diff.len();
            files.push(FilePatch {
                path: path.clone(),
                change: "removed",
                diff,
            });
        }
    }

    files.sort_by(|a, b| a.path.cmp(&b.path));
    WorkspacePatch { files, truncated }
}

/// A plain, deterministic textual patch: the old content as `-` lines then the
/// new content as `+` lines. Good enough to be applied by a client that reads
/// the file, and honest about exactly what changed.
fn render_diff(path: &str, change: &str, before: Option<&String>, after: &str) -> String {
    let mut out = String::new();
    out.push_str("# ");
    out.push_str(change);
    out.push(' ');
    out.push_str(path);
    out.push('\n');
    if let Some(before) = before {
        for line in before.lines() {
            out.push('-');
            out.push_str(line);
            out.push('\n');
        }
    }
    if change != "removed" {
        for line in after.lines() {
            out.push('+');
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_added_modified_and_removed_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("kept.txt"), "same\n").unwrap();
        std::fs::write(dir.path().join("edit.txt"), "before\n").unwrap();
        std::fs::write(dir.path().join("gone.txt"), "bye\n").unwrap();
        let before = WorkspaceSnapshot::capture(dir.path());

        std::fs::write(dir.path().join("edit.txt"), "after\n").unwrap();
        std::fs::write(dir.path().join("new.txt"), "hello\n").unwrap();
        std::fs::remove_file(dir.path().join("gone.txt")).unwrap();
        let after = WorkspaceSnapshot::capture(dir.path());

        let patch = diff(&before, &after);
        let paths = patch.changed_paths();
        assert_eq!(paths, vec!["edit.txt", "gone.txt", "new.txt"]);
        let edit = patch
            .files
            .iter()
            .find(|file| file.path == "edit.txt")
            .unwrap();
        assert_eq!(edit.change, "modified");
        assert!(edit.diff.contains("-before"));
        assert!(edit.diff.contains("+after"));
        // Unchanged files never appear.
        assert!(!paths.contains(&"kept.txt".to_string()));
    }

    #[test]
    fn runtime_directories_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".wind")).unwrap();
        std::fs::write(dir.path().join(".wind").join("db"), "secret").unwrap();
        std::fs::write(dir.path().join("real.txt"), "content").unwrap();
        let snapshot = WorkspaceSnapshot::capture(dir.path());
        assert!(snapshot.files().contains_key("real.txt"));
        assert!(!snapshot.files().contains_key(".wind/db"));
    }
}
