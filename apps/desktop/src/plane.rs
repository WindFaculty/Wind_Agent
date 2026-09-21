//! The narrow control-plane port the desktop shell renders against.
//!
//! [`ControlPlaneClient`] is implemented for the real shared client
//! ([`wind_runtime::control::ControlClient`]) and is trivial to mock, so the
//! Missions/Runs/Settings screens are unit-testable without a host, a pipe or a
//! model. The shell never sees storage, providers or the scheduler.

use serde_json::{Map, Value};
use wind_runtime::control::{
    ControlClient, ControlClientError, ControlMethod, ControlTransport, EventTail, HealthView,
    SnapshotView, TaskSummaryView, TaskView,
};
use wind_runtime::CodingExecutionView;

pub trait ControlPlaneClient {
    fn health(&mut self) -> Result<HealthView, ControlClientError>;

    fn create_task(
        &mut self,
        mode: &str,
        workspace_root: Option<&str>,
        goal: Option<&str>,
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError>;

    /// Create a task and return the raw response, so a caller can read the
    /// deliverable the host attaches to a typed goal submission. An optional
    /// verification plan is forwarded to the host.
    fn create_task_raw(
        &mut self,
        mode: &str,
        workspace_root: Option<&str>,
        goal: Option<&str>,
        verify: Option<(&str, &[&str])>,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError>;

    /// Execute a typed goal against an existing task and return the raw
    /// deliverable view (`turn_id`, `state`, `verification`, `patch`, ...).
    fn execute_task(
        &mut self,
        task_id: &str,
        goal: &str,
        verify: Option<(&str, &[&str])>,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError>;

    fn get_execution(
        &mut self,
        operation_id: &str,
    ) -> Result<CodingExecutionView, ControlClientError>;

    /// Emergency stop: halt mutating dispatch and revoke pending approvals.
    fn emergency_stop(
        &mut self,
        reason: Option<&str>,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError>;

    fn get_task(&mut self, task_id: &str) -> Result<TaskView, ControlClientError>;

    fn list_tasks(
        &mut self,
        include_archived: bool,
    ) -> Result<Vec<TaskSummaryView>, ControlClientError>;

    fn start_task(
        &mut self,
        task_id: &str,
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError>;

    fn pause_task(
        &mut self,
        task_id: &str,
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError>;

    fn resume_task(
        &mut self,
        task_id: &str,
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError>;

    fn cancel_task(
        &mut self,
        task_id: &str,
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError>;

    fn snapshot(&mut self, task_id: &str) -> Result<SnapshotView, ControlClientError>;

    fn subscribe(
        &mut self,
        task_id: &str,
        after_sequence: u64,
        max_events: u64,
    ) -> Result<EventTail, ControlClientError>;

    fn settings(&mut self) -> Result<Value, ControlClientError>;

    fn grants(&mut self) -> Result<Value, ControlClientError>;
}

impl<T: ControlTransport> ControlPlaneClient for ControlClient<T> {
    fn health(&mut self) -> Result<HealthView, ControlClientError> {
        ControlClient::health(self)
    }

    fn create_task(
        &mut self,
        mode: &str,
        workspace_root: Option<&str>,
        goal: Option<&str>,
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError> {
        ControlClient::create_task(self, mode, workspace_root, goal, idempotency_key)
    }

    fn create_task_raw(
        &mut self,
        mode: &str,
        workspace_root: Option<&str>,
        goal: Option<&str>,
        verify: Option<(&str, &[&str])>,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = Map::new();
        payload.insert("mode".into(), Value::String(mode.to_string()));
        if let Some(root) = workspace_root {
            payload.insert("workspace_root".into(), Value::String(root.to_string()));
        }
        if let Some(goal) = goal {
            payload.insert("goal".into(), Value::String(goal.to_string()));
        }
        if let Some((command, args)) = verify {
            payload.insert(
                "verify".into(),
                serde_json::json!({ "command": command, "args": args }),
            );
        }
        ControlClient::request(
            self,
            ControlMethod::TaskCreate,
            payload,
            Some(idempotency_key),
        )
    }

    fn execute_task(
        &mut self,
        task_id: &str,
        goal: &str,
        verify: Option<(&str, &[&str])>,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        ControlClient::execute_task(self, task_id, goal, verify, idempotency_key)
    }

    fn get_execution(
        &mut self,
        operation_id: &str,
    ) -> Result<CodingExecutionView, ControlClientError> {
        ControlClient::get_execution(self, operation_id)
    }

    fn emergency_stop(
        &mut self,
        reason: Option<&str>,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        ControlClient::emergency_stop(self, reason, idempotency_key)
    }

    fn get_task(&mut self, task_id: &str) -> Result<TaskView, ControlClientError> {
        ControlClient::get_task(self, task_id)
    }

    fn list_tasks(
        &mut self,
        include_archived: bool,
    ) -> Result<Vec<TaskSummaryView>, ControlClientError> {
        ControlClient::list_tasks(self, include_archived)
    }

    fn start_task(
        &mut self,
        task_id: &str,
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError> {
        ControlClient::start_task(self, task_id, idempotency_key)
    }

    fn pause_task(
        &mut self,
        task_id: &str,
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError> {
        ControlClient::pause_task(self, task_id, idempotency_key)
    }

    fn resume_task(
        &mut self,
        task_id: &str,
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError> {
        ControlClient::resume_task(self, task_id, idempotency_key)
    }

    fn cancel_task(
        &mut self,
        task_id: &str,
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError> {
        ControlClient::cancel_task(self, task_id, idempotency_key)
    }

    fn snapshot(&mut self, task_id: &str) -> Result<SnapshotView, ControlClientError> {
        ControlClient::snapshot(self, task_id)
    }

    fn subscribe(
        &mut self,
        task_id: &str,
        after_sequence: u64,
        max_events: u64,
    ) -> Result<EventTail, ControlClientError> {
        ControlClient::subscribe(self, task_id, after_sequence, Some(max_events), None)
    }

    fn settings(&mut self) -> Result<Value, ControlClientError> {
        ControlClient::settings(self)
    }

    fn grants(&mut self) -> Result<Value, ControlClientError> {
        ControlClient::grants(self)
    }
}
