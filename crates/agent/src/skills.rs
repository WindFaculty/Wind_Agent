//! Agent-side skill view: re-exports the extension domain's skill library and
//! keeps the agent-only file access helpers used by `activate_skill`.

pub use windagent_extension::skills::*;

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Slices UTF-8 text into a chunk of at most `max_bytes` starting at `offset`,
/// returning `(chunk, next_offset)`.
pub fn chunk_utf8(
    text: &str,
    offset: u64,
    max_bytes: usize,
) -> Result<(&str, Option<u64>), String> {
    if max_bytes == 0 {
        return Err("chunk size must be greater than zero".to_string());
    }
    let start = usize::try_from(offset).map_err(|_| "offset out of range".to_string())?;
    if start > text.len() {
        return Err(format!(
            "offset {offset} exceeds content length ({} bytes)",
            text.len()
        ));
    }
    let mut aligned_start = start;
    while aligned_start > 0 && !text.is_char_boundary(aligned_start) {
        aligned_start -= 1;
    }
    let mut end = aligned_start.saturating_add(max_bytes).min(text.len());
    while end > aligned_start && !text.is_char_boundary(end) {
        end -= 1;
    }
    let next_offset = (end < text.len()).then_some(end as u64);
    Ok((&text[aligned_start..end], next_offset))
}

/// Resolves a relative file path inside `skill_root`, rejecting `..`, absolute
/// paths, NTFS alternate data streams, Windows reserved device names, and any
/// symlink or NTFS junction resolving outside `skill_root` (DES-G5-104).
pub fn resolve_skill_file(skill_root: &Path, rel_path: &str) -> Result<PathBuf, String> {
    let trimmed = rel_path.trim();
    if trimmed.is_empty() {
        return Err("path must not be empty".to_string());
    }
    if trimmed.contains(':') {
        return Err("absolute paths and alternate data streams are not allowed".to_string());
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return Err("absolute paths are not allowed".to_string());
    }

    let raw = Path::new(trimmed);
    if raw.is_absolute() {
        return Err("absolute paths are not allowed".to_string());
    }

    let mut clean_rel = PathBuf::new();
    for component in raw.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => {
                return Err("absolute paths are not allowed".to_string());
            }
            Component::ParentDir => {
                return Err("path traversal ('..') is not allowed".to_string());
            }
            Component::CurDir => {}
            Component::Normal(part) => {
                let text = part.to_string_lossy();
                if windagent_platform::fs::is_device_name(&text) {
                    return Err(format!("reserved device name '{text}' is not allowed"));
                }
                clean_rel.push(part);
            }
        }
    }
    if clean_rel.as_os_str().is_empty() {
        return Err("path must point to a file inside the skill directory".to_string());
    }

    let canonical_root = windagent_platform::fs::final_path(skill_root)
        .map_err(|error| format!("cannot resolve skill root: {error}"))?;
    let candidate = skill_root.join(&clean_rel);
    if !candidate.exists() {
        return Err(format!("file not found in skill: {trimmed}"));
    }
    let canonical_target = windagent_platform::fs::final_path(&candidate)
        .map_err(|error| format!("cannot resolve skill file '{trimmed}': {error}"))?;

    let Some(relative) =
        windagent_workspace::paths::relative_under(&canonical_root, &canonical_target)
    else {
        return Err(format!(
            "path '{trimmed}' resolves outside the skill folder"
        ));
    };
    if relative.as_os_str().is_empty() {
        return Err("path must point to a file, not the skill root directory".to_string());
    }
    if !canonical_target.is_file() {
        return Err(format!("path '{trimmed}' is not a regular file"));
    }
    Ok(canonical_target)
}

/// Lists supporting files under `skill_root` sorted ascending by forward-slash
/// relative path, excluding `SKILL.md` at the root and `.git`, and skipping
/// symlinks/junctions leading outside `skill_root`. Caps at `limit` and reports
/// `truncated` (DES-G5-104).
pub fn list_supporting_files(
    skill_root: &Path,
    limit: usize,
) -> Result<(Vec<String>, bool), String> {
    let canonical_root = windagent_platform::fs::final_path(skill_root)
        .map_err(|error| format!("cannot resolve skill root: {error}"))?;
    let mut files = Vec::new();
    let mut visited_dirs: HashSet<String> = HashSet::new();
    visited_dirs.insert(canonical_root.to_string_lossy().to_lowercase());
    collect_files_recursive(
        &canonical_root,
        &canonical_root,
        "",
        &mut visited_dirs,
        &mut files,
    )?;
    files.sort();
    let truncated = files.len() > limit;
    if truncated {
        files.truncate(limit);
    }
    Ok((files, truncated))
}

fn collect_files_recursive(
    canonical_root: &Path,
    dir: &Path,
    rel_prefix: &str,
    visited_dirs: &mut HashSet<String>,
    out: &mut Vec<String>,
) -> Result<(), String> {
    let read_dir = fs::read_dir(dir).map_err(|error| format!("cannot read directory: {error}"))?;
    for entry in read_dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            continue;
        }
        if rel_prefix.is_empty() && name == SKILL_FILE_NAME {
            continue;
        }
        let path = entry.path();
        let Ok(canonical) = windagent_platform::fs::final_path(&path) else {
            continue;
        };
        if windagent_workspace::paths::relative_under(canonical_root, &canonical).is_none() {
            // Skip any symlink or junction escaping the skill directory.
            continue;
        }
        let rel = if rel_prefix.is_empty() {
            name
        } else {
            format!("{rel_prefix}/{name}")
        };
        if canonical.is_dir() {
            let key = canonical.to_string_lossy().to_lowercase();
            if visited_dirs.insert(key) {
                collect_files_recursive(canonical_root, &canonical, &rel, visited_dirs, out)?;
            }
        } else if canonical.is_file() {
            out.push(rel);
        }
    }
    Ok(())
}
