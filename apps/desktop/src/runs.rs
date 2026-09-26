//! Runs: durable state, current step, artifacts and honest unknowns
//! (WA03.P4.T2).
//!
//! The Runs view is built from a snapshot plus the deduped event tail
//! ([`wind_runtime::control::ControlProjection`]). Tool usage and worker
//! delegation are *not* part of the WA03 control API: the view marks them
//! unavailable instead of inventing numbers.

use crate::delegation::DelegationView;
use crate::deliverable::{DeliverableView, ToolHistoryView};
use crate::plane::ControlPlaneClient;
use serde::Serialize;
use wind_runtime::control::{
    ControlClientError, ControlProjection, ProjectionError, SnapshotView, TaskView,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EventRecord {
    pub sequence: u64,
    pub kind: String,
}

/// Tool/model usage. WA03 has no per-run usage endpoint, so this is explicit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolUsageView {
    pub available: bool,
    pub completed: Option<u64>,
    pub failed: Option<u64>,
    pub unknown: bool,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunView {
    pub task: TaskView,
    pub current_step: Option<String>,
    pub events: Vec<EventRecord>,
    pub tool_usage: ToolUsageView,
    pub worker_delegation: DelegationView,
    /// The projected deliverable, once a turn has produced one.
    pub deliverable: Option<DeliverableView>,
    /// Tool calls/receipts observed for this run.
    pub tool_history: ToolHistoryView,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PollOutcome {
    Applied(u64),
    /// The client fell behind or the host restarted; reopen the run.
    ResnapshotRequired,
}

/// Live run state: snapshot watermark + deduped event tail.
pub struct RunTracker {
    projection: ControlProjection,
    task: TaskView,
    events: Vec<EventRecord>,
    seen: std::collections::BTreeSet<u64>,
    delegation: DelegationView,
    deliverable: Option<DeliverableView>,
    tool_history: ToolHistoryView,
}

impl RunTracker {
    pub fn open<C: ControlPlaneClient>(
        client: &mut C,
        task_id: &str,
    ) -> Result<Self, ControlClientError> {
        let snapshot = client.snapshot(task_id)?;
        Ok(Self::from_snapshot(snapshot))
    }

    pub fn from_snapshot(snapshot: SnapshotView) -> Self {
        let projection =
            ControlProjection::from_snapshot(&snapshot.watermark, Some(snapshot.task.clone()));
        Self {
            projection,
            task: snapshot.task,
            events: Vec::new(),
            seen: std::collections::BTreeSet::new(),
            delegation: DelegationView::unavailable(),
            deliverable: None,
            tool_history: ToolHistoryView::unavailable(),
        }
    }

    pub fn task(&self) -> &TaskView {
        &self.task
    }

    /// Attach delegation state fetched separately from the control plane.
    pub fn set_delegation(&mut self, delegation: DelegationView) {
        self.delegation = delegation;
    }

    /// Attach the projected deliverable produced by a turn.
    pub fn set_deliverable(&mut self, deliverable: DeliverableView) {
        self.tool_history = deliverable.tool_history.clone();
        self.deliverable = Some(deliverable);
    }

    /// Attach tool calls/receipts fetched separately from the control plane.
    pub fn set_tool_history(&mut self, history: ToolHistoryView) {
        self.tool_history = history;
    }

    pub fn deliverable(&self) -> Option<&DeliverableView> {
        self.deliverable.as_ref()
    }

    pub fn tool_history(&self) -> &ToolHistoryView {
        &self.tool_history
    }

    pub fn watermark(&self) -> u64 {
        self.projection.watermark()
    }

    /// Pull one bounded batch and fold it into the projection.
    pub fn poll<C: ControlPlaneClient>(
        &mut self,
        client: &mut C,
        max_events: u64,
    ) -> Result<PollOutcome, ControlClientError> {
        let tail = client.subscribe(
            self.projection.task_id().as_str(),
            self.projection.watermark(),
            max_events,
        )?;
        match self.projection.apply(&tail) {
            Ok(batch) => {
                for event in &tail.events {
                    if self.seen.insert(event.sequence) {
                        self.events.push(EventRecord {
                            sequence: event.sequence,
                            kind: event.event.kind.as_str().to_string(),
                        });
                    }
                }
                Ok(PollOutcome::Applied(batch.accepted))
            }
            Err(ProjectionError::TaskMismatch { .. }) => Ok(PollOutcome::ResnapshotRequired),
            Err(_) => Ok(PollOutcome::ResnapshotRequired),
        }
    }

    pub fn view(&self) -> RunView {
        RunView {
            task: self.task.clone(),
            current_step: self.events.last().map(|event| event.kind.clone()),
            events: self.events.clone(),
            tool_usage: ToolUsageView {
                available: false,
                completed: None,
                failed: None,
                unknown: true,
                note: "tool usage is not exposed by the WA03 control API".to_string(),
            },
            worker_delegation: self.delegation.clone(),
            deliverable: self.deliverable.clone(),
            tool_history: self.tool_history.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakePlane;

    #[test]
    fn run_view_reports_state_and_marks_unavailable_data_honestly() {
        let mut plane = FakePlane {
            next_sequence: 4,
            ..FakePlane::default()
        };
        let tracker = RunTracker::open(&mut plane, "ses_fake_1").unwrap();
        let view = tracker.view();
        assert_eq!(view.task.state, "ACTIVE");
        assert!(view.current_step.is_none());
        assert!(!view.tool_usage.available);
        assert!(view.tool_usage.unknown);
        assert!(!view.worker_delegation.available);
        assert!(view.deliverable.is_none());
        assert!(!view.tool_history.available);
    }

    #[test]
    fn attaching_a_deliverable_updates_the_run_view() {
        let mut plane = FakePlane::default();
        let mut tracker = RunTracker::open(&mut plane, "ses_fake_1").unwrap();
        let deliverable = DeliverableView::from_delivery(&serde_json::json!({
            "state": "COMPLETED",
            "verification": {"state": "PASSED", "results": []},
            "patch": {"files": [{"path": "bug.txt", "change": "modified", "diff": "+fixed"}]},
            "report": {"tool_calls": 2}
        }));
        tracker.set_deliverable(deliverable);
        let view = tracker.view();
        assert!(view.deliverable.unwrap().is_completed());
        assert!(view.tool_history.available);
        assert_eq!(view.tool_history.total_calls, 2);
    }
}
