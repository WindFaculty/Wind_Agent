//! P19.4 working-set tracking: the structured runtime state of one coding run.
//!
//! Tool execution → structured observation → working set → context pack. This
//! tracker replaces the P15 `ToolEconomy`: the digest string and its direct
//! prompt injection are gone, and the same state now reaches the model only
//! through the context port and the P19 Context Pack.
//!
//! The tracker records the latest action per file (most recent wins), the
//! content hash the tool runtime captured where one exists, and the last
//! deterministic verification outcome. A restored tracker continues a
//! suspended turn without duplicating or forgetting state (P19.3).

use crate::ports::context_port::{
    ContextFileState, ContextObservation, ContextVerification, ContextWorkingSet,
};
use serde_json::Value;
use std::collections::VecDeque;

/// One observed file action. The latest action per file replaces the earlier
/// state.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileEntry {
    path: String,
    /// Deterministic detail (`read ok`, `edited ok`, `written failed`).
    detail: String,
    succeeded: bool,
    mutating: bool,
    hash: Option<String>,
}

/// The last deterministic verification outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
struct VerificationEntry {
    verified_id: String,
    passed: bool,
    detail: String,
}

/// Tracks the file/verification state of one coding run (P19.3/P19.4).
#[derive(Debug)]
pub struct WorkingSetTracker {
    enabled: bool,
    limit: usize,
    /// Latest action per file, most recent last.
    files: VecDeque<FileEntry>,
    last_verification: Option<VerificationEntry>,
}

impl WorkingSetTracker {
    pub fn new(enabled: bool, limit: usize) -> Self {
        Self {
            enabled,
            limit: limit.max(1),
            files: VecDeque::new(),
            last_verification: None,
        }
    }

