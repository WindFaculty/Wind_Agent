//! Deliverable projection for the Runs view (WP04).
//!
//! The control plane returns a raw deliverable JSON (`turn_id`, `state`,
//! `verification`, `patch`, `report`). This module turns that wire shape into a
//! typed, renderer-safe projection: changed files with a bounded diff, the
//! deterministic verification outcome and an honest tool-activity summary. It
//! never applies a patch and never trusts model text for completion.

use serde::Serialize;
use serde_json::Value;

/// One changed file in the projected patch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PatchFileView {
    pub path: String,
    /// `added`, `modified` or `removed`.
    pub change: String,
    pub diff: String,
}

/// The bounded patch a user can inspect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct PatchView {
    pub files: Vec<PatchFileView>,
    /// True when the host truncated the patch at its byte cap.
    pub truncated: bool,
}

impl PatchView {
    pub fn from_json(value: &Value) -> Self {
        let truncated = value
            .get("truncated")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let files = value
            .get("files")
            .and_then(Value::as_array)
            .map(|files| {
                files
                    .iter()
                    .filter_map(|file| {
                        let path = file.get("path").and_then(Value::as_str)?;
                        Some(PatchFileView {
                            path: path.to_string(),
                            change: file
                                .get("change")
                                .and_then(Value::as_str)
                                .unwrap_or("unknown")
                                .to_string(),
                            diff: file
                                .get("diff")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self { files, truncated }
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn changed_paths(&self) -> Vec<String> {
        self.files.iter().map(|file| file.path.clone()).collect()
    }

    pub fn count(&self, change: &str) -> usize {
        self.files
            .iter()
            .filter(|file| file.change == change)
            .count()
    }

    pub fn added(&self) -> usize {
        self.count("added")
    }

    pub fn modified(&self) -> usize {
        self.count("modified")
    }

    pub fn removed(&self) -> usize {
        self.count("removed")
    }

    pub fn summary(&self) -> String {
        if self.files.is_empty() {
            return "no workspace changes".to_string();
        }
        format!(
            "{} file(s): {} added, {} modified, {} removed{}",
            self.files.len(),
            self.added(),
            self.modified(),
            self.removed(),
            if self.truncated { " (truncated)" } else { "" }
        )
    }
}

/// The deterministic verification outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VerificationView {
    /// The raw lifecycle state (`PASSED`, `FAILED`, `INCONCLUSIVE`, ...).
    pub state: String,
    pub passed: bool,
    pub required_checks: usize,
    pub passed_checks: usize,
    pub failed_checks: usize,
    pub detail: Option<String>,
}

impl VerificationView {
    /// Parse a `VerificationResult` JSON object. Unknown shapes return `None`
    /// instead of inventing a pass.
    pub fn from_json(value: &Value) -> Option<Self> {
        let state = value.get("state").and_then(Value::as_str)?.to_string();
        let results = value.get("results").and_then(Value::as_array);
        let count = |predicate: &dyn Fn(&Value) -> bool| {
            results
                .map(|rows| rows.iter().filter(|row| predicate(row)).count())
                .unwrap_or(0)
        };
        let required = count(&|row| {
            row.get("required")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        });
        let passed_checks =
            count(&|row| row.get("passed").and_then(Value::as_bool).unwrap_or(false));
        let failed_checks = count(&|row| {
            row.get("required")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                && !row.get("passed").and_then(Value::as_bool).unwrap_or(false)
        });
        let detail = results.and_then(|rows| {
            rows.iter()
                .find(|row| {
                    row.get("required")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                        && !row.get("passed").and_then(Value::as_bool).unwrap_or(false)
                })
                .and_then(|row| row.get("detail").and_then(Value::as_str))
                .map(str::to_string)
        });
        Some(Self {
            passed: state == "PASSED",
            state,
            required_checks: required,
            passed_checks,
            failed_checks,
            detail,
        })
    }
}

/// One observed tool call / receipt row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolCallView {
    pub tool: String,
    pub operation_id: Option<String>,
    /// `completed`, `failed`, `blocked` or `unknown`.
    pub status: String,
    pub receipt: Option<String>,
}

/// Tool history for a run. The WA03/WP03 control plane exposes aggregate turn
/// counters plus an optional per-call list, so the view is explicit about
/// whether it holds receipts or only the report summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolHistoryView {
    pub available: bool,
    /// True when `calls` carries individual receipts.
    pub detailed: bool,
    pub note: String,
    pub calls: Vec<ToolCallView>,
    pub total_calls: u64,
    pub mutations: u64,
    pub blocked_mutations: u64,
    pub duplicate_calls: u64,
    pub verification_runs: u64,
}

impl ToolHistoryView {
    /// Honest default before any turn has run.
    pub fn unavailable() -> Self {
        Self {
            available: false,
            detailed: false,
            note: "tool history is not available until a turn completes".to_string(),
            calls: Vec::new(),
            total_calls: 0,
            mutations: 0,
            blocked_mutations: 0,
            duplicate_calls: 0,
            verification_runs: 0,
        }
    }

    /// Build a summary from the coding report embedded in the deliverable.
    pub fn from_report(report: &Value) -> Self {
        let counter = |key: &str| report.get(key).and_then(Value::as_u64).unwrap_or(0);
        Self {
            available: true,
            detailed: false,
            note: "aggregate tool activity from the coding report".to_string(),
            calls: Vec::new(),
            total_calls: counter("tool_calls"),
            mutations: counter("mutations"),
            blocked_mutations: counter("blocked_mutations"),
            duplicate_calls: counter("duplicate_calls"),
            verification_runs: counter("verification_runs"),
        }
    }

    /// Attach explicit per-call receipts when a host exposes them.
    pub fn from_calls(calls: Vec<ToolCallView>) -> Self {
        Self {
            available: true,
            detailed: true,
            note: String::new(),
            total_calls: calls.len() as u64,
            calls,
            mutations: 0,
            blocked_mutations: 0,
            duplicate_calls: 0,
            verification_runs: 0,
        }
    }

    pub fn failed_calls(&self) -> usize {
        self.calls
            .iter()
            .filter(|call| call.status == "failed" || call.status == "blocked")
            .count()
    }
}

/// The typed deliverable a Runs view renders.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeliverableView {
    pub available: bool,
    pub note: String,
    pub turn_id: Option<String>,
    /// `COMPLETED`, `FAILED`, `WAITING_APPROVAL`, `CANCELLED` or `UNKNOWN`.
    pub state: String,
    pub failure: Option<String>,
    pub verification: Option<VerificationView>,
    pub patch: PatchView,
    pub tool_history: ToolHistoryView,
}

impl DeliverableView {
    pub fn unavailable(note: impl Into<String>) -> Self {
        Self {
            available: false,
            note: note.into(),
            turn_id: None,
            state: "UNKNOWN".to_string(),
            failure: None,
            verification: None,
            patch: PatchView::default(),
            tool_history: ToolHistoryView::unavailable(),
        }
    }

    /// Project the raw deliverable object returned by the control plane.
    pub fn from_delivery(value: &Value) -> Self {
        let turn_id = value
            .get("turn_id")
            .and_then(Value::as_str)
            .map(str::to_string);
        let state = value
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("UNKNOWN")
            .to_string();
        let failure = value
            .get("failure")
            .and_then(Value::as_str)
            .map(str::to_string);
        let verification = value
            .get("verification")
            .and_then(VerificationView::from_json);
        let patch = value
            .get("patch")
            .map(PatchView::from_json)
            .unwrap_or_default();
        let tool_history = value
            .get("report")
            .map(ToolHistoryView::from_report)
            .unwrap_or_else(ToolHistoryView::unavailable);
        Self {
            available: true,
            note: String::new(),
            turn_id,
            state,
            failure,
            verification,
            patch,
            tool_history,
        }
    }

    pub fn is_completed(&self) -> bool {
        self.state == "COMPLETED"
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self.state.as_str(), "COMPLETED" | "FAILED" | "CANCELLED")
    }

    /// Whether the patch and verification are consistent with completion.
    pub fn verified(&self) -> bool {
        self.is_completed() && self.verification.as_ref().is_some_and(|view| view.passed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn projects_patch_verification_and_tool_history() {
        let raw = json!({
            "turn_id": "turn_1",
            "state": "COMPLETED",
            "failure": null,
            "verification": {
                "state": "PASSED",
                "results": [
                    {"required": true, "passed": true, "detail": "check.cmd exited 0"}
                ]
            },
            "patch": {
                "truncated": false,
                "files": [
                    {"path": "bug.txt", "change": "modified", "diff": "-broken\n+fixed\n"}
                ]
            },
            "report": {"tool_calls": 2, "mutations": 1, "verification_runs": 1}
        });
        let view = DeliverableView::from_delivery(&raw);
        assert!(view.available);
        assert!(view.is_completed());
        assert!(view.verified());
        assert_eq!(view.patch.changed_paths(), vec!["bug.txt"]);
        assert_eq!(view.patch.modified(), 1);
        assert_eq!(view.tool_history.total_calls, 2);
        assert!(view.tool_history.available);
        assert!(!view.tool_history.detailed);
    }

    #[test]
    fn an_unknown_shape_never_invents_a_pass() {
        let view = DeliverableView::from_delivery(&json!({"state": "FAILED", "failure": "boom"}));
        assert!(!view.verified());
        assert_eq!(view.failure.as_deref(), Some("boom"));
        assert!(view.verification.is_none());
        assert!(!view.patch.truncated);
    }

    #[test]
    fn explicit_receipts_are_marked_detailed() {
        let history = ToolHistoryView::from_calls(vec![ToolCallView {
            tool: "write_file".to_string(),
            operation_id: Some("op_1".to_string()),
            status: "completed".to_string(),
            receipt: Some("receipt_1".to_string()),
        }]);
        assert!(history.available);
        assert!(history.detailed);
        assert_eq!(history.failed_calls(), 0);
    }
}
