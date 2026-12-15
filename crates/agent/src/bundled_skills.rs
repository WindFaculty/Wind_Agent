//! Bundled skills embedded in the binary (no on-disk source): the const
//! table below is the single source of truth for discovery and activation.

/// Every bundled skill as `(folder name, raw SKILL.md)`, lowest discovery
/// precedence (workspace/profile skills with the same name shadow these).
pub const BUNDLED_SKILLS: &[(&str, &str)] = &[
    (
        "repo-orientation",
        include_str!("bundled/repo-orientation/SKILL.md"),
    ),
    (
        "spec-to-checklist",
        include_str!("bundled/spec-to-checklist/SKILL.md"),
    ),
    (
        "test-first-bugfix",
        include_str!("bundled/test-first-bugfix/SKILL.md"),
    ),
    (
        "systematic-debugging",
        include_str!("bundled/systematic-debugging/SKILL.md"),
    ),
    (
        "scope-discipline",
        include_str!("bundled/scope-discipline/SKILL.md"),
    ),
    (
        "verification-before-completion",
        include_str!("bundled/verification-before-completion/SKILL.md"),
    ),
    (
        "requesting-review",
        include_str!("bundled/requesting-review/SKILL.md"),
    ),
    (
        "time-and-budget",
        include_str!("bundled/time-and-budget/SKILL.md"),
    ),
];

/// Raw `SKILL.md` text of the bundled skill `name`, if shipped.
#[must_use]
pub fn bundled_skill_markdown(name: &str) -> Option<&'static str> {
    BUNDLED_SKILLS
        .iter()
        .find(|(entry_name, _)| *entry_name == name)
        .map(|(_, raw)| *raw)
}
