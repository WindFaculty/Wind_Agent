//! Agent Skills discovery, frontmatter validation, prompt catalog budgeting
//! and safe file access (DES-G5-103, DES-G5-104, DES-G5-105, ADR-G5-002).

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use windagent_protocol::v3::{SkillSource, SkillSummary, SkillsSettings, WorkspaceId};
use windagent_store::ProfileRoot;

use crate::context::estimate_tokens;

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

/// One valid discovered skill from any source (DES-G5-103).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillEntry {
    pub name: String,
    pub description: String,
    pub source: SkillSource,
    /// Canonical-or-display directory containing `SKILL.md`.
    pub root: PathBuf,
    /// Display path to `SKILL.md` (relative for workspace sources, display path for profile).
    pub path: String,
    pub enabled: bool,
    pub shadowed: bool,
    /// Tool mà phiên phải có thì skill mới vào catalog; rỗng = luôn hiện.
    pub requires_tools: Vec<String>,
}

/// One invalid skill folder discovered during scanning; never loaded (DES-G5-103).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidSkill {
    pub name: String,
    pub source: SkillSource,
    pub path: String,
    pub error: String,
}

/// Full result of scanning all skill sources for a workspace + profile.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillDiscovery {
    /// Valid skills in precedence order (`WorkspaceAgents`, `WorkspaceClaude`, `Profile`,
    /// then `Bundled`), sorted ascending by name within each source.
    pub entries: Vec<SkillEntry>,
    /// Invalid skills encountered during discovery (reported in `skills/list`, never loaded).
    pub invalid: Vec<InvalidSkill>,
}

impl SkillDiscovery {
    /// Enabled, non-shadowed, valid skills in catalog priority order.
    pub fn enabled_skills(&self) -> impl Iterator<Item = &SkillEntry> {
        self.entries
            .iter()
            .filter(|entry| !entry.shadowed && entry.enabled)
    }

    /// Looks up an active (valid, non-shadowed, enabled) skill by exact name.
    #[must_use]
    pub fn find_enabled(&self, name: &str) -> Option<&SkillEntry> {
        self.enabled_skills().find(|entry| entry.name == name)
    }

    /// Valid skills that were shadowed by a higher-precedence skill with the same name.
    pub fn shadowed_entries(&self) -> impl Iterator<Item = &SkillEntry> {
        self.entries.iter().filter(|entry| entry.shadowed)
    }

    /// Projects discovery results into the protocol `SkillSummary` list for `skills/list`.
    ///
    /// Invalid skills are included with `enabled: false`, `shadowed: false`, and their
    /// parse/validation error in `description` so the UI and callers can report them
    /// without altering the F1 `SkillSummary` wire shape.
    #[must_use]
    pub fn to_summaries(&self) -> Vec<SkillSummary> {
        let mut out = Vec::with_capacity(self.entries.len() + self.invalid.len());
        for entry in &self.entries {
            out.push(SkillSummary {
                name: entry.name.clone(),
                description: entry.description.clone(),
                source: entry.source,
                path: entry.path.clone(),
                enabled: entry.enabled,
                shadowed: entry.shadowed,
            });
        }
        for bad in &self.invalid {
            out.push(SkillSummary {
                name: bad.name.clone(),
                description: format!("[invalid] {}", bad.error),
                source: bad.source,
                path: bad.path.clone(),
                enabled: false,
                shadowed: false,
            });
        }
        out
    }
}

/// Output of building the system prompt skills catalog within NFR-M3A-004.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogBuildResult {
    /// Rendered catalog block (`None` when there are no enabled skills or budget is zero).
    pub text: Option<String>,
    /// Number of enabled skills included in the catalog.
    pub included: usize,
    /// Number of enabled skills omitted due to the token budget.
    pub omitted: usize,
    /// Estimated tokens of `text` using [`estimate_tokens`].
    pub estimated_tokens: u64,
    /// Effective token budget (`min(2% * context_window, 10_000)`).
    pub budget_tokens: u64,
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

