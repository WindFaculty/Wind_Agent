//! P18.1 task intent: what the user is asking the agent to do.
//!
//! Intent classification is a deterministic lexicon over the task words
//! (English + the Vietnamese terms the workspace docs use). It never calls a
//! model: the same task text always yields the same intent.

use std::fmt;

/// One intent of a coding task (P18.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TaskIntent {
    /// Explain/understand/locate; no mutation expected.
    #[default]
    Understand,
    /// Repair a defect.
    Fix,
    /// Add a capability or behavior.
    Add,
    /// Restructure without changing behavior.
    Refactor,
    /// Prove behavior: tests, checks, reproduction.
    Verify,
}

impl TaskIntent {
    pub const ALL: [Self; 5] = [
        Self::Understand,
        Self::Fix,
        Self::Add,
        Self::Refactor,
        Self::Verify,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Understand => "UNDERSTAND",
            Self::Fix => "FIX",
            Self::Add => "ADD",
            Self::Refactor => "REFACTOR",
            Self::Verify => "VERIFY",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|intent| intent.as_str() == value)
    }

    /// True when the intent may change workspace state.
    pub const fn mutates(self) -> bool {
        matches!(self, Self::Fix | Self::Add | Self::Refactor)
    }
}

impl fmt::Display for TaskIntent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Lexicon entries per intent, strongest first. Matching is exact on
/// normalized lowercase tokens (see `architecture::tokens`).
const LEXICON: &[(&str, &[&str])] = &[
    (
        "FIX",
        &[
            "fix",
            "repair",
            "bug",
            "broken",
            "regression",
            "failure",
            "fail",
            "crash",
            "wrong",
            "incorrect",
            "stale",
            "deadlock",
            "hang",
            "sửa",
            "lỗi",
            "hỏng",
            "sai",
        ],
    ),
    (
        "VERIFY",
        &[
            "verify",
            "test",
            "check",
            "validate",
            "assert",
            "reproduce",
            "diagnose",
            "kiểm",
            "tra",
            "xác",
            "nhận",
        ],
    ),
    (
        "REFACTOR",
        &[
            "refactor",
            "rename",
            "restructure",
            "extract",
            "simplify",
            "cleanup",
            "clean",
            "move",
            "đổi",
            "tên",
            "tách",
            "gộp",
        ],
    ),
    (
        "ADD",
        &[
            "add",
            "implement",
            "create",
            "introduce",
            "feature",
            "support",
            "new",
            "thêm",
            "tạo",
            "bổ",
            "sung",
        ],
    ),
    (
        "UNDERSTAND",
        &[
            "understand",
            "explain",
            "why",
            "analyze",
            "inspect",
            "read",
            "locate",
            "find",
            "how",
            "hiểu",
            "giải",
            "thích",
            "tìm",
        ],
    ),
];

/// P18.1: classify the intent from normalized task tokens. Ties resolve in
/// lexicon order (`FIX` before `VERIFY` before `REFACTOR` before `ADD` before
/// `UNDERSTAND`); no match is `Understand`.
pub fn classify_intent(tokens: &[String]) -> TaskIntent {
    let mut best: Option<(usize, TaskIntent)> = None;
    for (name, words) in LEXICON {
        let hits = tokens
            .iter()
            .filter(|token| words.contains(&token.as_str()))
            .count();
        if hits == 0 {
            continue;
        }
        let intent = TaskIntent::parse(name).expect("lexicon names are valid intents");
        if best.is_none_or(|(best_hits, _)| hits > best_hits) {
            best = Some((hits, intent));
        }
    }
    best.map(|(_, intent)| intent).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner::architecture::tokens;

    #[test]
    fn labels_roundtrip() {
        for intent in TaskIntent::ALL {
            assert_eq!(TaskIntent::parse(intent.as_str()), Some(intent));
        }
        assert_eq!(TaskIntent::parse("fix"), None);
    }

    #[test]
    fn classification_is_deterministic_and_language_mixed() {
        assert_eq!(
            classify_intent(&tokens("Fix the broken parser")),
            TaskIntent::Fix
        );
        assert_eq!(classify_intent(&tokens("sửa lỗi parser")), TaskIntent::Fix);
        assert_eq!(classify_intent(&tokens("Add a new tool")), TaskIntent::Add);
        assert_eq!(
            classify_intent(&tokens("Refactor the context port")),
            TaskIntent::Refactor
        );
        assert_eq!(
            classify_intent(&tokens("kiểm tra kết quả")),
            TaskIntent::Verify
        );
        assert_eq!(
            classify_intent(&tokens("Giải thích luồng")),
            TaskIntent::Understand
        );
        assert_eq!(classify_intent(&tokens("")), TaskIntent::Understand);
    }

    #[test]
    fn only_mutating_intents_change_state() {
        assert!(TaskIntent::Fix.mutates());
        assert!(TaskIntent::Add.mutates());
        assert!(TaskIntent::Refactor.mutates());
        assert!(!TaskIntent::Understand.mutates());
        assert!(!TaskIntent::Verify.mutates());
    }
}
