//! `activate_skill`: progressive-disclosure loader for enabled Agent Skills
//! and their supporting files (DES-G5-104, DES-G5-014, SEC-G5-005).

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use windagent_extension_api::SkillSource;
use windagent_session_api::{SessionUpdate, ToolKind};

use crate::skills::{
    MAX_PREVIEW_TEXT_BYTES, MAX_SUPPORTING_FILES, SKILL_CHUNK_BYTES, SKILL_FILE_NAME, chunk_utf8,
    list_supporting_files, normalize_display_path, parse_skill_markdown, resolve_skill_file,
};
use crate::tool_api::{DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema};

/// Large enough that a 32 KiB JSON-escaped chunk plus up to 100 file names and
/// `<untrusted>` wrapper usually fit without spilling; anything above still
/// spills through the loop's `fit_inline` CAS path like other tools (CT1).
const ACTIVATE_SKILL_INLINE_LIMIT: usize = 96 * 1024;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ActivateSkillParams {
    /// Exact name of an enabled skill from the skills catalog.
    pub name: String,
    /// Optional relative path to a supporting file inside the skill directory.
    #[serde(default)]
    pub path: Option<String>,
    /// Optional UTF-8 byte offset for 32 KiB chunked pagination (use `next_offset`).
    #[serde(default)]
    pub offset: Option<u64>,
}

pub struct ActivateSkill;

