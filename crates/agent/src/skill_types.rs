//! Discovered skill data types shared by session and tool contract.

use std::path::PathBuf;

use windagent_extension_api::SkillSource;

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
