//! Reading an enabled skill in parts (DES-G5-104).

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

use windagent_disk::ProfileRoot;
use windagent_extension_api::{
    BundledScript, SkillChunk, SkillDiscovery, SkillEntry, SkillSource, SkillText, Skills,
    SkillsSettings,
};
use windagent_types::WorkspaceId;

use crate::{
    DOCUMENT_EDITING_SCRIPT, MAX_PREVIEW_TEXT_BYTES, MAX_SUPPORTING_FILES, SKILL_CHUNK_BYTES,
    SKILL_FILE_NAME, VIDEO_EDITING_SCRIPT, build_skills_catalog_with, bundled_skill_markdown,
    discover_skills, normalize_display_path, parse_skill_markdown,
};

/// Skills in folders and in the program.
pub struct SkillFiles;

const SCRIPTS: &[BundledScript] = &[
    BundledScript {
        skill: "document-editing",
        name: "doc.py",
        source: DOCUMENT_EDITING_SCRIPT,
        programs: &[],
    },
    BundledScript {
        skill: "video-editing",
        name: "render.py",
        source: VIDEO_EDITING_SCRIPT,
        programs: &["ffmpeg", "ffprobe"],
    },
];

impl Skills for SkillFiles {
    fn discover(
        &self,
        (root, id): (&Path, &WorkspaceId),
        profile_root: &Path,
        settings: Option<&SkillsSettings>,
    ) -> SkillDiscovery {
        let profile = ProfileRoot::new(profile_root);
        discover_skills(Some(root), Some(id), &profile, settings)
    }

    fn catalog(&self, found: &SkillDiscovery, context_window: u64, lazy: bool) -> Option<String> {
        build_skills_catalog_with(found, context_window, lazy).text
    }

    fn read(&self, skill: &SkillEntry, offset: u64) -> Result<SkillText, String> {
        if skill.source == SkillSource::Bundled {
            read_bundled(skill, offset)
        } else {
            read_folder(skill, offset)
        }
    }

    fn read_file(&self, skill: &SkillEntry, path: &str, offset: u64) -> Result<SkillChunk, String> {
        if skill.source == SkillSource::Bundled {
            return Err(format!(
                "Bundled skill '{}' has no supporting files.",
                skill.name
            ));
        }
        let failed = |error| format!("Failed to read skill file '{path}': {error}");
        let target = resolve_skill_file(&skill.root, path)?;
        let mut file = File::open(&target).map_err(failed)?;
        let file_len = file.metadata().map_err(failed)?.len();
        match read_text_chunk(&mut file, file_len, offset) {
            Ok((text, next_offset)) => Ok(SkillChunk { text, next_offset }),
            Err(ChunkReadError::Io(error)) => Err(failed(error)),
            Err(ChunkReadError::Binary) => Err(format!(
                "Cannot read binary file '{path}' ({file_len} bytes) as text."
            )),
            Err(ChunkReadError::Offset) => Err(beyond(offset, file_len)),
        }
    }

    fn scripts(&self) -> &'static [BundledScript] {
        SCRIPTS
    }
}

fn beyond(offset: u64, len: u64) -> String {
    format!("offset {offset} exceeds content length ({len} bytes)")
}

fn read_bundled(skill: &SkillEntry, offset: u64) -> Result<SkillText, String> {
    let raw = bundled_skill_markdown(&skill.name).ok_or_else(|| {
        format!(
            "Skill '{}' is not available (not found, disabled, shadowed, or invalid).",
            skill.name
        )
    })?;
    let parsed = parse_skill_markdown(raw, Some(&skill.name))
        .map_err(|error| format!("Skill '{}' is invalid: {error}", skill.name))?;
    let (text, next_offset) = chunk_utf8(&parsed.body, offset, SKILL_CHUNK_BYTES)?;
    Ok(SkillText {
        description: parsed.frontmatter.description,
        root: String::new(),
        body: SkillChunk {
            text: text.to_string(),
            next_offset,
        },
        files: Vec::new(),
        truncated: false,
    })
}

fn read_folder(skill: &SkillEntry, offset: u64) -> Result<SkillText, String> {
    let name = &skill.name;
    let failed = |error| format!("Failed to read {SKILL_FILE_NAME} for skill '{name}': {error}");
    let path = resolve_skill_file(&skill.root, SKILL_FILE_NAME)?;
    let mut file = File::open(&path).map_err(failed)?;
    let file_len = file.metadata().map_err(failed)?.len();
    let (frontmatter, body_start) = read_frontmatter_prefix(&mut file).map_err(failed)?;
    let body_start = skip_body_leading_newline(&mut file, body_start).map_err(failed)?;
    let parsed = parse_skill_markdown(&frontmatter, Some(name))
        .map_err(|error| format!("Skill '{name}' is invalid: {error}"))?;
    let (text, next) = read_text_chunk(&mut file, file_len, body_start.saturating_add(offset))
        .map_err(|error| match error {
            ChunkReadError::Io(error) => failed(error),
            ChunkReadError::Binary => {
                format!("Failed to read {SKILL_FILE_NAME} for skill '{name}': not valid UTF-8 text")
            }
            ChunkReadError::Offset => beyond(offset, file_len.saturating_sub(body_start)),
        })?;
    let (files, truncated) = list_supporting_files(&skill.root, MAX_SUPPORTING_FILES)?;
    Ok(SkillText {
        description: parsed.frontmatter.description,
        root: normalize_display_path(&skill.root),
        body: SkillChunk {
            text,
            next_offset: next.map(|end| end.saturating_sub(body_start)),
        },
        files,
        truncated,
    })
}

