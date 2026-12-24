//! Skills found on disk, and how a session reads them.

use std::path::{Path, PathBuf};

use windagent_types::WorkspaceId;

use crate::{SkillSource, SkillSummary, SkillsSettings};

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

/// One part of a text, from a byte offset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillChunk {
    pub text: String,
    /// Where the next part starts; `None` at the end.
    pub next_offset: Option<u64>,
}

/// The instructions of a skill, or a part of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillText {
    pub description: String,
    /// The folder of the skill for display; empty for a bundled one.
    pub root: String,
    pub body: SkillChunk,
    /// Other files of the skill, as paths a session can ask for.
    pub files: Vec<String>,
    /// There are more files than listed.
    pub truncated: bool,
}

/// A script the program ships with a bundled skill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BundledScript {
    pub skill: &'static str,
    /// File name.
    pub name: &'static str,
    pub source: &'static str,
    /// Programs it needs on this machine.
    pub programs: &'static [&'static str],
}

/// Skills as a session uses them. Errors are sentences for the model.
pub trait Skills: Send + Sync {
    /// Finds every skill of the workspace, the profile and the program.
    fn discover(
        &self,
        workspace: (&Path, &WorkspaceId),
        profile_root: &Path,
        settings: Option<&SkillsSettings>,
    ) -> SkillDiscovery;

    /// The list of skills in the system prompt, within its token budget.
    /// `lazy` shortens each description to a sentence.
    fn catalog(&self, found: &SkillDiscovery, context_window: u64, lazy: bool) -> Option<String>;

    fn read(&self, skill: &SkillEntry, offset: u64) -> Result<SkillText, String>;

    /// Reads another text file of the skill; never one outside its folder.
    fn read_file(&self, skill: &SkillEntry, path: &str, offset: u64) -> Result<SkillChunk, String>;

    /// Every script that the program ships with a bundled skill.
    fn scripts(&self) -> &'static [BundledScript];
}
