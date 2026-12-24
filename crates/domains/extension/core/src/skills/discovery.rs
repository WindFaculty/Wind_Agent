//! Skill discovery across workspace, profile and bundled sources, and the
//! discovered entry types.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use windagent_disk::ProfileRoot;
use windagent_extension_api::{SkillSource, SkillSummary, SkillsSettings};
use windagent_types::WorkspaceId;

use super::format::{
    MAX_PREVIEW_TEXT_BYTES, SKILL_FILE_NAME, WORKSPACE_AGENTS_SKILLS_REL,
    WORKSPACE_CLAUDE_SKILLS_REL, parse_skill_markdown,
};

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

/// Normalises a path for display: removes `\\?\` verbatim prefix and uses `/`.
#[must_use]
pub fn normalize_display_path(path: &Path) -> String {
    windagent_platform::fs::strip_verbatim(path)
        .to_string_lossy()
        .replace('\\', "/")
}
