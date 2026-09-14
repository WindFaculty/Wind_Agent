//! P19.5 deterministic compaction, in the fixed order:
//!
//! ```text
//! remove duplicated evidence
//!     -> collapse repeated tool observations
//!     -> compact resolved history
//!     -> preserve active decisions
//!     -> preserve failing verification
//!     -> preserve current source evidence
//! ```
//!
//! No LLM summary participates: every pass is a pure function of the input.
//! The tool-exchange atomicity invariant (P16.3) is preserved — compaction
//! only removes whole [`ContextUnit`]s.

use super::candidate::PackCandidate;
use super::PackSectionKind;
use crate::history::ContextUnit;
use std::collections::BTreeSet;

/// Compact pack candidates:
/// 1. drop duplicate subjects inside a section (strongest candidate wins,
///    mandatory candidates always win);
/// 2. drop duplicate evidence identities inside the content sections (the
///    `Evidence` section stays as the provenance index and dedupes on its
///    own);
/// 3. mandatory candidates are never dropped by a duplicate.
pub fn compact_candidates(candidates: Vec<PackCandidate>) -> Vec<PackCandidate> {
    let mut sorted = candidates;
    sorted.sort_by(|a, b| {
        b.mandatory
            .cmp(&a.mandatory)
            .then_with(|| b.score.total_cmp(&a.score))
            .then_with(|| a.section.order().cmp(&b.section.order()))
            .then_with(|| a.entry.text.cmp(&b.entry.text))
    });

    let mut selected = Vec::new();
    let mut seen_subjects: BTreeSet<(u8, super::CandidateSubject)> = BTreeSet::new();
    let mut seen_content_identity: BTreeSet<String> = BTreeSet::new();
    let mut seen_index_identity: BTreeSet<String> = BTreeSet::new();
    for candidate in sorted {
        let subject_key = (candidate.section.order() as u8, candidate.subject.clone());
        if !seen_subjects.insert(subject_key) {
            continue;
        }
        if let Some(identity) = &candidate.identity {
            if candidate.section == PackSectionKind::Evidence {
                if !seen_index_identity.insert(identity.clone()) {
                    continue;
                }
            } else if !seen_content_identity.insert(identity.clone()) {
                continue;
            }
        }
        selected.push(candidate);
    }
    selected
}

/// Compact resolved history units:
/// * identical tool exchanges collapse to their first occurrence;
/// * identical consecutive runtime observations / summaries collapse to one;
/// * empty user/assistant turns disappear;
/// * a tool exchange is never split from its result (units are atomic).
pub fn compact_units(units: Vec<ContextUnit>) -> Vec<ContextUnit> {
    let mut compacted: Vec<ContextUnit> = Vec::new();
    let mut seen_exchanges: BTreeSet<String> = BTreeSet::new();
    for unit in units {
        match &unit {
            ContextUnit::UserTurn { blocks } | ContextUnit::AssistantTurn { blocks } => {
                if blocks.is_empty() {
                    continue;
                }
                compacted.push(unit);
            }
            ContextUnit::ToolExchange(exchange) => {
                let signature = format!(
                    "{}|{}|{}",
                    exchange.call().tool_name,
                    exchange.call().arguments,
                    exchange.result().content
                );
                if seen_exchanges.insert(signature) {
                    compacted.push(unit);
                }
            }
            ContextUnit::RuntimeObservation { observation } => {
                let duplicate = matches!(
                    compacted.last(),
                    Some(ContextUnit::RuntimeObservation { observation: previous })
                        if previous == observation
                );
                if !duplicate {
                    compacted.push(unit);
                }
            }
            ContextUnit::VerificationObservation { observation } => {
                let duplicate = matches!(
                    compacted.last(),
                    Some(ContextUnit::VerificationObservation { observation: previous })
                        if previous == observation
                );
                if !duplicate {
                    compacted.push(unit);
                }
            }
            ContextUnit::Summary { text } => {
                let duplicate = matches!(
                    compacted.last(),
                    Some(ContextUnit::Summary { text: previous }) if previous == text
                );
                if !duplicate {
                    compacted.push(unit);
                }
            }
        }
    }
    compacted
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{ToolCallUnit, ToolExchange, ToolResultUnit};
    use wind_model::domain::ContentBlock;

    fn exchange(id: &str, content: &str) -> ContextUnit {
        ContextUnit::ToolExchange(
            ToolExchange::pair(
                ToolCallUnit {
                    tool_call_id: id.to_string(),
                    tool_name: "read_file".to_string(),
                    arguments: serde_json::json!({"path": "a.rs"}),
                },
                ToolResultUnit {
                    tool_call_id: id.to_string(),
                    content: content.to_string(),
                },
            )
            .unwrap(),
        )
    }

    #[test]
    fn identical_tool_exchanges_collapse_but_never_split() {
        let units = vec![
            exchange("call_1", "fn main()"),
            ContextUnit::UserTurn {
                blocks: vec![ContentBlock::Text {
                    text: "continue".to_string(),
                }],
            },
            exchange("call_2", "fn main()"),
        ];
        let compacted = compact_units(units);
        assert_eq!(compacted.len(), 2);
        assert!(compacted[0].is_tool_exchange());
        assert_eq!(
            compacted[0].to_messages().len(),
            2,
            "call + result stay paired"
        );
        assert!(!compacted[1].is_tool_exchange());
    }

    #[test]
    fn a_different_result_is_not_a_duplicate() {
        let compacted = compact_units(vec![exchange("call_1", "a"), exchange("call_2", "b")]);
        assert_eq!(compacted.len(), 2);
    }

    #[test]
    fn empty_turns_disappear() {
        let compacted = compact_units(vec![
            ContextUnit::AssistantTurn { blocks: vec![] },
            ContextUnit::UserTurn { blocks: vec![] },
        ]);
        assert!(compacted.is_empty());
    }
}
