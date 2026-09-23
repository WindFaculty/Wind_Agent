//! The narrow control-plane port the desktop shell renders against.
//!
//! [`ControlPlaneClient`] is implemented for the real shared client
//! ([`wind_runtime::control::ControlClient`]) and is trivial to mock, so the
//! Missions/Runs/Settings screens are unit-testable without a host, a pipe or a
//! model. The shell never sees storage, providers or the scheduler.

use serde_json::Value;
use wind_runtime::control::{
    ControlClient, ControlClientError, ControlTransport, EventTail, HealthView, SnapshotView,
    TaskSummaryView, TaskView,
};
use wind_runtime::CodingExecutionView;

pub trait ControlPlaneClient {
    fn health(&mut self) -> Result<HealthView, ControlClientError>;

    /// Create a durable task. Lifecycle only: no execution is accepted.
    fn create_task(
        &mut self,
        mode: &str,
        workspace_root: Option<&str>,
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError>;

    /// Create a task and durably accept its coding execution in one operation.
    /// The raw acceptance carries `session_id`, `task_id`, `operation_id`,
    /// `turn_id` and `state`.
    fn mission_submit(
        &mut self,
        workspace_root: Option<&str>,
        goal: &str,
        verify: Option<(&str, &[&str])>,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError>;

    /// Execute a typed goal against an existing task and return the raw
    /// acceptance (`turn_id`, `operation_id`, `execution_state`, ...).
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
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError> {
        ControlClient::create_task(self, mode, workspace_root, idempotency_key)
    }

    fn mission_submit(
        &mut self,
        workspace_root: Option<&str>,
        goal: &str,
        verify: Option<(&str, &[&str])>,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        ControlClient::mission_submit(self, workspace_root, goal, verify, idempotency_key)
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
