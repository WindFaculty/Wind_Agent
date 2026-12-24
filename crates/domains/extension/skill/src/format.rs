//! Parsing, validating and rendering skill `SKILL.md` files, and spotting
//! binary or script files inside a staged skill.

use std::collections::BTreeMap;
use std::path::Path;

/// Maximum length of a skill `name` (agentskills spec, DES-G5-103).
pub const MAX_SKILL_NAME_LEN: usize = 64;
/// Maximum length (in Unicode scalar values) of a skill `description` (DES-G5-103).
pub const MAX_SKILL_DESCRIPTION_LEN: usize = 1024;
/// Hard ceiling on catalog tokens in the system prompt (NFR-M3A-004).
pub const MAX_CATALOG_TOKENS: u64 = 10_000;
/// Percentage of the model context window allocated to the skills catalog (NFR-M3A-004).
pub const CATALOG_WINDOW_PERCENT: u64 = 2;
/// Text chunk size returned by `activate_skill` (DES-G5-104).
pub const SKILL_CHUNK_BYTES: usize = 32 * 1024;
/// Maximum supporting files listed by `activate_skill` without `path` (DES-G5-104).
pub const MAX_SUPPORTING_FILES: usize = 100;
/// Maximum size of any text file in a Git install preview (DES-G5-105, SEC-G5-005).
pub const MAX_PREVIEW_TEXT_BYTES: u64 = 256 * 1024;
/// Relative directory for `.agents/skills` in a workspace.
pub const WORKSPACE_AGENTS_SKILLS_REL: &str = ".agents/skills";
/// Relative directory for `.claude/skills` in a workspace.
pub const WORKSPACE_CLAUDE_SKILLS_REL: &str = ".claude/skills";
/// Canonical skill manifest file name.
pub const SKILL_FILE_NAME: &str = "SKILL.md";

const SCRIPT_EXTENSIONS: &[&str] = &["ps1", "bat", "cmd", "sh", "py", "js", "ts", "exe"];

/// Parsed scalar frontmatter of a `SKILL.md` file (DES-G5-103).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillFrontmatter {
    pub name: String,
    pub description: String,
    pub license: Option<String>,
    pub compatibility: Option<String>,
    /// Informational only; never relaxes runtime policy or mode gates (ADR-G5-002).
    pub allowed_tools: Option<String>,
    /// `requires-tools: a, b` — skill chỉ hiện trong phiên có đủ các tool này.
    pub requires_tools: Vec<String>,
}

/// Parsed `SKILL.md`: validated frontmatter plus the Markdown body after `---`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSkillMarkdown {
    pub frontmatter: SkillFrontmatter,
    pub body: String,
}

/// Validates an agentskills `name`: 1..=64 ASCII lowercase letters, digits or hyphens,
/// not starting or ending with `-`, and not a Windows reserved device name.
pub fn validate_skill_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("skill name must not be empty".to_string());
    }
    if name.len() > MAX_SKILL_NAME_LEN {
        return Err(format!(
            "skill name exceeds {MAX_SKILL_NAME_LEN} characters ({} chars)",
            name.len()
        ));
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(
            "skill name must contain only lowercase ASCII letters, digits and hyphens".to_string(),
        );
    }
    if name.starts_with('-') || name.ends_with('-') {
        return Err("skill name must not start or end with a hyphen".to_string());
    }
    if windagent_platform::fs::is_device_name(name) {
        return Err(format!("skill name '{name}' is a reserved device name"));
    }
    Ok(())
}

/// Validates an agentskills `description`: non-empty, <= 1024 characters.
pub fn validate_skill_description(description: &str) -> Result<(), String> {
    let trimmed = description.trim();
    if trimmed.is_empty() {
        return Err("skill description must not be empty".to_string());
    }
    let char_count = trimmed.chars().count();
    if char_count > MAX_SKILL_DESCRIPTION_LEN {
        return Err(format!(
            "skill description exceeds {MAX_SKILL_DESCRIPTION_LEN} characters ({char_count} chars)"
        ));
    }
    Ok(())
}

