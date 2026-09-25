//! P15.1 duplicate-call detection.
//!
//! A duplicate is the same tool with the same canonical arguments in the same
//! context. Raw JSON comparison is not enough: key order and path separators
//! vary between model responses, so arguments are canonicalized first. The
//! window is invalidated by any effectful action, because a read that looked
//! identical before a write is no longer equivalent after it.

use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};

/// Canonical identity of one tool call: tool name plus normalized arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallFingerprint {
    tool_name: String,
    canonical_arguments: String,
}

impl ToolCallFingerprint {
    pub fn new(tool_name: &str, arguments: &Value) -> Self {
        Self {
            tool_name: tool_name.to_string(),
            canonical_arguments: canonical_arguments(arguments),
        }
    }

    /// Build a fingerprint from persisted `arguments_json`. Unparseable
    /// arguments fall back to the raw string; the call is rejected before
    /// execution anyway, so the fingerprint is only used for diagnostics.
    pub fn from_json(tool_name: &str, arguments_json: &str) -> Self {
        match serde_json::from_str::<Value>(arguments_json) {
            Ok(arguments) => Self::new(tool_name, &arguments),
            Err(_) => Self {
                tool_name: tool_name.to_string(),
                canonical_arguments: arguments_json.trim().to_string(),
            },
        }
    }

    pub fn tool_name(&self) -> &str {
        &self.tool_name
    }

    pub fn canonical_arguments(&self) -> &str {
        &self.canonical_arguments
    }
}

/// What was recorded about an executed call so a duplicate can reuse it.
#[derive(Debug, Clone)]
pub struct ExecutedToolCall {
    pub call_id: String,
    pub summary: String,
    pub succeeded: bool,
}

/// Bounded history of executed tool calls from the current turn.
#[derive(Debug)]
pub struct RecentToolCallWindow {
    capacity: usize,
    entries: VecDeque<(ToolCallFingerprint, ExecutedToolCall)>,
}

impl RecentToolCallWindow {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: VecDeque::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The recorded result for a fingerprint still in the window.
    pub fn find(&self, fingerprint: &ToolCallFingerprint) -> Option<&ExecutedToolCall> {
        self.entries
            .iter()
            .find(|(candidate, _)| candidate == fingerprint)
            .map(|(_, executed)| executed)
    }

    pub fn record(&mut self, fingerprint: ToolCallFingerprint, executed: ExecutedToolCall) {
        self.entries
            .retain(|(candidate, _)| candidate != &fingerprint);
        self.entries.push_back((fingerprint, executed));
        while self.entries.len() > self.capacity {
            self.entries.pop_front();
        }
    }

    /// Drop all history: an effectful action changed the relevant context.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Decision for one candidate call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DuplicateVerdict {
    Fresh,
    Suppressed {
        previous_call_id: String,
        previous_summary: String,
    },
}

/// Policy that decides whether a read-only call is a duplicate worth
/// suppressing. Effectful calls never reach this decision; their execution
/// invalidates the window through [`DuplicatePolicy::invalidate`].
#[derive(Debug)]
pub struct DuplicatePolicy {
    enabled: bool,
    window: RecentToolCallWindow,
}

