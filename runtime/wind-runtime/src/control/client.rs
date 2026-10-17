//! Shared control client (WA03.P3.T1/T3/T4).
//!
//! One Rust client serves the desktop shell, the CLI and tests. It:
//!
//! * assigns a `request_id` per call and validates the matching response;
//! * requires an idempotency key for every mutating method and never replays a
//!   mutation that lacks one;
//! * reconnects with exponential backoff and distinguishes "host unavailable"
//!   (transport exhausted) from "task failed" (a typed error response).

use crate::control::agent::{
    AgentMessagePageView, AgentSessionDetailView, AgentSessionSummaryView, AgentUsageView,
    CancelledView, DeletedView, DesktopEventView, LogEntryView, SentTurnView, SubAgentDetailView,
    SubAgentNodeView, ToolInvocationView,
};
use crate::control::contract::{HealthView, SnapshotView, TaskSummaryView, TaskView};
use crate::control::transport::{ControlTransport, TransportError};
mod assets;
mod film;
mod recording;
use crate::CodingExecutionReconcileView;
use crate::CodingExecutionView;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use std::time::Duration;
use wind_kernel::RequestId;
use wind_protocol::control::{
    ControlMethod, ControlRequest, ControlResponse, EventTail, CURRENT_CONTROL_PROTOCOL_VERSION,
};
use wind_protocol::ContractError;

mod projects;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backoff {
    pub base: Duration,
    pub max: Duration,
    pub max_attempts: u32,
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            base: Duration::from_millis(25),
            max: Duration::from_millis(1_000),
            max_attempts: 3,
        }
    }
}