/// Parses `SKILL.md` YAML frontmatter strictly according to DES-G5-103.
///
/// Only scalar `key: value` lines inside a leading `--- ... ---` block are
/// accepted. Multiline/list values, missing `name`/`description`, invalid
/// lengths/characters, or folder-name mismatches return `Err`.
pub fn parse_skill_markdown(
    raw: &str,
    expected_folder_name: Option<&str>,
) -> Result<ParsedSkillMarkdown, String> {
    let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut lines = text.split('\n');
    let first = lines
        .next()
        .ok_or_else(|| "SKILL.md is empty".to_string())?
        .trim_end_matches('\r');
    if first != "---" {
        return Err("SKILL.md must begin with a '---' YAML frontmatter block".to_string());
    }

    let mut fm_lines = Vec::new();
    let mut closed = false;
    let mut consumed_bytes = first.len() + usize::from(text.len() > first.len());
    // Compute byte offset accurately by walking raw slices.
    let mut offset = if text.as_bytes().get(first.len()) == Some(&b'\r') {
        if text.as_bytes().get(first.len() + 1) == Some(&b'\n') {
            first.len() + 2
        } else {
            first.len() + 1
        }
    } else if text.as_bytes().get(first.len()) == Some(&b'\n') {
        first.len() + 1
    } else {
        first.len()
    };

    for raw_line in lines {
        let line = raw_line.trim_end_matches('\r');
        let advance = raw_line.len() + usize::from(offset + raw_line.len() < text.len());
        offset = offset.saturating_add(advance).min(text.len());
        if line == "---" {
            closed = true;
            consumed_bytes = offset;
            break;
        }
        fm_lines.push(line);
    }

    if !closed {
        return Err("SKILL.md frontmatter is missing closing '---'".to_string());
    }

    let mut fields: BTreeMap<String, String> = BTreeMap::new();
    for (idx, line) in fm_lines.iter().enumerate() {
        let line_no = idx + 2;
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') || line.starts_with('-') {
            return Err(format!(
                "frontmatter line {line_no}: multiline or list values are not allowed"
            ));
        }
        let Some((raw_key, raw_val)) = line.split_once(':') else {
            return Err(format!(
                "frontmatter line {line_no}: expected 'key: value' scalar line"
            ));
        };
        let key = raw_key.trim();
        if key.is_empty() || key.chars().any(char::is_whitespace) {
            return Err(format!(
                "frontmatter line {line_no}: invalid key '{raw_key}'"
            ));
        }
        let val_trimmed = raw_val.trim();
        if val_trimmed.is_empty() {
            return Err(format!(
                "frontmatter line {line_no}: key '{key}' has empty or multiline value"
            ));
        }
        if matches!(val_trimmed, "|" | ">" | "|-" | ">-" | "|+" | ">+") {
            return Err(format!(
                "frontmatter line {line_no}: block scalar for '{key}' is not supported"
            ));
        }
        if val_trimmed.starts_with('[') || val_trimmed.starts_with('{') {
            return Err(format!(
                "frontmatter line {line_no}: list or map value for '{key}' is not allowed"
            ));
        }
        let value = parse_yaml_scalar(val_trimmed)
            .map_err(|err| format!("frontmatter line {line_no}: {err}"))?;
        if fields.insert(key.to_string(), value).is_some() {
            return Err(format!("frontmatter line {line_no}: duplicate key '{key}'"));
        }
    }

    let name = fields
        .remove("name")
        .ok_or_else(|| "frontmatter is missing required 'name'".to_string())?;
    validate_skill_name(&name)?;
    if let Some(expected) = expected_folder_name
        && name != expected
    {
        return Err(format!(
            "skill name '{name}' does not match folder name '{expected}'"
        ));
    }

    let description = fields
        .remove("description")
        .ok_or_else(|| "frontmatter is missing required 'description'".to_string())?;
    validate_skill_description(&description)?;

    let body_raw = text.get(consumed_bytes..).unwrap_or("");
    let body = body_raw
        .strip_prefix("\r\n")
        .or_else(|| body_raw.strip_prefix('\n'))
        .unwrap_or(body_raw)
        .to_string();

    Ok(ParsedSkillMarkdown {
        frontmatter: SkillFrontmatter {
            name,
            description: description.trim().to_string(),
            license: fields.remove("license"),
            compatibility: fields.remove("compatibility"),
            allowed_tools: fields.remove("allowed-tools"),
            requires_tools: fields
                .remove("requires-tools")
                .map(|list| {
                    list.split(',')
                        .map(|name| name.trim().to_string())
                        .filter(|name| !name.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
        },
        body,
    })
}

fn parse_yaml_scalar(raw: &str) -> Result<String, String> {
    if let Some(inner) = raw.strip_prefix('"') {
        let Some(inner) = inner.strip_suffix('"') else {
            return Err("unclosed double-quoted scalar".to_string());
        };
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => return Err("dangling escape in double-quoted scalar".to_string()),
                }
            } else {
                out.push(ch);
            }
        }
        return Ok(out);
    }
    if let Some(inner) = raw.strip_prefix('\'') {
        let Some(inner) = inner.strip_suffix('\'') else {
            return Err("unclosed single-quoted scalar".to_string());
        };
        return Ok(inner.replace("''", "'"));
    }
    Ok(raw.to_string())
}

/// Renders a valid `SKILL.md` for `skills/upsert` that round-trips through
/// [`parse_skill_markdown`].
#[must_use]
pub fn render_skill_markdown(name: &str, description: &str, body: &str) -> String {
    let escaped_desc = serde_json::to_string(description.trim())
        .unwrap_or_else(|_| format!("\"{}\"", description.trim().replace('"', "\\\"")));
    let body_trimmed = body.trim_start_matches(['\r', '\n']);
    let mut out = format!("---\nname: {name}\ndescription: {escaped_desc}\n---\n\n{body_trimmed}");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Returns true when bytes represent binary (non-UTF-8 or containing NUL).
#[must_use]
pub fn is_binary_bytes(bytes: &[u8]) -> bool {
    bytes.contains(&0) || std::str::from_utf8(bytes).is_err()
}

/// Returns true when a file in a staged skill must be flagged as `script: true`
/// (DES-G5-105, SEC-G5-005):
/// - Extension in `.ps1`, `.bat`, `.cmd`, `.sh`, `.py`, `.js`, `.ts`, `.exe`
/// - Starts with `#!` shebang (with optional UTF-8 BOM)
/// - Any binary file
#[must_use]
pub fn is_script_file(rel_path: &str, bytes: &[u8], binary: bool) -> bool {
    if binary {
        return true;
    }
    if let Some(ext) = Path::new(rel_path).extension().and_then(|e| e.to_str())
        && SCRIPT_EXTENSIONS
            .iter()
            .any(|candidate| ext.eq_ignore_ascii_case(candidate))
    {
        return true;
    }
    let content = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    content.starts_with(b"#!")
}
