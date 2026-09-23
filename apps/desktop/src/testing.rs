//! Test doubles for the desktop shell (compiled only under `cfg(test)`).

use crate::plane::ControlPlaneClient;
use serde_json::Value;
use wind_runtime::control::{
    ControlClientError, EventTail, HealthView, SnapshotView, SnapshotWatermark, TaskSummaryView,
    TaskView,
};
use wind_runtime::CodingExecutionView;
use wind_runtime::SessionId;

/// In-memory control plane used by the desktop unit tests.
#[derive(Debug, Default)]
pub struct FakePlane {
    pub created_goals: Vec<String>,
    pub executed_goals: Vec<String>,
    pub lifecycle_calls: Vec<String>,
    pub stopped: bool,
    pub next_sequence: u64,
    pub generation: u64,
    pub fail_next: Option<String>,
}

impl FakePlane {
    pub fn task(task_id: &str, state: &str) -> TaskView {
        TaskView {
            session_id: task_id.to_string(),
            session_state: state.to_string(),
            task_id: task_id.to_string(),
            state: state.to_string(),
            domain_task_id: None,
            domain_task_state: None,
            revision: 1,
            workspace_id: "wsp_test".to_string(),
            mode: "new".to_string(),
            forked_from: None,
            archived_at: None,
            created_at: "2026-09-18T00:00:00Z".to_string(),
            updated_at: "2026-09-18T00:00:00Z".to_string(),
            last_sequence: 1,
            turns: 0,
            tasks: 0,
            agents: 0,
            nonterminal_turns: 0,
            artifacts: 0,
            turn_rows: Vec::new(),
            agent_rows: Vec::new(),
        }
    }

    /// A deliverable shaped like the host's `delivery` object.
    fn delivery() -> Value {
        serde_json::json!({
            "turn_id": "turn_fake_1",
            "state": "COMPLETED",
            "failure": null,
            "verification": {"state": "PASSED", "results": [{"required": true, "passed": true, "detail": "ok"}]},
            "patch": {"truncated": false, "files": [{"path": "bug.txt", "change": "modified", "diff": "-broken\n+fixed\n"}]},
            "report": {"tool_calls": 2, "mutations": 1, "verification_runs": 1}
        })
    }

    fn guard(&mut self) -> Result<(), ControlClientError> {
        if let Some(message) = self.fail_next.take() {
            return Err(ControlClientError::Encoding(message));
        }
        Ok(())
    }
}

impl ControlPlaneClient for FakePlane {
    fn health(&mut self) -> Result<HealthView, ControlClientError> {
        self.guard()?;
        Ok(HealthView {
            status: "READY".to_string(),
            pid: 1,
            host_generation: self.generation.max(1),
            protocol_version: 1,
            schema_version: 1,
            task_count: 1,
            emergency_stopped: self.stopped,
            recovery: Value::Null,
        })
    }