/// Discovers skills from the sources in precedence order:
/// 1. `<workspace>/.agents/skills/*/SKILL.md` (`WorkspaceAgents`)
/// 2. `<workspace>/.claude/skills/*/SKILL.md` (`WorkspaceClaude`)
/// 3. `<profile>/skills/installed/*` and `<profile>/skills/authored/*` (`Profile`)
/// 4. Bundled skills embedded in the binary (`Bundled`, lowest precedence)
///
/// Uses a direct host-side directory walk (never the workspace gitignore walker)
/// and never reads global Claude Code or Codex directories (ADR-G5-002).
#[must_use]
pub fn discover_skills(
    workspace_root: Option<&Path>,
    workspace_id: Option<&WorkspaceId>,
    profile_root: &ProfileRoot,
    settings: Option<&SkillsSettings>,
) -> SkillDiscovery {
    let mut discovery = SkillDiscovery::default();
    let mut seen_valid_names: HashSet<String> = HashSet::new();

    if let Some(ws_root) = workspace_root {
        scan_source_dir(
            &ws_root.join(".agents").join("skills"),
            SkillSource::WorkspaceAgents,
            Some(WORKSPACE_AGENTS_SKILLS_REL),
            workspace_id,
            settings,
            &mut seen_valid_names,
            &mut discovery,
        );
        scan_source_dir(
            &ws_root.join(".claude").join("skills"),
            SkillSource::WorkspaceClaude,
            Some(WORKSPACE_CLAUDE_SKILLS_REL),
            workspace_id,
            settings,
            &mut seen_valid_names,
            &mut discovery,
        );
    }

    // Profile store: merge authored and installed sorted by folder name so order
    // within SkillSource::Profile is deterministic and ascending by name.
    scan_profile_store(
        profile_root,
        workspace_id,
        settings,
        &mut seen_valid_names,
        &mut discovery,
    );

    // Bundled skills last (lowest precedence): a workspace/profile skill with
    // the same name shadows the bundled one via `seen_valid_names`.
    // `root` stays empty: bundled bodies are served from consts, never disk.
    for (folder_name, raw) in crate::bundled_skills::BUNDLED_SKILLS {
        let display_path = format!("bundled/{folder_name}/{SKILL_FILE_NAME}");
        match parse_skill_markdown(raw, Some(folder_name)) {
            Ok(parsed) => {
                let shadowed = !seen_valid_names.insert(parsed.frontmatter.name.clone());
                let enabled = is_skill_enabled(
                    &parsed.frontmatter.name,
                    SkillSource::Bundled,
                    workspace_id,
                    settings,
                );
                discovery.entries.push(SkillEntry {
                    name: parsed.frontmatter.name,
                    description: parsed.frontmatter.description,
                    source: SkillSource::Bundled,
                    root: PathBuf::new(),
                    path: display_path,
                    enabled,
                    shadowed,
                    requires_tools: parsed.frontmatter.requires_tools,
                });
            }
            Err(error) => discovery.invalid.push(InvalidSkill {
                name: (*folder_name).to_string(),
                source: SkillSource::Bundled,
                path: display_path,
                error,
            }),
        }
    }

    discovery
}