impl Tool for ActivateSkill {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "activate_skill".to_string(),
            description: "Load an enabled Agent Skill's SKILL.md instructions (without `path`) along with its root directory and up to 100 supporting files, or read a specific supporting text file inside that skill folder (with `path`). Text is returned in 32 KiB chunks with `next_offset` when more remains.".to_string(),
            parameters: params_schema::<ActivateSkillParams>(),
            kind: ToolKind::Read,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: ActivateSkillParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Invalid parameters: {error}")),
            };
            let skill_name = params.name.trim();
            if skill_name.is_empty() {
                return ToolOutcome::error("Skill name must not be empty.");
            }
            let discovery = match ctx.session.skills() {
                Ok(discovery) => discovery,
                Err(error) => {
                    return ToolOutcome::error(format!("Failed to load skills catalog: {error}"));
                }
            };
            let Some(skill) = discovery.find_enabled(skill_name).cloned() else {
                return ToolOutcome::error(format!(
                    "Skill '{skill_name}' is not available (not found, disabled, shadowed, or invalid)."
                ));
            };
            let offset = params.offset.unwrap_or(0);

            // Bundled skills have no disk root: serve the embedded const body
            // (no supporting-file list, no `path` reads).
            if skill.source == SkillSource::Bundled {
                if params.path.is_some() {
                    return ToolOutcome::error(format!(
                        "Bundled skill '{}' has no supporting files.",
                        skill.name
                    ));
                }
                let Some(raw) = crate::bundled_skills::bundled_skill_markdown(&skill.name) else {
                    return ToolOutcome::error(format!(
                        "Skill '{skill_name}' is not available (not found, disabled, shadowed, or invalid)."
                    ));
                };
                let parsed = match parse_skill_markdown(raw, Some(&skill.name)) {
                    Ok(parsed) => parsed,
                    Err(error) => {
                        return ToolOutcome::error(format!(
                            "Skill '{}' is invalid: {error}",
                            skill.name
                        ));
                    }
                };
                let (body_chunk, next_offset) =
                    match chunk_utf8(&parsed.body, offset, SKILL_CHUNK_BYTES) {
                        Ok(parts) => parts,
                        Err(error) => return ToolOutcome::error(error),
                    };
                if offset == 0 {
                    ctx.emit(SessionUpdate::SkillActivated {
                        skill_name: skill.name.clone(),
                        source: skill.source,
                        path: skill.path.clone(),
                    })
                    .await;
                }
                let mut payload = json!({
                    "name": skill.name,
                    "description": parsed.frontmatter.description,
                    "root": "",
                    "body": body_chunk,
                    "files": [],
                    "truncated": false,
                });
                if let Some(next) = next_offset {
                    payload["next_offset"] = json!(next);
                }
                return with_skill_trust(
                    ToolOutcome::ok(payload.to_string())
                        .with_inline_limit(ACTIVATE_SKILL_INLINE_LIMIT),
                    skill.source,
                    &skill.name,
                );
            }

            if let Some(rel_path) = params.path {
                let target = match resolve_skill_file(&skill.root, &rel_path) {
                    Ok(path) => path,
                    Err(error) => return ToolOutcome::error(error),
                };
                let mut file = match File::open(&target) {
                    Ok(file) => file,
                    Err(error) => {
                        return ToolOutcome::error(format!(
                            "Failed to read skill file '{rel_path}': {error}"
                        ));
                    }
                };
                let file_len = match file.metadata() {
                    Ok(meta) => meta.len(),
                    Err(error) => {
                        return ToolOutcome::error(format!(
                            "Failed to read skill file '{rel_path}': {error}"
                        ));
                    }
                };
                let (chunk, next_offset) = match read_text_chunk(&mut file, file_len, offset) {
                    Ok(parts) => parts,
                    Err(ChunkReadError::Io(error)) => {
                        return ToolOutcome::error(format!(
                            "Failed to read skill file '{rel_path}': {error}"
                        ));
                    }
                    Err(ChunkReadError::Binary) => {
                        return ToolOutcome::error(format!(
                            "Cannot read binary file '{rel_path}' ({file_len} bytes) as text."
                        ));
                    }
                    Err(ChunkReadError::Offset) => {
                        return ToolOutcome::error(format!(
                            "offset {offset} exceeds content length ({file_len} bytes)"
                        ));
                    }
                };
                let mut payload = json!({
                    "name": skill.name,
                    "description": skill.description,
                    "path": rel_path.trim().replace('\\', "/"),
                    "content": chunk,
                });
                if let Some(next) = next_offset {
                    payload["next_offset"] = json!(next);
                }
                return with_skill_trust(
                    ToolOutcome::ok(payload.to_string())
                        .with_inline_limit(ACTIVATE_SKILL_INLINE_LIMIT),
                    skill.source,
                    &skill.name,
                );
            }

            let skill_md_path = match resolve_skill_file(&skill.root, SKILL_FILE_NAME) {
                Ok(path) => path,
                Err(error) => return ToolOutcome::error(error),
            };
            let mut file = match File::open(&skill_md_path) {
                Ok(file) => file,
                Err(error) => {
                    return ToolOutcome::error(format!(
                        "Failed to read {SKILL_FILE_NAME} for skill '{}': {error}",
                        skill.name
                    ));
                }
            };
            let file_len = match file.metadata() {
                Ok(meta) => meta.len(),
                Err(error) => {
                    return ToolOutcome::error(format!(
                        "Failed to read {SKILL_FILE_NAME} for skill '{}': {error}",
                        skill.name
                    ));
                }
            };
            let (frontmatter_text, body_start) = match read_frontmatter_prefix(&mut file) {
                Ok(parts) => parts,
                Err(error) => {
                    return ToolOutcome::error(format!(
                        "Failed to read {SKILL_FILE_NAME} for skill '{}': {error}",
                        skill.name
                    ));
                }
            };
            let body_start = match skip_body_leading_newline(&mut file, body_start) {
                Ok(start) => start,
                Err(error) => {
                    return ToolOutcome::error(format!(
                        "Failed to read {SKILL_FILE_NAME} for skill '{}': {error}",
                        skill.name
                    ));
                }
            };
            let parsed = match parse_skill_markdown(&frontmatter_text, Some(&skill.name)) {
                Ok(parsed) => parsed,
                Err(error) => {
                    return ToolOutcome::error(format!(
                        "Skill '{}' is invalid: {error}",
                        skill.name
                    ));
                }
            };
            let body_len = file_len.saturating_sub(body_start);
            let (body_chunk, next_offset) =
                match read_text_chunk(&mut file, file_len, body_start.saturating_add(offset)) {
                    Ok((chunk, next)) => (chunk, next.map(|abs| abs.saturating_sub(body_start))),
                    Err(ChunkReadError::Io(error)) => {
                        return ToolOutcome::error(format!(
                            "Failed to read {SKILL_FILE_NAME} for skill '{}': {error}",
                            skill.name
                        ));
                    }
                    Err(ChunkReadError::Binary) => {
                        return ToolOutcome::error(format!(
                            "Failed to read {SKILL_FILE_NAME} for skill '{}': not valid UTF-8 text",
                            skill.name
                        ));
                    }
                    Err(ChunkReadError::Offset) => {
                        return ToolOutcome::error(format!(
                            "offset {offset} exceeds content length ({body_len} bytes)"
                        ));
                    }
                };
            let (files, truncated) = match list_supporting_files(&skill.root, MAX_SUPPORTING_FILES)
            {
                Ok(result) => result,
                Err(error) => return ToolOutcome::error(error),
            };

            if offset == 0 {
                ctx.emit(SessionUpdate::SkillActivated {
                    skill_name: skill.name.clone(),
                    source: skill.source,
                    path: skill.path.clone(),
                })
                .await;
            }

            let mut payload = json!({
                "name": skill.name,
                "description": parsed.frontmatter.description,
                "root": normalize_display_path(&skill.root),
                "body": body_chunk,
                "files": files,
                "truncated": truncated,
            });
            if let Some(next) = next_offset {
                payload["next_offset"] = json!(next);
            }
            with_skill_trust(
                ToolOutcome::ok(payload.to_string()).with_inline_limit(ACTIVATE_SKILL_INLINE_LIMIT),
                skill.source,
                &skill.name,
            )
        })
    }
}

/// Trust tier: workspace skills are repo-supplied (the real injection
/// surface), so their text stays wrapped as `<untrusted>`; bundled and
/// profile skills are returned unwrapped as instructions to follow.
fn with_skill_trust(outcome: ToolOutcome, source: SkillSource, name: &str) -> ToolOutcome {
    match source {
        SkillSource::WorkspaceAgents | SkillSource::WorkspaceClaude => {
            outcome.with_untrusted(format!("skill:{name}"))
        }
        SkillSource::Bundled | SkillSource::Profile => outcome.without_untrusted(),
    }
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