    fn create_task(
        &mut self,
        _mode: &str,
        _workspace_root: Option<&str>,
        goal: Option<&str>,
        _idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError> {
        self.guard()?;
        if let Some(goal) = goal {
            self.created_goals.push(goal.to_string());
        }
        Ok(Self::task("ses_fake_1", "CREATED"))
    }

    fn create_task_raw(
        &mut self,
        _mode: &str,
        _workspace_root: Option<&str>,
        goal: Option<&str>,
        _verify: Option<(&str, &[&str])>,
        _idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        self.guard()?;
        if let Some(goal) = goal {
            self.created_goals.push(goal.to_string());
        }
        let mut task =
            serde_json::to_value(Self::task("ses_fake_1", "ACTIVE")).unwrap_or(Value::Null);
        if let Value::Object(map) = &mut task {
            map.insert(
                "execution".to_string(),
                serde_json::json!({
                    "operation_id": "cex_fake_1", "execution_state": "QUEUED"
                }),
            );
        }
        Ok(task)
    }

    fn execute_task(
        &mut self,
        _task_id: &str,
        goal: &str,
        _verify: Option<(&str, &[&str])>,
        _idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        self.guard()?;
        self.executed_goals.push(goal.to_string());
        Ok(serde_json::json!({
            "session_id": "ses_fake_1",
            "operation_id": "cex_fake_1",
            "execution_state": "QUEUED",
        }))
    }

    fn get_execution(
        &mut self,
        _operation_id: &str,
    ) -> Result<CodingExecutionView, ControlClientError> {
        self.guard()?;
        Ok(CodingExecutionView {
            operation_id: "cex_fake_1".to_string(),
            session_id: "ses_fake_1".to_string(),
            turn_id: "trn_fake_1".to_string(),
            state: "COMPLETED".to_string(),
            claim_generation: 1,
            result: Some(Self::delivery()),
            failure: None,
            accepted_at: "2026-09-18T00:00:00Z".to_string(),
            updated_at: "2026-09-18T00:00:01Z".to_string(),
            cancel_requested: false,
            effect_state: "COMPLETED".to_string(),
            reconciled_at: None,
            reconcile: None,
            router_progress: None,
        })
    }

    fn emergency_stop(
        &mut self,
        _reason: Option<&str>,
        _idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        self.guard()?;
        self.stopped = true;
        Ok(serde_json::json!({
            "emergency_stopped": true,
            "already_stopped": false,
            "revoked_approvals": 0,
        }))
    }

    fn get_task(&mut self, task_id: &str) -> Result<TaskView, ControlClientError> {
        self.guard()?;
        Ok(Self::task(task_id, "ACTIVE"))
    }

    fn list_tasks(
        &mut self,
        _include_archived: bool,
    ) -> Result<Vec<TaskSummaryView>, ControlClientError> {
        self.guard()?;
        Ok(Vec::new())
    }

    fn start_task(
        &mut self,
        task_id: &str,
        _idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError> {
        self.guard()?;
        self.lifecycle_calls.push(format!("start:{task_id}"));
        Ok(Self::task(task_id, "ACTIVE"))
    }

    fn pause_task(
        &mut self,
        task_id: &str,
        _idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError> {
        self.guard()?;
        self.lifecycle_calls.push(format!("pause:{task_id}"));
        Ok(Self::task(task_id, "PAUSED"))
    }

    fn resume_task(
        &mut self,
        task_id: &str,
        _idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError> {
        self.guard()?;
        self.lifecycle_calls.push(format!("resume:{task_id}"));
        Ok(Self::task(task_id, "ACTIVE"))
    }

    fn cancel_task(
        &mut self,
        task_id: &str,
        _idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError> {
        self.guard()?;
        self.lifecycle_calls.push(format!("cancel:{task_id}"));
        Ok(Self::task(task_id, "CANCELLED"))
    }

    fn snapshot(&mut self, task_id: &str) -> Result<SnapshotView, ControlClientError> {
        self.guard()?;
        let mut task = Self::task(task_id, "ACTIVE");
        task.last_sequence = self.next_sequence;
        Ok(SnapshotView {
            task: task.clone(),
            watermark: SnapshotWatermark {
                task_id: SessionId::new(task_id).expect("fake task id"),
                sequence: self.next_sequence,
                generation: self.generation.max(1),
            },
        })
    }

    fn subscribe(
        &mut self,
        task_id: &str,
        _after_sequence: u64,
        _max_events: u64,
    ) -> Result<EventTail, ControlClientError> {
        self.guard()?;
        Ok(EventTail {
            watermark: SnapshotWatermark {
                task_id: SessionId::new(task_id).expect("fake task id"),
                sequence: self.next_sequence,
                generation: self.generation.max(1),
            },
            events: Vec::new(),
            has_more: false,
            cursor_expired: false,
        })
    }

    fn settings(&mut self) -> Result<Value, ControlClientError> {
        self.guard()?;
        Ok(serde_json::json!({"selected_model": "openrouter/glm"}))
    }

    fn grants(&mut self) -> Result<Value, ControlClientError> {
        self.guard()?;
        Ok(serde_json::json!({"pending_approvals": []}))
    }
}
