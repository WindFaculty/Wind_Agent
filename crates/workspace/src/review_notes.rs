//! Review-note anchors on a diff side (TASK-ORCH-018).
//!
//! A note anchors a line range with the verbatim anchored line plus up to
//! [`ANCHOR_CONTEXT_LINES`] lines of context on each side. [`relocate_anchor`]
//! follows the anchored line when the diff shifts (for example when lines are
//! inserted above) and marks the note `outdated` without dropping it when the
//! anchored line is gone or cannot be resolved unambiguously.

use windagent_workspace_api::ReviewNoteAnchor;

/// Number of context lines stored before the start and after the end line.
pub const ANCHOR_CONTEXT_LINES: usize = 3;

/// Resolved position of a note anchor on the current file lines (1-based).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnchorPosition {
    pub start_line: u64,
    pub end_line: u64,
    pub outdated: bool,
}

/// Builds an anchor for the 1-based inclusive range `start_line..=end_line`.
/// Out-of-range positions yield an empty `line_text` and empty context.
#[must_use]
pub fn make_anchor(lines: &[&str], start_line: u64, end_line: u64) -> ReviewNoteAnchor {
    let start = start_line.saturating_sub(1) as usize;
    let end = end_line.saturating_sub(1) as usize;
    let line_text = lines.get(start).copied().unwrap_or("").to_string();
    let context_before = if start == 0 || start > lines.len() {
        Vec::new()
    } else {
        let from = start.saturating_sub(ANCHOR_CONTEXT_LINES);
        lines[from..start]
            .iter()
            .map(|line| (*line).to_string())
            .collect()
    };
    let after = end.saturating_add(1);
    let context_after = if after >= lines.len() {
        Vec::new()
    } else {
        let to = after.saturating_add(ANCHOR_CONTEXT_LINES).min(lines.len());
        lines[after..to]
            .iter()
            .map(|line| (*line).to_string())
            .collect()
    };
    ReviewNoteAnchor {
        line_text,
        context_before,
        context_after,
        outdated: false,
    }
}

/// Relocates `anchor` in `lines` (current side of the diff). Returns the
/// resolved range and `outdated = true` (with the original range) when the
/// anchored line no longer exists or is ambiguous.
#[must_use]
pub fn relocate_anchor(
    anchor: &ReviewNoteAnchor,
    start_line: u64,
    end_line: u64,
    lines: &[&str],
) -> AnchorPosition {
    let original = AnchorPosition {
        start_line,
        end_line,
        outdated: true,
    };
    let span = end_line.saturating_sub(start_line) as usize;
    let old_start = start_line.saturating_sub(1) as usize;
    let full_before = anchor.context_before.len();
    let full_after = anchor.context_after.len();

    // Fast path: the anchored line and its full context still sit where they
    // were. Without any context, only a unique anchored line may use it.
    let has_context = full_before > 0 || full_after > 0;
    if let Some((before, after)) = context_match(anchor, old_start, span, lines)
        && before == full_before
        && after == full_after
        && (has_context
            || lines
                .iter()
                .filter(|line| **line == anchor.line_text)
                .count()
                == 1)
    {
        return AnchorPosition {
            start_line,
            end_line,
            outdated: false,
        };
    }

    let mut candidates: Vec<(usize, usize)> = Vec::new();
    for index in 0..lines.len() {
        if let Some((before, after)) = context_match(anchor, index, span, lines) {
            candidates.push((index, before + after));
        }
    }
    if candidates.is_empty() {
        return original;
    }
    let max_score = candidates
        .iter()
        .map(|(_, score)| *score)
        .max()
        .unwrap_or(0);
    let best: Vec<usize> = candidates
        .into_iter()
        .filter(|(_, score)| *score == max_score)
        .map(|(index, _)| index)
        .collect();
    let chosen = if best.len() == 1 {
        best[0]
    } else if max_score == 0 {
        // Duplicate anchored lines with no context evidence to tell them
        // apart: keep the note but do not guess a new position.
        return original;
    } else {
        // Partial context evidence ties: pick the occurrence nearest to the
        // original line (earlier occurrence wins an exact tie).
        best.into_iter()
            .min_by_key(|index| (index.abs_diff(old_start), *index))
            .unwrap_or(old_start)
    };
    AnchorPosition {
        start_line: chosen as u64 + 1,
        end_line: chosen as u64 + 1 + span as u64,
        outdated: false,
    }
}