impl DuplicatePolicy {
    pub fn new(enabled: bool, window: usize) -> Self {
        Self {
            enabled,
            window: RecentToolCallWindow::new(window),
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn check(&self, fingerprint: &ToolCallFingerprint) -> DuplicateVerdict {
        if !self.enabled {
            return DuplicateVerdict::Fresh;
        }
        match self.window.find(fingerprint) {
            // A failed call is never treated as a duplicate: a retry may be a
            // legitimate recovery (the failure may have been transient) and
            // re-running it is bounded by the tool budget.
            Some(executed) if executed.succeeded => DuplicateVerdict::Suppressed {
                previous_call_id: executed.call_id.clone(),
                previous_summary: executed.summary.clone(),
            },
            Some(_) | None => DuplicateVerdict::Fresh,
        }
    }

    pub fn record_executed(
        &mut self,
        fingerprint: ToolCallFingerprint,
        call_id: &str,
        summary: &str,
        succeeded: bool,
    ) {
        self.window.record(
            fingerprint,
            ExecutedToolCall {
                call_id: call_id.to_string(),
                summary: summary.to_string(),
                succeeded,
            },
        );
    }

    /// An effectful action changed the context; cached read results no longer
    /// apply.
    pub fn invalidate(&mut self) {
        self.window.clear();
    }
}

/// Deterministic JSON canonicalization: object keys sorted, path-valued
/// strings normalized (separator and `./`/trailing-slash shape).
fn canonical_arguments(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, None, &mut out);
    out
}

fn write_canonical(value: &Value, key: Option<&str>, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
        Value::Number(value) => out.push_str(&value.to_string()),
        Value::String(value) => {
            let normalized: String = match key {
                Some(key) if is_path_key(key) => normalize_path(value),
                _ => value.clone(),
            };
            out.push_str(&serde_json::to_string(&normalized).unwrap_or_else(|_| "\"\"".into()));
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical(item, key, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            let sorted: BTreeMap<&String, &Value> = map.iter().collect();
            for (index, (key, item)) in sorted.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).unwrap_or_else(|_| "\"\"".into()));
                out.push(':');
                write_canonical(item, Some(key), out);
            }
            out.push('}');
        }
    }
}

fn is_path_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "path" | "file" | "file_path" | "filepath"
    )
}

fn normalize_path(path: &str) -> String {
    let mut normalized = path.replace('\\', "/");
    while normalized.contains("//") {
        normalized = normalized.replace("//", "/");
    }
    while normalized.len() > 1 && normalized.ends_with('/') {
        normalized.pop();
    }
    if let Some(stripped) = normalized.strip_prefix("./") {
        normalized = stripped.to_string();
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_arguments_ignore_key_order_and_path_shape() {
        let left =
            ToolCallFingerprint::new("read_file", &json!({"path": ".\\src\\lib.rs", "offset": 1}));
        let right =
            ToolCallFingerprint::new("read_file", &json!({"offset": 1, "path": "src/lib.rs/"}));
        assert_eq!(left, right);
    }

    #[test]
    fn different_arguments_are_different_fingerprints() {
        let left = ToolCallFingerprint::new("read_file", &json!({"path": "a.rs"}));
        let right = ToolCallFingerprint::new("read_file", &json!({"path": "b.rs"}));
        assert_ne!(left, right);
    }

    #[test]
    fn content_strings_are_not_path_normalized() {
        let left = ToolCallFingerprint::new("write_file", &json!({"content": "a\\b"}));
        let right = ToolCallFingerprint::new("write_file", &json!({"content": "a/b"}));
        assert_ne!(left, right);
    }

    #[test]
    fn window_suppresses_only_known_calls_and_invalidates() {
        let mut policy = DuplicatePolicy::new(true, 4);
        let fingerprint = ToolCallFingerprint::new("read_file", &json!({"path": "a.rs"}));
        assert_eq!(policy.check(&fingerprint), DuplicateVerdict::Fresh);
        policy.record_executed(fingerprint.clone(), "call_1", "read ok", true);
        match policy.check(&fingerprint) {
            DuplicateVerdict::Suppressed {
                previous_call_id, ..
            } => assert_eq!(previous_call_id, "call_1"),
            other => panic!("expected suppression, got {other:?}"),
        }
        policy.invalidate();
        assert_eq!(policy.check(&fingerprint), DuplicateVerdict::Fresh);
    }

    #[test]
    fn failed_calls_are_retried_not_suppressed() {
        let mut policy = DuplicatePolicy::new(true, 4);
        let fingerprint = ToolCallFingerprint::new("read_file", &json!({"path": "a.rs"}));
        policy.record_executed(fingerprint.clone(), "call_1", "not found", false);
        assert_eq!(
            policy.check(&fingerprint),
            DuplicateVerdict::Fresh,
            "a failed call may be a transient failure and must be retryable"
        );
    }

    #[test]
    fn disabled_policy_never_suppresses() {
        let mut policy = DuplicatePolicy::new(false, 4);
        let fingerprint = ToolCallFingerprint::new("read_file", &json!({"path": "a.rs"}));
        policy.record_executed(fingerprint.clone(), "call_1", "read ok", true);
        assert_eq!(policy.check(&fingerprint), DuplicateVerdict::Fresh);
    }
}
