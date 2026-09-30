//! Result normalization semantics (moved from the tool pipeline at P06):
//! bounded inline data, artifact references and the persistence tags.

use serde_json::{json, Value};
use wind_kernel::ArtifactId;

use crate::domain::{EffectStatus, ExecutionOutcome};

/// Result data is bounded: anything larger stays behind the artifact/summary.
pub const MAX_RESULT_DATA_BYTES: usize = 32 * 1024;

/// Headroom inside [`MAX_RESULT_DATA_BYTES`] for the wrapper and its numbers.
///
/// The head and tail are emitted as JSON strings, and JSON escaping can inflate
/// a slice (`"` and `\` double, control characters become `\u00XX`), so the
/// budgets are measured in *escaped* bytes. This constant is the slack for the
/// fixed keys, the note and the digit count; it is not a tuning knob, it is the
/// guarantee that `head + tail` plus the wrapper cannot reach the cap.
const TRUNCATION_OVERHEAD_BYTES: usize = 512;

/// Longest prefix of `text` whose JSON-escaped form fits `budget` bytes.
///
/// Bounded on **escaped** length rather than raw length, and cut on a char
/// boundary: slicing a UTF-8 string at a byte index that is not a boundary is a
/// panic, and tool output is UTF-8 by assumption rather than by construction.
fn take_escaped_prefix(text: &str, budget: usize) -> &str {
    let mut used = 0usize;
    for (index, ch) in text.char_indices() {
        let cost = escaped_len(ch);
        if used + cost > budget {
            return &text[..index];
        }
        used += cost;
    }
    text
}

/// Longest suffix of `text` whose JSON-escaped form fits `budget` bytes, cut on
/// a char boundary.
fn take_escaped_suffix(text: &str, budget: usize) -> &str {
    let mut used = 0usize;
    for (index, ch) in text.char_indices().rev() {
        let cost = escaped_len(ch);
        if used + cost > budget {
            return &text[index + ch.len_utf8()..];
        }
        used += cost;
    }
    text
}

/// Bytes `ch` occupies inside a JSON string literal.
fn escaped_len(ch: char) -> usize {
    match ch {
        '"' | '\\' => 2,
        '\n' => 2,
        '\r' | '\t' => 2,
        '\u{08}' | '\u{0c}' => 2,
        ch if (ch as u32) < 0x20 => 6, // \u00XX
        ch => ch.len_utf8(),
    }
}

/// Bound normalized output for the inline result.
///
/// Oversized payloads keep **both ends**: the head and the tail of the
/// serialized output, each with half the budget, and a marker naming how much
/// was dropped.
///
/// **Why not replace the whole thing.** This used to swap the payload for a
/// four-key marker, so a result over 32 KiB reached the model with nothing of
/// itself left -- including the head, which is where a tool's error message,
/// usage line and first failure live. That is a correctness bug, not a
/// compactness trade: the model could not see the failure it was being asked to
/// diagnose, and had no way to know what it had lost. The full payload stays
/// reachable through `summary` and `artifact_refs`; this only governs what is
/// inline.
pub fn bound_output(output: &Value) -> Value {
    let serialized = serde_json::to_string(output).unwrap_or_default();
    if serialized.len() <= MAX_RESULT_DATA_BYTES {
        return output.clone();
    }
    // Split the budget, not the string: `half` is what each side may occupy
    // once escaped. The two sides are taken independently because escaping is
    // not uniform across the payload.
    let half = (MAX_RESULT_DATA_BYTES.saturating_sub(TRUNCATION_OVERHEAD_BYTES)) / 2;
    let head = take_escaped_prefix(&serialized, half);
    let tail = take_escaped_suffix(&serialized, half);
    let omitted = serialized
        .len()
        .saturating_sub(head.len())
        .saturating_sub(tail.len());
    json!({
        "truncated": true,
        "bytes": serialized.len(),
        "omitted_bytes": omitted,
        "head": head,
        "tail": tail,
        "note": "normalized output exceeded the inline result size; head and tail are kept, \
                 the middle is omitted. See summary and artifact refs for the full payload.",
    })
}

/// Collect artifact ids referenced anywhere in the normalized output.
pub fn collect_artifact_refs(output: &Value) -> Vec<ArtifactId> {
    let mut refs = Vec::new();
    collect_refs(output, &mut refs);
    refs
}

fn collect_refs(value: &Value, refs: &mut Vec<ArtifactId>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                if (key.ends_with("artifact_id") || key.ends_with("_artifact")) && child.is_string()
                {
                    if let Ok(id) = ArtifactId::new(child.as_str().unwrap_or_default().to_string())
                    {
                        refs.push(id);
                        continue;
                    }
                }
                collect_refs(child, refs);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_refs(item, refs);
            }
        }
        _ => {}
    }
}

