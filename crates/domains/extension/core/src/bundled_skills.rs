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
        "writing-spec",
        include_str!("bundled/writing-spec/SKILL.md"),
    ),
    (
        "working-checklist",
        include_str!("bundled/working-checklist/SKILL.md"),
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
    (
        "solution-checking",
        include_str!("bundled/solution-checking/SKILL.md"),
    ),
    (
        "constraint-checking",
        include_str!("bundled/constraint-checking/SKILL.md"),
    ),
    (
        "document-editing",
        include_str!("bundled/document-editing/SKILL.md"),
    ),
    (
        "video-editing",
        include_str!("bundled/video-editing/SKILL.md"),
    ),
    (
        "marketing-draft",
        include_str!("bundled/marketing-draft/SKILL.md"),
    ),
];

/// Script shipped with the bundled `document-editing` skill.
pub const DOCUMENT_EDITING_SCRIPT: &str = include_str!("bundled/document-editing/scripts/doc.py");
/// Script shipped with the bundled `video-editing` skill.
pub const VIDEO_EDITING_SCRIPT: &str = include_str!("bundled/video-editing/scripts/render.py");

/// Raw `SKILL.md` text of the bundled skill `name`, if shipped.
#[must_use]
pub fn bundled_skill_markdown(name: &str) -> Option<&'static str> {
    BUNDLED_SKILLS
        .iter()
        .find(|(entry_name, _)| *entry_name == name)
        .map(|(_, raw)| *raw)
}

#[cfg(test)]
mod tests {
    use super::{BUNDLED_SKILLS, bundled_skill_markdown};

    /// FW10: preamble worker dặn để nguyên `.windagent/tmp/`; skill không
    /// được dặn ngược lại, nếu không mỗi lần xoá lại dừng chờ duyệt.
    #[test]
    fn no_skill_asks_to_delete_the_scratch_directory() {
        for (name, raw) in BUNDLED_SKILLS {
            let text = raw.split_whitespace().collect::<Vec<_>>().join(" ");
            for wrong in [
                "delete them before finishing",
                "Remove it before finishing",
                "Delete scratch and probe files",
            ] {
                assert!(!text.contains(wrong), "{name}: {wrong}");
            }
        }
        for name in ["solution-checking", "verification-before-completion"] {
            let raw = bundled_skill_markdown(name).expect("bundled");
            let text = raw.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(text.contains(".windagent/tmp/"), "{name}");
            assert!(text.contains("does not make it stale"), "{name}");
        }
    }

    #[test]
    fn solution_checking_asks_for_examples_an_independent_brute_and_a_fast_enough_algorithm() {
        let raw = bundled_skill_markdown("solution-checking").expect("bundled");
        let text = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        for needle in [
            "from the first check: they run before the random inputs",
            "`brute` must solve the problem a different way",
            "allow a few seconds",
            "Over the limit means not done",
            "change the algorithm",
            "Do not tune constants",
        ] {
            assert!(text.contains(needle), "{needle}");
        }
    }

    #[test]
    fn test_first_bugfix_has_probe_sections() {
        let skill = bundled_skill_markdown("test-first-bugfix").expect("test-first-bugfix bundled");
        for needle in [
            "Before the first edit",
            "After the fix",
            "`run_probe` usage",
            "Verdict matrix",
            "RED_THEN_GREEN",
            "NOT_RED_ON_PRISTINE",
            "STILL_RED",
            "UNEXPECTED_GREEN",
        ] {
            assert!(
                skill.contains(needle),
                "thiếu `{needle}` trong test-first-bugfix:\n{skill}"
            );
        }
    }
}
