//! P15.4 tool economy: a compact runtime digest of what the turn already did.
//!
//! The digest is appended to the model context (as a trusted runtime message)
//! only when it changed, so the model can avoid re-reading files it already
//! read and re-checking a verification it already ran. It is deliberately
//! small: bounded file entries plus the last deterministic verification.
//!
//! P16.6: the same state is also exposed as structured runtime observations
//! that feed the task-scoped working set. The legacy digest rendering is kept
//! unchanged for P15 behavior parity; P19 cuts the prompt injection over to
//! the working set.

use crate::ports::context_port::{ContextObservation, ContextWorkingSet};
use serde_json::Value;
use std::collections::VecDeque;

/// One observed file action. The latest action per file replaces the earlier
/// state.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileEntry {
    path: String,
    action: String,
    succeeded: bool,
    mutating: bool,
}

impl FileEntry {
    fn state(&self) -> String {
        format!(
            "{} {}",
            self.action,
            if self.succeeded { "ok" } else { "failed" }
        )
    }
}

/// The last deterministic verification outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
struct VerificationEntry {
    verified_id: String,
    passed: bool,
}

impl VerificationEntry {
    fn state(&self) -> String {
        format!(
            "{} ({})",
            if self.passed { "passed" } else { "failed" },
            self.verified_id
        )
    }
}

/// Tracks the file/verification state of one coding run.
#[derive(Debug)]
pub struct ToolEconomy {
    enabled: bool,
    limit: usize,
    /// Latest action per file, most recent last.
    files: VecDeque<FileEntry>,
    last_verification: Option<VerificationEntry>,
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
        let (action, mutating) = match tool_name {
            "read_file" | "search_files" | "list_files" => ("read", false),
            "write_file" => ("written", true),
            "edit_file" | "apply_patch" => ("edited", true),
            other => (other, false),
        };
        let entry = FileEntry {
            path,
            action: action.to_string(),
            succeeded,
            mutating,
        };
        self.files.retain(|known| known.path != entry.path);
        self.files.push_back(entry);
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
        self.last_verification = Some(VerificationEntry {
            verified_id: verification_id.to_string(),
            passed,
        });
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
                .map(|entry| format!("{} ({})", entry.path, entry.state()))
                .collect::<Vec<_>>()
                .join(", ");
            lines.push(format!("files: {files}"));
        }
        if let Some(verification) = &self.last_verification {
            lines.push(format!("last verification: {}", verification.state()));
        }
        if lines.is_empty() {
            return None;
        }
        Some(format!(
            "Runtime tool state for this turn (reuse it; do not repeat completed reads or checks):\n- {}",
            lines.join("\n- ")
        ))
    }

    /// P16.6: the structured observations behind the digest, oldest first.
    /// They feed the task-scoped working set; the legacy digest string is
    /// still rendered for P15 behavior parity.
    pub fn observations(&self) -> Vec<ContextObservation> {
        let mut observations: Vec<ContextObservation> = self
            .files
            .iter()
            .map(|entry| ContextObservation {
                path: Some(entry.path.clone()),
                detail: entry.state(),
                succeeded: entry.succeeded,
                mutating: entry.mutating,
            })
            .collect();
        if let Some(verification) = &self.last_verification {
            observations.push(ContextObservation {
                path: None,
                detail: format!("verification {}", verification.state()),
                succeeded: verification.passed,
                mutating: false,
            });
        }
        observations
    }

    /// P16.6: the task-scoped working set accumulated by this run. The task
    /// identity is assigned by the turn, not here; `effect_revision` comes
    /// from the loop's counter so it matches the verification-cache revision.
    pub fn working_set(&self, effect_revision: u64) -> ContextWorkingSet {
        ContextWorkingSet {
            task: None,
            active_files: self.files.iter().map(|entry| entry.path.clone()).collect(),
            active_symbols: Vec::new(),
            changed_files: self
                .files
                .iter()
                .filter(|entry| entry.mutating)
                .map(|entry| entry.path.clone())
                .collect(),
            observations: self.observations(),
            failed_verifications: self
                .last_verification
                .iter()
                .filter(|verification| !verification.passed)
                .map(|verification| verification.verified_id.clone())
                .collect(),
            resolved_questions: Vec::new(),
            unresolved_questions: Vec::new(),
            hypotheses: Vec::new(),
            effect_revision,
        }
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

    #[test]
    fn structured_observations_feed_the_working_set() {
        let mut economy = ToolEconomy::new(true, 4);
        economy.observe_tool_call("read_file", &json!({"path": "a.rs"}), true);
        economy.observe_tool_call("edit_file", &json!({"path": "b.rs"}), true);
        economy.observe_verification(false, "ver_7");

        let working_set = economy.working_set(3);
        assert_eq!(working_set.active_files, vec!["a.rs", "b.rs"]);
        assert_eq!(working_set.changed_files, vec!["b.rs"]);
        assert_eq!(working_set.effect_revision, 3);
        assert_eq!(working_set.failed_verifications, vec!["ver_7"]);
        assert_eq!(working_set.observations.len(), 3);
        assert!(!working_set.observations[0].mutating);
        assert!(working_set.observations[1].mutating);
        assert!(!working_set.observations[2].succeeded);
    }
}
