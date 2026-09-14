//! P15.4 tool economy: a compact runtime digest of what the turn already did.
//!
//! The digest is appended to the model context (as a trusted runtime message)
//! only when it changed, so the model can avoid re-reading files it already
//! read and re-checking a verification it already ran. It is deliberately
//! small: bounded file entries plus the last deterministic verification.

use serde_json::Value;
use std::collections::VecDeque;

/// Tracks the file/verification state of one coding run.
#[derive(Debug)]
pub struct ToolEconomy {
    enabled: bool,
    limit: usize,
    /// Latest action per file, most recent last.
    files: VecDeque<(String, String)>,
    last_verification: Option<String>,
    dirty: bool,
}

impl ToolEconomy {
    pub fn new(enabled: bool, limit: usize) -> Self {
        Self {
            enabled,
            limit: limit.max(1),
            files: VecDeque::new(),
            last_verification: None,
            dirty: false,
        }
    }

    /// Record one executed tool call. Only path-bearing calls contribute; a
    /// later action replaces the earlier state of the same file.
    pub fn observe_tool_call(&mut self, tool_name: &str, arguments: &Value, succeeded: bool) {
        if !self.enabled {
            return;
        }
        let Some(path) = file_path_argument(arguments) else {
            return;
        };
        let action = match tool_name {
            "read_file" | "search_files" | "list_files" => "read",
            "write_file" => "written",
            "edit_file" | "apply_patch" => "edited",
            other => other,
        };
        let state = format!("{action} {}", if succeeded { "ok" } else { "failed" });
        self.files.retain(|(known, _)| known != &path);
        self.files.push_back((path, state));
        while self.files.len() > self.limit {
            self.files.pop_front();
        }
        self.dirty = true;
    }

    /// Record the outcome of a deterministic verification run.
    pub fn observe_verification(&mut self, passed: bool, verification_id: &str) {
        if !self.enabled {
            return;
        }
        let outcome = if passed { "passed" } else { "failed" };
        self.last_verification = Some(format!("{outcome} ({verification_id})"));
        self.dirty = true;
    }

    /// The runtime digest, or `None` when nothing changed since the last call.
    #[must_use]
    pub fn take_digest(&mut self) -> Option<String> {
        if !self.enabled || !self.dirty {
            return None;
        }
        self.dirty = false;
        let mut lines = Vec::new();
        if !self.files.is_empty() {
            let files = self
                .files
                .iter()
                .map(|(path, state)| format!("{path} ({state})"))
                .collect::<Vec<_>>()
                .join(", ");
            lines.push(format!("files: {files}"));
        }
        if let Some(verification) = &self.last_verification {
            lines.push(format!("last verification: {verification}"));
        }
        if lines.is_empty() {
            return None;
        }
        Some(format!(
            "Runtime tool state for this turn (reuse it; do not repeat completed reads or checks):\n- {}",
            lines.join("\n- ")
        ))
    }
}

/// The `path`-like argument of a tool call, normalized for display.
fn file_path_argument(arguments: &Value) -> Option<String> {
    let object = arguments.as_object()?;
    for key in ["path", "file", "file_path", "filepath"] {
        if let Some(Value::String(path)) = object.get(key) {
            if !path.trim().is_empty() {
                return Some(path.replace('\\', "/"));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn digest_is_emitted_only_when_state_changed() {
        let mut economy = ToolEconomy::new(true, 4);
        assert!(economy.take_digest().is_none());
        economy.observe_tool_call("read_file", &json!({"path": "a.rs"}), true);
        let digest = economy.take_digest().expect("first change emits");
        assert!(digest.contains("a.rs (read ok)"));
        assert!(economy.take_digest().is_none(), "unchanged state is silent");
    }

    #[test]
    fn latest_action_per_file_wins() {
        let mut economy = ToolEconomy::new(true, 4);
        economy.observe_tool_call("read_file", &json!({"path": "a.rs"}), true);
        economy.observe_tool_call("write_file", &json!({"path": "a.rs"}), true);
        let digest = economy.take_digest().unwrap();
        assert!(digest.contains("a.rs (written ok)"));
        assert!(!digest.contains("read ok"));
    }

    #[test]
    fn verification_line_is_included_once() {
        let mut economy = ToolEconomy::new(true, 4);
        economy.observe_verification(false, "ver_1");
        let digest = economy.take_digest().unwrap();
        assert!(digest.contains("last verification: failed (ver_1)"));
    }

    #[test]
    fn disabled_economy_never_emits() {
        let mut economy = ToolEconomy::new(false, 4);
        economy.observe_tool_call("read_file", &json!({"path": "a.rs"}), true);
        assert!(economy.take_digest().is_none());
    }
}