/// Slices UTF-8 text into a chunk of at most `max_bytes` starting at `offset`,
/// returning `(chunk, next_offset)`.
fn chunk_utf8(text: &str, offset: u64, max_bytes: usize) -> Result<(&str, Option<u64>), String> {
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
fn resolve_skill_file(skill_root: &Path, rel_path: &str) -> Result<PathBuf, String> {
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

    let Some(relative) = windagent_disk::relative_under(&canonical_root, &canonical_target) else {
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
fn list_supporting_files(skill_root: &Path, limit: usize) -> Result<(Vec<String>, bool), String> {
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
        if windagent_disk::relative_under(canonical_root, &canonical).is_none() {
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

enum ChunkReadError {
    Io(std::io::Error),
    Binary,
    Offset,
}

/// Reads at most one chunk from `offset`: seeks to the character boundary at
/// or before `offset`, then reads `SKILL_CHUNK_BYTES` plus up to 3 bytes to
/// finish a UTF-8 character, trimming the end back to a boundary. The whole
/// file is never read.
fn read_text_chunk(
    file: &mut File,
    file_len: u64,
    offset: u64,
) -> Result<(String, Option<u64>), ChunkReadError> {
    if offset > file_len {
        return Err(ChunkReadError::Offset);
    }
    let aligned_start = aligned_start(file, file_len, offset)?;
    file.seek(SeekFrom::Start(aligned_start))
        .map_err(ChunkReadError::Io)?;
    let mut buf = vec![0u8; SKILL_CHUNK_BYTES + 3];
    let mut read = 0usize;
    while read < buf.len() {
        let n = file.read(&mut buf[read..]).map_err(ChunkReadError::Io)?;
        if n == 0 {
            break;
        }
        read += n;
    }
    buf.truncate(read);
    if buf.contains(&0) {
        return Err(ChunkReadError::Binary);
    }
    let mut end = SKILL_CHUNK_BYTES.min(buf.len());
    while end > 0 && end < buf.len() && buf[end] & 0xC0 == 0x80 {
        end -= 1;
    }
    let text = String::from_utf8(buf[..end].to_vec()).map_err(|_| ChunkReadError::Binary)?;
    let abs_end = aligned_start + end as u64;
    let next = (abs_end < file_len).then_some(abs_end);
    Ok((text, next))
}

/// Largest UTF-8 character boundary at or before `offset` (matches the
/// start alignment of `chunk_utf8`).
fn aligned_start(file: &mut File, file_len: u64, offset: u64) -> Result<u64, ChunkReadError> {
    if offset == 0 {
        return Ok(0);
    }
    let window_start = offset.saturating_sub(3);
    file.seek(SeekFrom::Start(window_start))
        .map_err(ChunkReadError::Io)?;
    let want = usize::try_from((file_len - window_start).min(4)).unwrap_or(0);
    let mut buf = vec![0u8; want];
    let mut read = 0usize;
    while read < buf.len() {
        let n = file.read(&mut buf[read..]).map_err(ChunkReadError::Io)?;
        if n == 0 {
            break;
        }
        read += n;
    }
    buf.truncate(read);
    let available_end = window_start + buf.len() as u64;
    for rel in (0..=buf.len()).rev() {
        let pos = window_start + rel as u64;
        if pos > offset {
            continue;
        }
        let is_boundary =
            pos == 0 || pos == file_len || (pos < available_end && buf[rel] & 0xC0 != 0x80);
        if is_boundary {
            return Ok(pos);
        }
    }
    Ok(window_start)
}

/// Skips one leading `\r\n` or `\n` at `start`, mirroring the body stripping
/// in `parse_skill_markdown`.
fn skip_body_leading_newline(file: &mut File, start: u64) -> Result<u64, std::io::Error> {
    file.seek(SeekFrom::Start(start))?;
    let mut buf = [0u8; 2];
    let mut read = 0usize;
    while read < buf.len() {
        let n = file.read(&mut buf[read..])?;
        if n == 0 {
            break;
        }
        read += n;
    }
    if buf[..read] == *b"\r\n" {
        Ok(start + 2)
    } else if buf.first() == Some(&b'\n') {
        Ok(start + 1)
    } else {
        Ok(start)
    }
}

/// Reads lines until the closing frontmatter `---` (bounded to 256 KiB),
/// returning the prefix text and the byte offset where the body starts.
fn read_frontmatter_prefix(file: &mut File) -> Result<(String, u64), std::io::Error> {
    file.seek(SeekFrom::Start(0))?;
    let cap = MAX_PREVIEW_TEXT_BYTES;
    let mut reader = BufReader::new((&mut *file).take(cap));
    let mut text = String::new();
    let mut lines = 0usize;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        lines += 1;
        text.push_str(&line);
        if lines > 1 && line.trim_end_matches(['\r', '\n']) == "---" {
            break;
        }
    }
    drop(reader);
    let body_start = text.len() as u64;
    Ok((text, body_start))
}