    /// Record one executed tool call. Only path-bearing calls contribute; a
    /// later action replaces the earlier state of the same file. The content
    /// hash is the one the tool runtime captured, when it captured one.
    /// `read_files` contributes one read entry per batch member (P20.2/P20.3).
    pub fn observe_tool_call(
        &mut self,
        tool_name: &str,
        arguments: &Value,
        succeeded: bool,
        hash: Option<String>,
    ) {
        if !self.enabled {
            return;
        }
        if tool_name == "read_files" {
            if let Some(files) = arguments.get("files").and_then(Value::as_array) {
                for file in files {
                    if let Some(path) = file.get("path").and_then(Value::as_str) {
                        if path.trim().is_empty() {
                            continue;
                        }
                        self.record(FileEntry {
                            path: path.replace('\\', "/"),
                            detail: format!("read {}", if succeeded { "ok" } else { "failed" }),
                            succeeded,
                            mutating: false,
                            hash: succeeded.then_some(hash.clone()).flatten(),
                        });
                    }
                }
            }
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
        self.record(FileEntry {
            path,
            detail: format!("{action} {}", if succeeded { "ok" } else { "failed" }),
            succeeded,
            mutating,
            hash: succeeded.then_some(hash).flatten(),
        });
    }

    /// Keep the latest action per file, bounded by the working-set limit.
    ///
    /// `mutating` is **sticky**. Reading a file back after editing it is the
    /// correct thing for a model to do, and the read used to erase the edit:
    /// `record` is retain-by-path plus push, so a read replaced the mutating
    /// entry with a non-mutating one. Since `working_set` *derives*
    /// `changed_files` by filtering this list on `mutating` (the `working_set`
    /// builder does the filtering), the
    /// derived list went empty — and the completion gate reads that list to
    /// derive verification targets (`execution_loop/complete.rs:29-34`), so an
    /// edited-then-read file stopped having a completion plan at all.
    ///
    /// Sticky rather than "keep both", because the list is one entry per path
    /// by contract (`observed_file` and the pack's one-section-per-
    /// file rendering both rely on it). Every field except `mutating` is still
    /// last-write-wins: a read legitimately updates `detail` to "read ok".
    fn record(&mut self, entry: FileEntry) {
        let mutating = entry.mutating
            || self
                .files
                .iter()
                .any(|known| known.path == entry.path && known.mutating);
        self.files.retain(|known| known.path != entry.path);
        self.files.push_back(FileEntry { mutating, ..entry });
        while self.files.len() > self.limit {
            self.files.pop_front();
        }
    }

    /// P21.2: the observed state of one file — `(succeeded, captured hash)`.
    /// `None` means the file was never touched in this task.
    pub fn observed_file(&self, path: &str) -> Option<(bool, Option<String>)> {
        let normalized = path.replace('\\', "/");
        self.files
            .iter()
            .find(|entry| entry.path == normalized)
            .map(|entry| (entry.succeeded, entry.hash.clone()))
    }

    /// Record the outcome of a deterministic verification run.
    pub fn observe_verification(&mut self, passed: bool, verification_id: &str, detail: &str) {
        if !self.enabled {
            return;
        }
        let entry = VerificationEntry {
            verified_id: verification_id.to_string(),
            passed,
            detail: detail.to_string(),
        };
        // Keep the latest failing verdict for each verification id, and keep
        // only the most recent verdict overall (a pass removes the failure).
        self.last_verification = Some(entry);
    }

    /// P19.3: continue from a working set that was stored before the turn was
    /// suspended. Restored files keep their captured hashes so a restart can
    /// revalidate them against the workspace.
    ///
    /// Only `active_files` is read, never `changed_files` — and that is sound
    /// *because* `mutating` is sticky in `record`: the changed set is
    /// then exactly the restored entries with `mutating` set, which is what
    /// `working_set` derives. If `record` were last-write-wins on `mutating`,
    /// this would silently drop every changed file a restart inherited.
    pub fn restore(&mut self, working_set: &ContextWorkingSet) {
        if !self.enabled {
            return;
        }
        self.files.clear();
        for file in &working_set.active_files {
            self.files.push_back(FileEntry {
                path: file.path.clone(),
                detail: file.detail.clone(),
                succeeded: file.succeeded,
                mutating: file.mutating,
                hash: file.hash.clone(),
            });
        }
        while self.files.len() > self.limit {
            self.files.pop_front();
        }
        self.last_verification =
            working_set
                .failed_verifications
                .last()
                .map(|verification| VerificationEntry {
                    verified_id: verification.verification_id.clone(),
                    passed: false,
                    detail: verification.detail.clone(),
                });
    }

    /// P16.6/P19: the structured observations behind the working set, oldest
    /// first. They feed the task-scoped working set; the legacy digest string
    /// no longer exists.
    pub fn observations(&self) -> Vec<ContextObservation> {
        let mut observations: Vec<ContextObservation> = self
            .files
            .iter()
            .map(|entry| ContextObservation {
                path: Some(entry.path.clone()),
                detail: entry.detail.clone(),
                succeeded: entry.succeeded,
                mutating: entry.mutating,
            })
            .collect();
        if let Some(verification) = &self.last_verification {
            observations.push(ContextObservation {
                path: None,
                detail: format!(
                    "verification {} ({})",
                    if verification.passed {
                        "passed"
                    } else {
                        "failed"
                    },
                    verification.verified_id
                ),
                succeeded: verification.passed,
                mutating: false,
            });
        }
        observations
    }

    /// P16.6/P19.3: the task-scoped working set accumulated by this run. The
    /// task identity is assigned by the turn, not here; `effect_revision`
    /// comes from the loop's counter so it matches the verification-cache
    /// revision.
    pub fn working_set(&self, effect_revision: u64) -> ContextWorkingSet {
        let file_state = |entry: &FileEntry| ContextFileState {
            path: entry.path.clone(),
            detail: entry.detail.clone(),
            succeeded: entry.succeeded,
            mutating: entry.mutating,
            hash: entry.hash.clone(),
        };
        ContextWorkingSet {
            task: None,
            active_files: self.files.iter().map(file_state).collect(),
            active_symbols: Vec::new(),
            changed_files: self
                .files
                .iter()
                .filter(|entry| entry.mutating)
                .map(file_state)
                .collect(),
            observations: self.observations(),
            failed_verifications: self
                .last_verification
                .iter()
                .filter(|verification| !verification.passed)
                .map(|verification| ContextVerification {
                    verification_id: verification.verified_id.clone(),
                    detail: verification.detail.clone(),
                })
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
    fn latest_action_per_file_wins_and_keeps_its_hash() {
        let mut tracker = WorkingSetTracker::new(true, 4);
        tracker.observe_tool_call(
            "read_file",
            &json!({"path": "a.rs"}),
            true,
            Some("h1".into()),
        );
        tracker.observe_tool_call(
            "edit_file",
            &json!({"path": "a.rs"}),
            true,
            Some("h2".into()),
        );
        let working_set = tracker.working_set(1);
        assert_eq!(working_set.active_files.len(), 1);
        assert_eq!(working_set.active_files[0].detail, "edited ok");
        assert_eq!(working_set.active_files[0].hash.as_deref(), Some("h2"));
        assert_eq!(working_set.changed_files.len(), 1);
    }

    /// Reading a file back after editing it is the *correct* thing for a model
    /// to do, and it used to erase the edit from the changed set. `record` is
    /// retain-by-path plus push, so the read replaced the mutating entry with a
    /// non-mutating one; `working_set` derives `changed_files` by filtering on
    /// `mutating`, so the derived list went empty — and the completion gate
    /// reads that list to derive verification targets
    /// (`execution_loop/complete.rs:29-34`), leaving an edited-then-read file
    /// with no completion plan at all.
    #[test]
    fn reading_a_file_back_does_not_erase_the_edit_that_producing_it() {
        let mut tracker = WorkingSetTracker::new(true, 4);
        tracker.observe_tool_call(
            "edit_file",
            &json!({"path": "a.rs"}),
            true,
            Some("h2".into()),
        );
        tracker.observe_tool_call(
            "read_file",
            &json!({"path": "a.rs"}),
            true,
            Some("h2".into()),
        );

        let working_set = tracker.working_set(1);
        assert_eq!(working_set.active_files.len(), 1);
        assert_eq!(
            working_set.changed_files.len(),
            1,
            "a file that was edited and then read back is still a changed file"
        );
        assert_eq!(working_set.changed_files[0].path, "a.rs");
        // `mutating` is the one field that does not follow last-write-wins.
        // Everything else still does, or the read would be pointless.
        assert_eq!(
            working_set.active_files[0].detail, "read ok",
            "the read is still the latest action for this path"
        );
    }

    /// The counterweight to the test above. Without it, "mark every file
    /// mutating" would satisfy that one — and hand the completion gate a changed
    /// set containing every file the turn ever looked at.
    #[test]
    fn a_file_that_was_only_ever_read_is_not_a_changed_file() {
        let mut tracker = WorkingSetTracker::new(true, 4);
        tracker.observe_tool_call(
            "read_file",
            &json!({"path": "a.rs"}),
            true,
            Some("h1".into()),
        );
        tracker.observe_tool_call(
            "read_file",
            &json!({"path": "a.rs"}),
            true,
            Some("h1".into()),
        );
        let working_set = tracker.working_set(0);
        assert_eq!(working_set.active_files.len(), 1);
        assert!(working_set.changed_files.is_empty());
    }

    /// `restore` reads only `active_files` and never `changed_files`, so the
    /// stickiness decided above is what makes a restart safe: without it, a
    /// changed file inherited across a suspend would be silently dropped from the
    /// derived set that the completion gate then reads.
    #[test]
    fn a_restart_keeps_the_file_the_turn_edited_and_read_back() {
        let mut original = WorkingSetTracker::new(true, 4);
        original.observe_tool_call(
            "edit_file",
            &json!({"path": "a.rs"}),
            true,
            Some("h2".into()),
        );
        original.observe_tool_call(
            "read_file",
            &json!({"path": "a.rs"}),
            true,
            Some("h2".into()),
        );

        let mut resumed = WorkingSetTracker::new(true, 4);
        resumed.restore(&original.working_set(1));

        let working_set = resumed.working_set(1);
        assert_eq!(working_set.changed_files.len(), 1);
        assert_eq!(working_set.changed_files[0].path, "a.rs");
    }

    #[test]
    fn a_failed_call_never_captures_a_hash() {
        let mut tracker = WorkingSetTracker::new(true, 4);
        tracker.observe_tool_call(
            "read_file",
            &json!({"path": "a.rs"}),
            false,
            Some("h1".into()),
        );
        let working_set = tracker.working_set(0);
        assert!(!working_set.active_files[0].succeeded);
        assert!(working_set.active_files[0].hash.is_none());
    }

    #[test]
    fn failed_verification_detail_reaches_the_working_set() {
        let mut tracker = WorkingSetTracker::new(true, 4);
        tracker.observe_verification(false, "ver_7", "tests failed at duplicate_calls");
        let working_set = tracker.working_set(3);
        assert_eq!(working_set.failed_verifications.len(), 1);
        assert_eq!(working_set.failed_verifications[0].verification_id, "ver_7");
        assert!(working_set.failed_verifications[0]
            .detail
            .contains("tests failed"));
    }

    #[test]
    fn a_passing_verification_clears_the_failure() {
        let mut tracker = WorkingSetTracker::new(true, 4);
        tracker.observe_verification(false, "ver_7", "failed");
        tracker.observe_verification(true, "ver_7", "passed");
        let working_set = tracker.working_set(3);
        assert!(working_set.failed_verifications.is_empty());
    }

    #[test]
    fn restored_tracker_continues_the_suspended_turn() {
        let mut original = WorkingSetTracker::new(true, 4);
        original.observe_tool_call(
            "edit_file",
            &json!({"path": "a.rs"}),
            true,
            Some("h2".into()),
        );
        original.observe_verification(false, "ver_7", "failed");
        let stored = original.working_set(2);

        let mut restored = WorkingSetTracker::new(true, 4);
        restored.restore(&stored);
        restored.observe_tool_call("read_file", &json!({"path": "b.rs"}), true, None);
        let working_set = restored.working_set(3);
        let files: Vec<&str> = working_set
            .active_files
            .iter()
            .map(|file| file.path.as_str())
            .collect();
        assert_eq!(files, vec!["a.rs", "b.rs"]);
        assert_eq!(working_set.active_files[0].hash.as_deref(), Some("h2"));
        assert_eq!(working_set.failed_verifications.len(), 1);
    }

    #[test]
    fn disabled_tracker_never_contributes() {
        let mut tracker = WorkingSetTracker::new(false, 4);
        tracker.observe_tool_call("read_file", &json!({"path": "a.rs"}), true, None);
        let working_set = tracker.working_set(0);
        assert!(working_set.active_files.is_empty());
    }

    #[test]
    fn batch_reads_contribute_one_observation_per_member() {
        let mut tracker = WorkingSetTracker::new(true, 4);
        tracker.observe_tool_call(
            "read_files",
            &json!({"files": [{"path": "a.rs"}, {"path": "tests/b.rs", "symbol": "f"}]}),
            true,
            None,
        );
        let working_set = tracker.working_set(0);
        let paths: Vec<&str> = working_set
            .active_files
            .iter()
            .map(|file| file.path.as_str())
            .collect();
        assert_eq!(paths, vec!["a.rs", "tests/b.rs"]);
        assert!(working_set.active_files.iter().all(|file| !file.mutating));
        assert!(working_set.changed_files.is_empty());
    }
}