impl Backoff {
    pub fn delay(&self, attempt: u32) -> Duration {
        if attempt == 0 {
            return Duration::ZERO;
        }
        let factor = 1u32 << attempt.min(16).saturating_sub(1);
        self.base.saturating_mul(factor).min(self.max)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ControlClientError {
    #[error("host unavailable after retries: {0}")]
    HostUnavailable(String),
    #[error("transport error: {0}")]
    Transport(#[from] TransportError),
    #[error("control protocol error: {0}")]
    Protocol(#[from] ContractError),
    #[error("runtime rejected the request: {0}")]
    Rejected(wind_kernel::RuntimeError),
    #[error("response request_id {actual} does not match {expected}")]
    RequestIdMismatch { expected: String, actual: String },
    #[error("invalid payload encoding: {0}")]
    Encoding(String),
}

/// Typed client over any [`ControlTransport`].
pub struct ControlClient<T: ControlTransport> {
    transport: T,
    counter: u64,
    backoff: Backoff,
}

impl<T: ControlTransport> ControlClient<T> {
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            counter: 0,
            backoff: Backoff::default(),
        }
    }

    pub fn with_backoff(mut self, backoff: Backoff) -> Self {
        self.backoff = backoff;
        self
    }

    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    fn next_request_id(&mut self) -> Result<RequestId, ControlClientError> {
        self.counter += 1;
        RequestId::new(format!("req-{}-{}", std::process::id(), self.counter))
            .map_err(|error| ControlClientError::Encoding(error.to_string()))
    }

    /// Send one request. Read methods are retried freely after a transport
    /// outage; mutating methods require an idempotency key.
    pub fn request(
        &mut self,
        method: ControlMethod,
        payload: Map<String, Value>,
        idempotency_key: Option<&str>,
    ) -> Result<Value, ControlClientError> {
        if method.is_mutating() && idempotency_key.is_none() {
            return Err(ControlClientError::Encoding(format!(
                "method {} requires an idempotency key",
                method.as_str()
            )));
        }
        let request = ControlRequest {
            request_id: self.next_request_id()?,
            protocol_version: CURRENT_CONTROL_PROTOCOL_VERSION,
            deadline_ms: None,
            idempotency_key: idempotency_key
                .map(wind_protocol::IdempotencyKey::new)
                .transpose()
                .map_err(ControlClientError::Protocol)?,
            method,
            payload,
        };
        request.validate().map_err(ControlClientError::Protocol)?;
        self.exchange(&request)
    }

    fn exchange(&mut self, request: &ControlRequest) -> Result<Value, ControlClientError> {
        let encoded = request
            .to_json_string()
            .map_err(ControlClientError::Protocol)?;
        let mut last_error = None;
        for attempt in 0..=self.backoff.max_attempts {
            if attempt > 0 {
                let delay = self.backoff.delay(attempt);
                if !delay.is_zero() {
                    std::thread::sleep(delay);
                }
                self.transport.reconnect()?;
            }
            match self.transport.exchange(encoded.as_bytes()) {
                Ok(raw) => {
                    let text = std::str::from_utf8(&raw).map_err(|error| {
                        ControlClientError::Encoding(format!("response is not UTF-8: {error}"))
                    })?;
                    let response = ControlResponse::from_json_str(text)?;
                    if response.request_id != request.request_id {
                        return Err(ControlClientError::RequestIdMismatch {
                            expected: request.request_id.to_string(),
                            actual: response.request_id.to_string(),
                        });
                    }
                    return response.into_result().map_err(ControlClientError::Rejected);
                }
                Err(error @ TransportError::Unavailable(_)) => {
                    last_error = Some(error);
                }
                Err(error @ TransportError::Io(_)) => {
                    last_error = Some(error);
                }
                Err(error @ TransportError::Framing(_)) => {
                    return Err(ControlClientError::Transport(error));
                }
            }
        }
        Err(ControlClientError::HostUnavailable(
            last_error
                .map(|error| error.to_string())
                .unwrap_or_else(|| "no response".to_string()),
        ))
    }

    fn parse<D: DeserializeOwned>(&mut self, value: Value) -> Result<D, ControlClientError> {
        serde_json::from_value(value)
            .map_err(|error| ControlClientError::Encoding(error.to_string()))
    }

    pub fn health(&mut self) -> Result<HealthView, ControlClientError> {
        let value = self.request(ControlMethod::Health, Map::new(), None)?;
        self.parse(value)
    }

    /// Create a durable task. This is lifecycle only: the task is recorded in
    /// `CREATED` and no coding execution is accepted. Use [`Self::mission_submit`]
    /// to create and execute in one operation, or [`Self::execute_task`] to run
    /// an existing task.
    pub fn create_task(
        &mut self,
        mode: &str,
        workspace_root: Option<&str>,
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError> {
        let mut payload = Map::new();
        payload.insert("mode".into(), Value::String(mode.to_string()));
        if let Some(root) = workspace_root {
            payload.insert("workspace_root".into(), Value::String(root.to_string()));
        }
        let value = self.request(ControlMethod::TaskCreate, payload, Some(idempotency_key))?;
        self.parse(value)
    }

    /// Create a task and durably accept its coding execution as one operation.
    /// The raw acceptance view carries `session_id`, `task_id`, `operation_id`,
    /// `turn_id` and `state`.
    pub fn mission_submit(
        &mut self,
        workspace_root: Option<&str>,
        goal: &str,
        verify: Option<(&str, &[&str])>,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = Map::new();
        payload.insert("goal".into(), Value::String(goal.to_string()));
        if let Some(root) = workspace_root {
            payload.insert("workspace_root".into(), Value::String(root.to_string()));
        }
        if let Some((command, args)) = verify {
            payload.insert(
                "verify".into(),
                serde_json::json!({ "command": command, "args": args }),
            );
        }
        self.request(ControlMethod::MissionSubmit, payload, Some(idempotency_key))
    }

    pub fn get_task(&mut self, task_id: &str) -> Result<TaskView, ControlClientError> {
        let value = self.request(ControlMethod::TaskGet, task_payload(task_id), None)?;
        self.parse(value)
    }

    /// Execute a typed goal against an existing task and return the raw
    /// deliverable view (`turn_id`, `state`, `verification`, `patch`, ...).
    pub fn execute_task(
        &mut self,
        task_id: &str,
        goal: &str,
        verify: Option<(&str, &[&str])>,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = task_payload(task_id);
        payload.insert("goal".into(), Value::String(goal.to_string()));
        if let Some((command, args)) = verify {
            payload.insert(
                "verify".into(),
                serde_json::json!({ "command": command, "args": args }),
            );
        }
        self.request(ControlMethod::TaskExecute, payload, Some(idempotency_key))
    }

    /// Read the durable execution accepted by `execute_task`. Client timeout or
    /// disconnect never changes the execution lifecycle.
    pub fn get_execution(
        &mut self,
        operation_id: &str,
    ) -> Result<CodingExecutionView, ControlClientError> {
        let mut payload = Map::new();
        payload.insert(
            "operation_id".into(),
            Value::String(operation_id.to_string()),
        );
        let value = self.request(ControlMethod::ExecutionGet, payload, None)?;
        self.parse(value)
    }

    /// Request durable cancellation of an accepted execution. The response is
    /// an acknowledgement, never proof that the effect stopped; poll
    /// `get_execution` for the terminal result.
    pub fn cancel_execution(
        &mut self,
        operation_id: &str,
        reason: Option<&str>,
        idempotency_key: &str,
    ) -> Result<CodingExecutionView, ControlClientError> {
        let mut payload = Map::new();
        payload.insert(
            "operation_id".into(),
            Value::String(operation_id.to_string()),
        );
        if let Some(reason) = reason {
            payload.insert("reason".into(), Value::String(reason.to_string()));
        }
        let value = self.request(
            ControlMethod::ExecutionCancel,
            payload,
            Some(idempotency_key),
        )?;
        self.parse(value)
    }

    /// Ask the host to reconcile a quarantined execution (`NEEDS_RECONCILIATION`)
    /// from durable evidence. The decision is recorded durably.
    pub fn reconcile_execution(
        &mut self,
        operation_id: &str,
        idempotency_key: &str,
    ) -> Result<CodingExecutionReconcileView, ControlClientError> {
        let mut payload = Map::new();
        payload.insert(
            "operation_id".into(),
            Value::String(operation_id.to_string()),
        );
        let value = self.request(
            ControlMethod::ExecutionReconcile,
            payload,
            Some(idempotency_key),
        )?;
        self.parse(value)
    }

    pub fn list_tasks(
        &mut self,
        include_archived: bool,
    ) -> Result<Vec<TaskSummaryView>, ControlClientError> {
        let mut payload = Map::new();
        payload.insert("include_archived".into(), Value::Bool(include_archived));
        let value = self.request(ControlMethod::TaskList, payload, None)?;
        self.parse(value)
    }

    pub fn start_task(
        &mut self,
        task_id: &str,
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError> {
        self.lifecycle(ControlMethod::TaskStart, task_id, idempotency_key)
    }

    pub fn pause_task(
        &mut self,
        task_id: &str,
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError> {
        self.lifecycle(ControlMethod::TaskPause, task_id, idempotency_key)
    }

    pub fn resume_task(
        &mut self,
        task_id: &str,
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError> {
        self.lifecycle(ControlMethod::TaskResume, task_id, idempotency_key)
    }

    pub fn complete_task(
        &mut self,
        task_id: &str,
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError> {
        let value = self.request(
            ControlMethod::TaskComplete,
            task_payload(task_id),
            Some(idempotency_key),
        )?;
        self.parse(value)
    }

    pub fn cancel_task(
        &mut self,
        task_id: &str,
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError> {
        self.lifecycle(ControlMethod::TaskCancel, task_id, idempotency_key)
    }

    fn lifecycle(
        &mut self,
        method: ControlMethod,
        task_id: &str,
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError> {
        let value = self.request(method, task_payload(task_id), Some(idempotency_key))?;
        self.parse(value)
    }

    pub fn snapshot(&mut self, task_id: &str) -> Result<SnapshotView, ControlClientError> {
        let value = self.request(ControlMethod::TaskSnapshot, task_payload(task_id), None)?;
        self.parse(value)
    }

    pub fn subscribe(
        &mut self,
        task_id: &str,
        after_sequence: u64,
        max_events: Option<u64>,
        retention: Option<u64>,
    ) -> Result<EventTail, ControlClientError> {
        let mut payload = task_payload(task_id);
        payload.insert("after_sequence".into(), Value::from(after_sequence));
        if let Some(max_events) = max_events {
            payload.insert("max_events".into(), Value::from(max_events));
        }
        if let Some(retention) = retention {
            payload.insert("retention".into(), Value::from(retention));
        }
        let value = self.request(ControlMethod::TaskSubscribe, payload, None)?;
        self.parse(value)
    }

    pub fn settings(&mut self) -> Result<Value, ControlClientError> {
        self.request(ControlMethod::SettingsGet, Map::new(), None)
    }

    /// Ask the running host what it will do with one runtime-scoped setting.
    /// The response carries `applied` / `requires_restart`; a caller must
    /// render that verdict instead of assuming the value took effect.
    pub fn settings_set(&mut self, key: &str, value: &str) -> Result<Value, ControlClientError> {
        let mut payload = Map::new();
        payload.insert("key".into(), Value::String(key.to_string()));
        payload.insert("value".into(), Value::String(value.to_string()));
        self.request(ControlMethod::SettingsSet, payload, None)
    }

    pub fn grants(&mut self) -> Result<Value, ControlClientError> {
        self.request(ControlMethod::GrantsGet, Map::new(), None)
    }

    /// Approve or deny one pending approval. Without this the control plane can
    /// list an approval and never resolve it, so an effectful tool call waits
    /// out its TTL. `reason` is stored with the durable decision.
    pub fn grants_decide(
        &mut self,
        approval_id: &str,
        approved: bool,
        reason: Option<&str>,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = Map::new();
        payload.insert("approval_id".into(), Value::String(approval_id.to_string()));
        payload.insert("approved".into(), Value::Bool(approved));
        if let Some(reason) = reason {
            payload.insert("reason".into(), Value::String(reason.to_string()));
        }
        self.request(ControlMethod::GrantsDecide, payload, Some(idempotency_key))
    }

    /// Durable model usage totals plus gateway counters. `task_id` scopes the
    /// durable part to one session; the gateway counters are process-local and
    /// always host-wide, because `GatewayMetrics` carries no labels.
    pub fn usage(&mut self, task_id: Option<&str>) -> Result<Value, ControlClientError> {
        let mut payload = Map::new();
        if let Some(task_id) = task_id {
            payload.insert("task_id".into(), Value::String(task_id.to_string()));
        }
        self.request(ControlMethod::UsageGet, payload, None)
    }

    // -- desktop V1 agent surface (`desktop/01-agent-runtime`) --------------

    pub fn agent_sessions_list(
        &mut self,
    ) -> Result<Vec<AgentSessionSummaryView>, ControlClientError> {
        let value = self.request(ControlMethod::AgentSessionsList, Map::new(), None)?;
        self.parse(value)
    }

    /// Create a session. `title`/`model` are presentation fields: the runtime
    /// accepts and ignores them (no durable column), the desktop core persists
    /// them app-side.
    pub fn agent_session_create(
        &mut self,
        workspace_root: Option<&str>,
        title: Option<&str>,
        model: Option<&str>,
        idempotency_key: &str,
    ) -> Result<AgentSessionDetailView, ControlClientError> {
        let mut payload = Map::new();
        if let Some(root) = workspace_root {
            payload.insert("workspace_root".into(), Value::String(root.to_string()));
        }
        if let Some(title) = title {
            payload.insert("title".into(), Value::String(title.to_string()));
        }
        if let Some(model) = model {
            payload.insert("model".into(), Value::String(model.to_string()));
        }
        let value = self.request(
            ControlMethod::AgentSessionCreate,
            payload,
            Some(idempotency_key),
        )?;
        self.parse(value)
    }

    pub fn agent_session_get(
        &mut self,
        session_id: &str,
    ) -> Result<AgentSessionDetailView, ControlClientError> {
        let value = self.request(
            ControlMethod::AgentSessionGet,
            task_payload(session_id),
            None,
        )?;
        self.parse(value)
    }

    /// Archive (soft delete) one session.
    pub fn agent_session_delete(
        &mut self,
        session_id: &str,
        idempotency_key: &str,
    ) -> Result<DeletedView, ControlClientError> {
        let value = self.request(
            ControlMethod::AgentSessionDelete,
            task_payload(session_id),
            Some(idempotency_key),
        )?;
        self.parse(value)
    }

    pub fn agent_messages_list(
        &mut self,
        session_id: &str,
        before: Option<&str>,
        limit: Option<u64>,
    ) -> Result<AgentMessagePageView, ControlClientError> {
        let mut payload = task_payload(session_id);
        if let Some(before) = before {
            payload.insert("before".into(), Value::String(before.to_string()));
        }
        if let Some(limit) = limit {
            payload.insert("limit".into(), Value::from(limit));
        }
        let value = self.request(ControlMethod::AgentMessagesList, payload, None)?;
        self.parse(value)
    }

    /// Submit a user message as a durable turn and start the execution worker.
    pub fn agent_message_send(
        &mut self,
        session_id: &str,
        text: &str,
        idempotency_key: &str,
    ) -> Result<SentTurnView, ControlClientError> {
        let mut payload = task_payload(session_id);
        payload.insert("text".into(), Value::String(text.to_string()));
        let value = self.request(
            ControlMethod::AgentMessageSend,
            payload,
            Some(idempotency_key),
        )?;
        self.parse(value)
    }

    pub fn agent_turn_cancel(
        &mut self,
        session_id: &str,
        turn_id: Option<&str>,
        reason: Option<&str>,
        idempotency_key: &str,
    ) -> Result<CancelledView, ControlClientError> {
        let mut payload = task_payload(session_id);
        if let Some(turn_id) = turn_id {
            payload.insert("turn_id".into(), Value::String(turn_id.to_string()));
        }
        if let Some(reason) = reason {
            payload.insert("reason".into(), Value::String(reason.to_string()));
        }
        let value = self.request(
            ControlMethod::AgentTurnCancel,
            payload,
            Some(idempotency_key),
        )?;
        self.parse(value)
    }

    pub fn agent_subagents_list(
        &mut self,
        session_id: &str,
    ) -> Result<Vec<SubAgentNodeView>, ControlClientError> {
        let value = self.request(
            ControlMethod::AgentSubagentsList,
            task_payload(session_id),
            None,
        )?;
        self.parse(value)
    }

    pub fn agent_subagent_get(
        &mut self,
        session_id: &str,
        subagent_id: &str,
    ) -> Result<SubAgentDetailView, ControlClientError> {
        let mut payload = task_payload(session_id);
        payload.insert("subagent_id".into(), Value::String(subagent_id.to_string()));
        let value = self.request(ControlMethod::AgentSubagentGet, payload, None)?;
        self.parse(value)
    }

    /// Todos are not a durable concept in this runtime; the host answers
    /// `CapabilityUnsupported`. Kept typed so a caller cannot mistake the
    /// refusal for an empty list.
    pub fn agent_todos_list(&mut self, session_id: &str) -> Result<Value, ControlClientError> {
        self.request(
            ControlMethod::AgentTodosList,
            task_payload(session_id),
            None,
        )
    }

    pub fn agent_tools_list(
        &mut self,
        session_id: &str,
    ) -> Result<Vec<ToolInvocationView>, ControlClientError> {
        let value = self.request(
            ControlMethod::AgentToolsList,
            task_payload(session_id),
            None,
        )?;
        self.parse(value)
    }

    pub fn agent_logs_list(
        &mut self,
        session_id: &str,
        after_seq: Option<u64>,
        limit: Option<u64>,
    ) -> Result<Vec<LogEntryView>, ControlClientError> {
        let mut payload = task_payload(session_id);
        if let Some(after) = after_seq {
            payload.insert("after_seq".into(), Value::from(after));
        }
        if let Some(limit) = limit {
            payload.insert("limit".into(), Value::from(limit));
        }
        let value = self.request(ControlMethod::AgentLogsList, payload, None)?;
        self.parse(value)
    }

    pub fn agent_usage_get(
        &mut self,
        session_id: &str,
    ) -> Result<AgentUsageView, ControlClientError> {
        let value = self.request(ControlMethod::AgentUsageGet, task_payload(session_id), None)?;
        self.parse(value)
    }

    pub fn agent_events_poll(
        &mut self,
        session_id: &str,
        after_seq: Option<u64>,
    ) -> Result<Vec<DesktopEventView>, ControlClientError> {
        let mut payload = task_payload(session_id);
        if let Some(after) = after_seq {
            payload.insert("after_seq".into(), Value::from(after));
        }
        let value = self.request(ControlMethod::AgentEventsPoll, payload, None)?;
        self.parse(value)
    }

    /// Store a provider credential in the OS credential manager. The value is
    /// write-only: the response never contains it.
    pub fn credential_put(
        &mut self,
        provider: &str,
        secret: &str,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = Map::new();
        payload.insert("provider".into(), Value::String(provider.to_string()));
        payload.insert("secret".into(), Value::String(secret.to_string()));
        self.request(ControlMethod::CredentialPut, payload, Some(idempotency_key))
    }

    /// Presence/backend of a provider credential (never the value).
    pub fn credential_status(&mut self, provider: &str) -> Result<Value, ControlClientError> {
        let mut payload = Map::new();
        payload.insert("provider".into(), Value::String(provider.to_string()));
        self.request(ControlMethod::CredentialStatus, payload, None)
    }

    /// Remove a provider credential (idempotent).
    pub fn credential_delete(
        &mut self,
        provider: &str,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = Map::new();
        payload.insert("provider".into(), Value::String(provider.to_string()));
        self.request(
            ControlMethod::CredentialDelete,
            payload,
            Some(idempotency_key),
        )
    }

    pub fn emergency_stop(
        &mut self,
        reason: Option<&str>,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = Map::new();
        if let Some(reason) = reason {
            payload.insert("reason".into(), Value::String(reason.to_string()));
        }
        self.request(ControlMethod::EmergencyStop, payload, Some(idempotency_key))
    }

    /// Configured integration capabilities and their real health state.
    pub fn integration_status(
        &mut self,
        integration_id: Option<&str>,
    ) -> Result<Value, ControlClientError> {
        let mut payload = Map::new();
        if let Some(integration_id) = integration_id {
            payload.insert(
                "integration_id".into(),
                Value::String(integration_id.to_string()),
            );
        }
        self.request(ControlMethod::IntegrationStatus, payload, None)
    }

    /// Dispatch one integration tool through the production gate.
    #[allow(clippy::too_many_arguments)]
    pub fn integration_dispatch(
        &mut self,
        tool: &str,
        arguments: Value,
        generation: Option<u64>,
        operation_id: Option<&str>,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = Map::new();
        payload.insert("tool".into(), Value::String(tool.to_string()));
        payload.insert("arguments".into(), arguments);
        if let Some(generation) = generation {
            payload.insert("generation".into(), Value::from(generation));
        }
        if let Some(operation_id) = operation_id {
            payload.insert(
                "operation_id".into(),
                Value::String(operation_id.to_string()),
            );
        }
        self.request(
            ControlMethod::IntegrationDispatch,
            payload,
            Some(idempotency_key),
        )
    }

    /// Durable operation + receipt read-back.
    pub fn integration_get(&mut self, operation_id: &str) -> Result<Value, ControlClientError> {
        let mut payload = Map::new();
        payload.insert(
            "operation_id".into(),
            Value::String(operation_id.to_string()),
        );
        self.request(ControlMethod::IntegrationGet, payload, None)
    }

    /// Resolve an interrupted integration operation from durable evidence.
    pub fn integration_reconcile(
        &mut self,
        operation_id: &str,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = Map::new();
        payload.insert(
            "operation_id".into(),
            Value::String(operation_id.to_string()),
        );
        self.request(
            ControlMethod::IntegrationReconcile,
            payload,
            Some(idempotency_key),
        )
    }

    /// Open a sub-agent delegation plan for a session.
    ///
    /// `tasks` is the plan: one entry per task, each with `task_id`, `goal`, an
    /// optional `parent` and an optional `role`. The workers outlive this request
    /// — read [`ControlClient::delegation_get`] until the run settles.
    #[allow(clippy::too_many_arguments)]
    pub fn delegation_submit(
        &mut self,
        session_id: &str,
        tasks: Value,
        workspace_root: Option<&str>,
        max_workers: Option<u32>,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = Map::new();
        payload.insert("task_id".into(), Value::String(session_id.to_string()));
        payload.insert("tasks".into(), tasks);
        if let Some(root) = workspace_root {
            payload.insert("workspace_root".into(), Value::String(root.to_string()));
        }
        if let Some(max_workers) = max_workers {
            payload.insert("max_workers".into(), Value::from(max_workers));
        }
        self.request(
            ControlMethod::DelegationSubmit,
            payload,
            Some(idempotency_key),
        )
    }

    /// The delegation view: the live one while this process owns the session's
    /// runtime, the durable one otherwise.
    pub fn delegation_get(&mut self, session_id: &str) -> Result<Value, ControlClientError> {
        self.delegation_get_view(session_id, false)
    }

    /// [`ControlClient::delegation_get`], with `durable` forcing the SQLite read
    /// even while a live runtime exists — which is how a caller compares the two.
    pub fn delegation_get_view(
        &mut self,
        session_id: &str,
        durable: bool,
    ) -> Result<Value, ControlClientError> {
        let mut payload = Map::new();
        payload.insert("task_id".into(), Value::String(session_id.to_string()));
        if durable {
            payload.insert("durable".into(), Value::Bool(true));
        }
        self.request(ControlMethod::DelegationGet, payload, None)
    }

    /// Request cancellation of a whole worker tree. Signals, never transitions.
    pub fn delegation_cancel(
        &mut self,
        session_id: &str,
        root_task_id: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = Map::new();
        payload.insert("task_id".into(), Value::String(session_id.to_string()));
        payload.insert(
            "root_task_id".into(),
            Value::String(root_task_id.to_string()),
        );
        self.request(ControlMethod::DelegationCancel, payload, None)
    }

    /// Router telemetry dashboard over `window_hours` (host default 24h,
    /// clamped 1..=168 by the host).
    pub fn router_dashboard_get(
        &mut self,
        window_hours: Option<u32>,
    ) -> Result<Value, ControlClientError> {
        let mut payload = Map::new();
        if let Some(hours) = window_hours {
            payload.insert("window_hours".into(), Value::from(hours));
        }
        self.request(ControlMethod::RouterDashboardGet, payload, None)
    }

    /// Provider health entries from the shared provider-health store.
    pub fn router_health_get(&mut self) -> Result<Value, ControlClientError> {
        self.request(ControlMethod::RouterHealthGet, Map::new(), None)
    }

    /// Durable logical requests, newest first, optionally filtered.
    pub fn router_requests_list(
        &mut self,
        provider_id: Option<&str>,
        model: Option<&str>,
        result: Option<&str>,
        session_id: Option<&str>,
        limit: Option<u32>,
    ) -> Result<Value, ControlClientError> {
        let mut payload = Map::new();
        for (key, value) in [
            ("provider_id", provider_id),
            ("model", model),
            ("result", result),
            ("session_id", session_id),
        ] {
            if let Some(value) = value {
                payload.insert(key.into(), Value::String(value.to_string()));
            }
        }
        if let Some(limit) = limit {
            payload.insert("limit".into(), Value::from(limit));
        }
        self.request(ControlMethod::RouterRequestsList, payload, None)
    }

    /// One durable request with its attempt chain and previews.
    pub fn router_request_get(&mut self, request_id: &str) -> Result<Value, ControlClientError> {
        let mut payload = Map::new();
        payload.insert("request_id".into(), Value::String(request_id.to_string()));
        self.request(ControlMethod::RouterRequestGet, payload, None)
    }
}

fn task_payload(task_id: &str) -> Map<String, Value> {
    let mut payload = Map::new();
    payload.insert("task_id".into(), Value::String(task_id.to_string()));
    payload
}