/// Returns `Some((before_matches, after_matches))` when `lines[start]` equals
/// the anchored line and the range fits; context is compared outwards from the
/// anchored range and stops at the first mismatch.
fn context_match(
    anchor: &ReviewNoteAnchor,
    start: usize,
    span: usize,
    lines: &[&str],
) -> Option<(usize, usize)> {
    if start + span >= lines.len() || lines.get(start).copied() != Some(anchor.line_text.as_str()) {
        return None;
    }
    let mut before = 0;
    for offset in 0..anchor.context_before.len() {
        let Some(expected) = anchor
            .context_before
            .get(anchor.context_before.len() - 1 - offset)
        else {
            break;
        };
        let Some(index) = start.checked_sub(offset + 1) else {
            break;
        };
        if lines.get(index).copied() == Some(expected.as_str()) {
            before += 1;
        } else {
            break;
        }
    }
    let mut after = 0;
    for offset in 0..anchor.context_after.len() {
        let Some(expected) = anchor.context_after.get(offset) else {
            break;
        };
        let index = start + span + 1 + offset;
        if lines.get(index).copied() == Some(expected.as_str()) {
            after += 1;
        } else {
            break;
        }
    }
    Some((before, after))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<&str> {
        text.lines().collect()
    }

    #[test]
    fn make_anchor_captures_line_and_bounded_context() {
        let text = lines("a\nb\nc\nd\ne\nf\ng\nh\ni\n");
        let anchor = make_anchor(&text, 5, 5);
        assert_eq!(anchor.line_text, "e");
        assert_eq!(anchor.context_before, vec!["b", "c", "d"]);
        assert_eq!(anchor.context_after, vec!["f", "g", "h"]);
        assert!(!anchor.outdated);

        let first = make_anchor(&text, 1, 1);
        assert_eq!(first.line_text, "a");
        assert!(first.context_before.is_empty());
        assert_eq!(first.context_after, vec!["b", "c", "d"]);
    }

    #[test]
    fn relocate_keeps_position_when_unchanged() {
        let text = lines("one\ntwo\nthree\nfour\nfive\n");
        let anchor = make_anchor(&text, 3, 3);
        let moved = relocate_anchor(&anchor, 3, 3, &text);
        assert_eq!(
            moved,
            AnchorPosition {
                start_line: 3,
                end_line: 3,
                outdated: false
            }
        );
    }

    #[test]
    fn relocate_shifts_when_lines_are_inserted_above() {
        let before = lines("one\ntwo\nthree\nfour\nfive\n");
        let anchor = make_anchor(&before, 3, 3);
        let after = lines("x\ny\none\ntwo\nthree\nfour\nfive\n");
        let moved = relocate_anchor(&anchor, 3, 3, &after);
        assert_eq!(
            moved,
            AnchorPosition {
                start_line: 5,
                end_line: 5,
                outdated: false
            }
        );
    }

    #[test]
    fn relocate_shifts_a_range_and_marks_outdated_when_line_is_deleted() {
        let before = lines("one\ntwo\nthree\nfour\nfive\nsix\n");
        let anchor = make_anchor(&before, 3, 4);
        let shifted = lines("zero\none\ntwo\nthree\nfour\nfive\nsix\n");
        assert_eq!(
            relocate_anchor(&anchor, 3, 4, &shifted),
            AnchorPosition {
                start_line: 4,
                end_line: 5,
                outdated: false
            }
        );

        let deleted = lines("one\ntwo\nfour\nfive\nsix\n");
        assert_eq!(
            relocate_anchor(&anchor, 3, 4, &deleted),
            AnchorPosition {
                start_line: 3,
                end_line: 4,
                outdated: true
            }
        );
    }

    #[test]
    fn relocate_uses_context_to_disambiguate_duplicate_lines() {
        let before = lines("alpha\n}\nbeta\n}\ngamma\n");
        let anchor = make_anchor(&before, 4, 4);
        assert_eq!(anchor.line_text, "}");
        assert_eq!(anchor.context_before, vec!["alpha", "}", "beta"]);
        let after = lines("start\nalpha\n}\nbeta\n}\ngamma\n");
        assert_eq!(
            relocate_anchor(&anchor, 4, 4, &after),
            AnchorPosition {
                start_line: 5,
                end_line: 5,
                outdated: false
            }
        );
    }

    #[test]
    fn relocate_marks_ambiguous_duplicates_outdated_without_context_evidence() {
        let anchor = ReviewNoteAnchor {
            line_text: "}".to_string(),
            context_before: Vec::new(),
            context_after: Vec::new(),
            outdated: false,
        };
        let lines = lines("}\n}\n");
        assert_eq!(
            relocate_anchor(&anchor, 1, 1, &lines),
            AnchorPosition {
                start_line: 1,
                end_line: 1,
                outdated: true
            }
        );
    }
}
