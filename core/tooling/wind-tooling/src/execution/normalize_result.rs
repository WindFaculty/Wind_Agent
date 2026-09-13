//! Result normalization semantics (moved from the tool pipeline at P06):
//! bounded inline data, artifact references and the persistence tags.

use serde_json::{json, Value};
use wind_kernel::ArtifactId;

use crate::domain::{EffectStatus, ExecutionOutcome};

/// Result data is bounded: anything larger stays behind the artifact/summary.
pub const MAX_RESULT_DATA_BYTES: usize = 32 * 1024;

/// Bound normalized output for the inline result; oversized payloads are
/// replaced by a truncation marker that still points at the summary/artifacts.
pub fn bound_output(output: &Value) -> Value {
    let serialized = serde_json::to_string(output).unwrap_or_default();
    if serialized.len() <= MAX_RESULT_DATA_BYTES {
        output.clone()
    } else {
        json!({
            "truncated": true,
            "bytes": serialized.len(),
            "note": "normalized output exceeded the inline result size; see summary and artifact refs",
        })
    }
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
    fn oversized_outputs_are_replaced_by_a_marker() {
        let big = json!({"content": "x".repeat(64 * 1024)});
        let bounded = bound_output(&big);
        assert_eq!(bounded["truncated"], json!(true));
        assert!(bounded["bytes"].as_u64().unwrap() > MAX_RESULT_DATA_BYTES as u64);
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