/// Durable tag for the execution outcome column.
pub fn execution_tag(outcome: ExecutionOutcome) -> &'static str {
    match outcome {
        ExecutionOutcome::Succeeded => "SUCCEEDED",
        ExecutionOutcome::Failed => "FAILED",
        ExecutionOutcome::Timeout => "TIMEOUT",
        ExecutionOutcome::Cancelled => "CANCELLED",
    }
}

/// Durable tag for the effect status column.
pub fn effect_tag(effect: EffectStatus) -> &'static str {
    match effect {
        EffectStatus::Committed => "COMMITTED",
        EffectStatus::NotApplied => "NOT_APPLIED",
        EffectStatus::Unknown => "UNKNOWN",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn small_outputs_stay_inline() {
        let value = json!({"content": "hello"});
        assert_eq!(bound_output(&value), value);
    }

    #[test]
    fn oversized_outputs_keep_both_ends() {
        // The regression P1.3 names: the old behaviour replaced the payload
        // with a marker, so a 64 KiB result reached the model as four keys and
        // no content. These are the two ends the gate asks for.
        let big = json!({
            "content": format!("HEAD-MARKER{}TAIL-MARKER", "x".repeat(64 * 1024)),
        });
        let bounded = bound_output(&big);
        assert_eq!(bounded["truncated"], json!(true));
        assert!(bounded["bytes"].as_u64().unwrap() > MAX_RESULT_DATA_BYTES as u64);

        let head = bounded["head"].as_str().expect("head is a string");
        let tail = bounded["tail"].as_str().expect("tail is a string");
        assert!(
            head.starts_with("{\"content\":\"HEAD-MARKER"),
            "the head must be the beginning of the payload, got: {}",
            &head[..head.len().min(80)]
        );
        assert!(
            tail.ends_with("TAIL-MARKER\"}"),
            "the tail must be the end of the payload, got: {}",
            &tail[tail.len().saturating_sub(40)..]
        );
        assert!(bounded["omitted_bytes"].as_u64().unwrap() > 0);
    }

    #[test]
    fn bounded_output_stays_under_the_cap() {
        let big = json!({"content": "x".repeat(64 * 1024)});
        let bounded = bound_output(&big);
        assert!(
            serde_json::to_string(&bounded).unwrap().len() <= MAX_RESULT_DATA_BYTES,
            "the cap is the contract, not an estimate"
        );
    }

    /// Worst case for the budget: every character expands to six bytes when
    /// escaped, so a raw-length accounting would overshoot the cap six-fold.
    #[test]
    fn escape_heavy_content_does_not_blow_the_cap() {
        let big = json!({"content": "\u{1}".repeat(64 * 1024)});
        let bounded = bound_output(&big);
        assert!(serde_json::to_string(&bounded).unwrap().len() <= MAX_RESULT_DATA_BYTES);
    }

    /// Tool output is UTF-8 by assumption. Cutting a multibyte payload at an
    /// arbitrary byte index is a panic, so the cuts are on char boundaries.
    #[test]
    fn multibyte_content_is_cut_on_a_char_boundary() {
        let big = json!({"content": "🦀🌊".repeat(32 * 1024)});
        let bounded = bound_output(&big);
        // Reaches here without panicking, and the result is still a valid value.
        assert_eq!(bounded["truncated"], json!(true));
        let head = bounded["head"].as_str().unwrap();
        let tail = bounded["tail"].as_str().unwrap();
        assert!(head.chars().all(|c| c != '\u{fffd}'));
        assert!(tail.chars().all(|c| c != '\u{fffd}'));
    }

    #[test]
    fn escaped_budgets_split_evenly() {
        let text = "x".repeat(200);
        assert_eq!(take_escaped_prefix(&text, 10).len(), 10);
        assert_eq!(take_escaped_suffix(&text, 10).len(), 10);
        // A quote costs two escaped bytes, so 5 of them fit a budget of 10.
        assert_eq!(take_escaped_prefix(&"\"\"\"\"\"\"", 10).len(), 5);
        assert_eq!(take_escaped_prefix(&"\"\"\"\"\"\"", 11).len(), 5);
    }

    #[test]
    fn artifact_refs_are_collected_recursively() {
        let value = json!({
            "artifact_id": "art_1",
            "nested": {"stdout_artifact": "art_2"},
            "items": [{"other_artifact": "art_3"}],
        });
        let refs = collect_artifact_refs(&value);
        assert_eq!(refs.len(), 3);
    }

    #[test]
    fn tags_are_stable() {
        assert_eq!(execution_tag(ExecutionOutcome::Succeeded), "SUCCEEDED");
        assert_eq!(execution_tag(ExecutionOutcome::Cancelled), "CANCELLED");
        assert_eq!(effect_tag(EffectStatus::NotApplied), "NOT_APPLIED");
        assert_eq!(effect_tag(EffectStatus::Unknown), "UNKNOWN");
    }
}