fn scan_profile_store(
    profile_root: &ProfileRoot,
    workspace_id: Option<&WorkspaceId>,
    settings: Option<&SkillsSettings>,
    seen_valid_names: &mut HashSet<String>,
    discovery: &mut SkillDiscovery,
) {
    // Collect immediate child folders from both `authored` and `installed`.
    // Sort by (folder_name, authored_first) so ordering within Profile is
    // deterministic ascending by name.
    let mut candidates: Vec<(String, u8, PathBuf)> = Vec::new();
    for (rank, dir) in [
        (0u8, profile_root.skills_authored_dir()),
        (1u8, profile_root.skills_installed_dir()),
    ] {
        let Ok(read_dir) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in read_dir.flatten() {
            let path = entry.path();
            let folder_name = entry.file_name().to_string_lossy().into_owned();
            if folder_name.starts_with(".tmp-") {
                continue;
            }
            if path.is_dir() {
                candidates.push((folder_name, rank, path));
            }
        }
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    for (folder_name, _, skill_dir) in candidates {
        let skill_md = skill_dir.join(SKILL_FILE_NAME);
        if !skill_md.is_file() {
            continue;
        }
        let display_path = normalize_display_path(&skill_md);
        ingest_skill_dir(
            &folder_name,
            &skill_dir,
            &skill_md,
            display_path,
            SkillSource::Profile,
            workspace_id,
            settings,
            seen_valid_names,
            discovery,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn scan_source_dir(
    source_dir: &Path,
    source: SkillSource,
    rel_prefix: Option<&str>,
    workspace_id: Option<&WorkspaceId>,
    settings: Option<&SkillsSettings>,
    seen_valid_names: &mut HashSet<String>,
    discovery: &mut SkillDiscovery,
) {
    let Ok(read_dir) = fs::read_dir(source_dir) else {
        return;
    };
    let mut folders: Vec<(String, PathBuf)> = read_dir
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if !path.is_dir() {
                return None;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            Some((name, path))
        })
        .collect();
    folders.sort_by(|a, b| a.0.cmp(&b.0));

    for (folder_name, skill_dir) in folders {
        let skill_md = skill_dir.join(SKILL_FILE_NAME);
        if !skill_md.is_file() {
            continue;
        }
        let display_path = match rel_prefix {
            Some(prefix) => format!("{prefix}/{folder_name}/{SKILL_FILE_NAME}"),
            None => normalize_display_path(&skill_md),
        };
        ingest_skill_dir(
            &folder_name,
            &skill_dir,
            &skill_md,
            display_path,
            source,
            workspace_id,
            settings,
            seen_valid_names,
            discovery,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn ingest_skill_dir(
    folder_name: &str,
    skill_dir: &Path,
    skill_md: &Path,
    display_path: String,
    source: SkillSource,
    workspace_id: Option<&WorkspaceId>,
    settings: Option<&SkillsSettings>,
    seen_valid_names: &mut HashSet<String>,
    discovery: &mut SkillDiscovery,
) {
    if let Ok(meta) = fs::metadata(skill_md)
        && meta.len() > MAX_PREVIEW_TEXT_BYTES
    {
        discovery.invalid.push(InvalidSkill {
            name: folder_name.to_string(),
            source,
            path: display_path,
            error: "SKILL.md lớn hơn 256 KiB".to_string(),
        });
        return;
    }
    let raw = match fs::read_to_string(skill_md) {
        Ok(raw) => raw,
        Err(error) => {
            discovery.invalid.push(InvalidSkill {
                name: folder_name.to_string(),
                source,
                path: display_path,
                error: format!("cannot read {SKILL_FILE_NAME}: {error}"),
            });
            return;
        }
    };
    match parse_skill_markdown(&raw, Some(folder_name)) {
        Ok(parsed) => {
            let shadowed = !seen_valid_names.insert(parsed.frontmatter.name.clone());
            let enabled =
                is_skill_enabled(&parsed.frontmatter.name, source, workspace_id, settings);
            let root = windagent_platform::fs::final_path_display(skill_dir)
                .unwrap_or_else(|_| windagent_platform::fs::strip_verbatim(skill_dir));
            discovery.entries.push(SkillEntry {
                name: parsed.frontmatter.name,
                description: parsed.frontmatter.description,
                source,
                root,
                path: display_path,
                enabled,
                shadowed,
                requires_tools: parsed.frontmatter.requires_tools,
            });
        }
        Err(error) => {
            discovery.invalid.push(InvalidSkill {
                name: folder_name.to_string(),
                source,
                path: display_path,
                error,
            });
        }
    }
}

/// Evaluates whether a valid skill is enabled according to `HostSettings.skills`.
/// Defaults to `true` when absent (DES-G5-015).
#[must_use]
pub fn is_skill_enabled(
    name: &str,
    source: SkillSource,
    workspace_id: Option<&WorkspaceId>,
    settings: Option<&SkillsSettings>,
) -> bool {
    let Some(settings) = settings else {
        return true;
    };
    // Prefer an exact workspace-scoped entry when workspace_id is known.
    if let Some(ws_id) = workspace_id
        && let Some(entry) = settings.states.iter().find(|entry| {
            entry.name == name
                && entry.source == source
                && entry.workspace_id.as_ref() == Some(ws_id)
        })
    {
        return entry.enabled;
    }
    // Fall back to a global (workspace_id = None) state entry.
    if let Some(entry) = settings
        .states
        .iter()
        .find(|entry| entry.name == name && entry.source == source && entry.workspace_id.is_none())
    {
        return entry.enabled;
    }
    true
}

/// Computes the catalog token budget: `min(2% of context_window, 10_000)` (NFR-M3A-004).
#[must_use]
pub fn catalog_budget_tokens(context_window: u64) -> u64 {
    context_window
        .saturating_mul(CATALOG_WINDOW_PERCENT)
        .checked_div(100)
        .unwrap_or(0)
        .min(MAX_CATALOG_TOKENS)
}

/// Builds the system-prompt skills catalog from enabled skills within
/// [`catalog_budget_tokens`].
///
/// Bundled skills come first (stable partition of discovery order), then the
/// rest in source-precedence/name order. Entries are added whole; an entry
/// that would exceed the budget is skipped (`continue`, not `break`) so one
/// long description cannot starve later entries, and the catalog reports
/// how many enabled skills were omitted (DES-G5-103, NFR-M3A-004).
#[must_use]
pub fn build_skills_catalog(discovery: &SkillDiscovery, context_window: u64) -> CatalogBuildResult {
    build_skills_catalog_with(discovery, context_window, false)
}

/// Lời mở đầu catalog. Câu "Order" chỉ nêu skill đang có trong catalog, nếu
/// không model kích hoạt skill đã bị lọc và gặp lỗi.
fn catalog_usage(enabled: &[&SkillEntry]) -> String {
    // Mỗi mệnh đề: các mục (tên skill, chú thích), chuỗi nối, phần đuôi.
    type Clause = (
        &'static [(&'static str, &'static str)],
        &'static str,
        &'static str,
    );
    const CLAUSES: [Clause; 6] = [
        (&[("repo-orientation", "")], "", " first"),
        (
            &[
                ("writing-spec", " (spec_write rows with expected+probe)"),
                ("working-checklist", " (short todo_write steps)"),
            ],
            " and ",
            " before writing code",
        ),
        (
            &[("systematic-debugging", ""), ("test-first-bugfix", "")],
            " / ",
            " before a fix",
        ),
        (&[("scope-discipline", "")], "", " throughout"),
        (
            &[
                ("requesting-review", ""),
                ("verification-before-completion", ""),
            ],
            " then ",
            " before the final commit or final reply (in Autonomous mode, before submit)",
        ),
        (
            &[("time-and-budget", "")],
            "",
            " at the start of long autonomous work and after a resumed turn",
        ),
    ];
    let order: Vec<String> = CLAUSES
        .iter()
        .filter_map(|(skills, separator, tail)| {
            let present: Vec<String> = skills
                .iter()
                .filter(|(name, _)| enabled.iter().any(|entry| entry.name == *name))
                .map(|(name, note)| format!("{name}{note}"))
                .collect();
            (!present.is_empty()).then(|| format!("{}{tail}", present.join(separator)))
        })
        .collect();
    let mut usage =
        "Skills: before acting, call activate_skill for every skill whose description matches."
            .to_string();
    if !order.is_empty() {
        usage.push_str(&format!(" Order: {}.", order.join("; ")));
    }
    usage
}

/// Như [`build_skills_catalog`] nhưng `lazy = true` (CT3a) chỉ ghi tên + câu
/// đầu của description (≤ 160 ký tự) và nhắc gọi `activate_skill` để nạp
/// đầy đủ; ngân sách token và footer omission giữ nguyên.
#[must_use]
pub fn build_skills_catalog_with(
    discovery: &SkillDiscovery,
    context_window: u64,
    lazy: bool,
) -> CatalogBuildResult {
    let budget_tokens = catalog_budget_tokens(context_window);
    let enabled: Vec<&SkillEntry> = discovery.enabled_skills().collect();
    if enabled.is_empty() || budget_tokens == 0 {
        return CatalogBuildResult {
            text: None,
            included: 0,
            omitted: enabled.len(),
            estimated_tokens: 0,
            budget_tokens,
        };
    }

    let usage = catalog_usage(&enabled);
    let header = if lazy {
        format!(
            "## Agent Skills\n\n\
             Descriptions below are abbreviated to one short sentence; call activate_skill to load a skill's full instructions. \
             {usage}"
        )
    } else {
        format!("## Agent Skills\n\n{usage}")
    };
    let total = enabled.len();
    // Bundled first (stable partition), then the rest in discovery order.
    let mut ordered: Vec<&SkillEntry> = Vec::with_capacity(total);
    ordered.extend(
        enabled
            .iter()
            .copied()
            .filter(|entry| entry.source == SkillSource::Bundled),
    );
    ordered.extend(
        enabled
            .iter()
            .copied()
            .filter(|entry| entry.source != SkillSource::Bundled),
    );
    let mut body = header;
    let mut included = 0usize;
    let mut skipped = 0usize;

    for (idx, skill) in ordered.iter().enumerate() {
        let clean_desc = if lazy {
            lazy_description(&skill.description)
        } else {
            sanitize_single_line(&skill.description)
        };
        let line = format!("\n- **{}**: {clean_desc}", skill.name);
        let remaining_after = total - (idx + 1);
        // Reserve room for the omission footer at its eventual size: entries
        // still to come could all be skipped on top of those already skipped.
        let footer_bytes = if remaining_after + skipped > 0 {
            omission_footer(remaining_after + skipped).len()
        } else {
            0
        };
        let candidate_bytes = body.len() + line.len() + footer_bytes;
        if estimate_tokens(candidate_bytes as u64) <= budget_tokens {
            body.push_str(&line);
            included += 1;
        } else {
            // Skip this entry and keep trying later (shorter) ones.
            skipped += 1;
        }
    }

    let omitted = total - included;
    if omitted > 0 {
        let footer = omission_footer(omitted);
        if estimate_tokens((body.len() + footer.len()) as u64) <= budget_tokens {
            body.push_str(&footer);
        } else if included == 0 {
            // Even header + omission notice exceeded a tiny window; emit only what fits.
            let compact = format!("(Omitted {omitted} enabled skill(s) due to context budget.)");
            if estimate_tokens(compact.len() as u64) <= budget_tokens {
                let estimated_tokens = estimate_tokens(compact.len() as u64);
                return CatalogBuildResult {
                    text: Some(compact),
                    included: 0,
                    omitted,
                    estimated_tokens,
                    budget_tokens,
                };
            }
            return CatalogBuildResult {
                text: None,
                included: 0,
                omitted,
                estimated_tokens: 0,
                budget_tokens,
            };
        }
    }

    let estimated_tokens = estimate_tokens(body.len() as u64);
    CatalogBuildResult {
        text: Some(body),
        included,
        omitted,
        estimated_tokens,
        budget_tokens,
    }
}

fn omission_footer(omitted: usize) -> String {
    format!("\n\n(Omitted {omitted} additional enabled skill(s) due to context budget.)")
}

fn sanitize_single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Câu đầu của description (CT3a): phần trước `.`/`!`/`?` đầu tiên, một dòng,
/// tối đa 160 ký tự kể cả `…` khi bị cắt.
fn lazy_description(description: &str) -> String {
    const MAX_CHARS: usize = 160;
    let one_line = sanitize_single_line(description);
    let sentence = one_line
        .find(['.', '!', '?'])
        .map_or(one_line.as_str(), |idx| &one_line[..idx]);
    let trimmed = sentence.trim();
    if trimmed.chars().count() <= MAX_CHARS {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(MAX_CHARS - 1).collect();
    out.push('…');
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

/// Normalises a path for display: removes `\\?\` verbatim prefix and uses `/`.
#[must_use]
pub fn normalize_display_path(path: &Path) -> String {
    windagent_platform::fs::strip_verbatim(path)
        .to_string_lossy()
        .replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_frontmatter_and_body() {
        let md = "---\nname: pdf-tools\ndescription: Extract and inspect PDF files.\nlicense: MIT\nallowed-tools: read_file\n---\n\n# Instructions\n\n---\nUse carefully.\n";
        let parsed = parse_skill_markdown(md, Some("pdf-tools")).expect("valid");
        assert_eq!(parsed.frontmatter.name, "pdf-tools");
        assert_eq!(
            parsed.frontmatter.description,
            "Extract and inspect PDF files."
        );
        assert_eq!(parsed.frontmatter.license.as_deref(), Some("MIT"));
        assert_eq!(
            parsed.frontmatter.allowed_tools.as_deref(),
            Some("read_file")
        );
        assert!(parsed.body.contains("# Instructions"));
        assert!(parsed.body.contains("---\nUse carefully."));
    }

    #[test]
    fn rejects_invalid_frontmatter_cases() {
        // Missing frontmatter
        assert!(parse_skill_markdown("# No frontmatter", Some("a")).is_err());
        // Name mismatch
        assert!(
            parse_skill_markdown("---\nname: foo\ndescription: ok\n---\nbody", Some("bar"))
                .is_err()
        );
        // Uppercase in name
        assert!(
            parse_skill_markdown("---\nname: Foo\ndescription: ok\n---\nbody", Some("Foo"))
                .is_err()
        );
        // Name > 64 chars
        let long_name = "a".repeat(65);
        assert!(
            parse_skill_markdown(
                &format!("---\nname: {long_name}\ndescription: ok\n---\n"),
                Some(&long_name)
            )
            .is_err()
        );
        // Description > 1024 chars
        let long_desc = "d".repeat(1025);
        assert!(
            parse_skill_markdown(
                &format!("---\nname: ok\ndescription: {long_desc}\n---\n"),
                Some("ok")
            )
            .is_err()
        );
        // Missing description
        assert!(parse_skill_markdown("---\nname: ok\n---\nbody", Some("ok")).is_err());
        // Multiline list value
        assert!(
            parse_skill_markdown(
                "---\nname: ok\ndescription: valid\ntags:\n  - one\n  - two\n---\nbody",
                Some("ok")
            )
            .is_err()
        );
        // Block scalar
        assert!(
            parse_skill_markdown(
                "---\nname: ok\ndescription: |\n  multi line\n---\nbody",
                Some("ok")
            )
            .is_err()
        );
    }

    #[test]
    fn render_skill_markdown_round_trips() {
        let rendered = render_skill_markdown(
            "my-skill",
            "Handles: \"quotes\", colons, and #hashes",
            "# Heading\n\nBody text.",
        );
        let parsed = parse_skill_markdown(&rendered, Some("my-skill")).expect("round-trip");
        assert_eq!(parsed.frontmatter.name, "my-skill");
        assert_eq!(
            parsed.frontmatter.description,
            "Handles: \"quotes\", colons, and #hashes"
        );
        assert_eq!(parsed.body.trim(), "# Heading\n\nBody text.");
    }

    #[test]
    fn lazy_catalog_uses_first_sentence_and_full_catalog_is_unchanged() {
        let entry = |name: &str, description: String| SkillEntry {
            name: name.to_string(),
            description,
            source: SkillSource::Profile,
            root: PathBuf::new(),
            path: format!("skills/{name}/SKILL.md"),
            enabled: true,
            shadowed: false,
            requires_tools: Vec::new(),
        };
        let long = format!("{} {}", "Chi tiết dài dòng".repeat(30), "kết thúc.");
        let discovery = SkillDiscovery {
            entries: vec![
                entry(
                    "short-skill",
                    "Short first sentence. Second sentence with many more details.".to_string(),
                ),
                entry("long-skill", long),
            ],
            invalid: Vec::new(),
        };

        let full = build_skills_catalog(&discovery, 128_000);
        let off = build_skills_catalog_with(&discovery, 128_000, false);
        assert_eq!(off, full, "cờ tắt phải y hệt catalog cũ");

        let lazy = build_skills_catalog_with(&discovery, 128_000, true);
        let text = lazy.text.as_deref().expect("lazy catalog");
        assert!(
            text.contains("Descriptions below are abbreviated") && text.contains("activate_skill"),
            "header phải nói rõ mô tả rút gọn và cách nạp đầy đủ: {text}"
        );
        assert!(text.contains("- **short-skill**: Short first sentence\n"));
        assert!(!text.contains("Second sentence"), "chỉ giữ câu đầu: {text}");
        assert!(
            lazy.estimated_tokens < full.estimated_tokens,
            "catalog lazy phải ngắn hơn đáng kể: {} vs {}",
            lazy.estimated_tokens,
            full.estimated_tokens
        );
        let long_line = text
            .lines()
            .find(|line| line.contains("**long-skill**"))
            .expect("long-skill line");
        let desc = long_line.split_once(": ").expect("desc").1;
        assert!(desc.ends_with('…'), "cắt phải thêm …: {desc}");
        assert!(
            desc.chars().count() <= 160,
            "mô tả lazy vượt 160 ký tự: {}",
            desc.chars().count()
        );

        // Ngân sách vẫn được áp dụng: cửa sổ rất nhỏ thì có footer omission.
        let tiny = build_skills_catalog_with(&discovery, 1_000, true);
        assert!(tiny.estimated_tokens <= tiny.budget_tokens);
    }

    #[test]
    fn script_detection_matches_extensions_shebang_and_binary() {
        assert!(is_script_file("scripts/run.ps1", b"Write-Host hi", false));
        assert!(is_script_file("a.BAT", b"echo hi", false));
        assert!(is_script_file("a.cmd", b"echo hi", false));
        assert!(is_script_file("a.sh", b"echo hi", false));
        assert!(is_script_file("a.py", b"print(1)", false));
        assert!(is_script_file("a.js", b"console.log(1)", false));
        assert!(is_script_file("a.ts", b"const x: number = 1;", false));
        assert!(is_script_file("tool.exe", b"not-binary-text", false));
        assert!(is_script_file(
            "bin/runner",
            b"#!/usr/bin/env bash\necho hi",
            false
        ));
        assert!(is_script_file("data.bin", b"\x00\x01\x02", true));
        assert!(!is_script_file("README.md", b"# Docs", false));
        assert!(!is_script_file("reference.txt", b"plain text", false));
    }
}
