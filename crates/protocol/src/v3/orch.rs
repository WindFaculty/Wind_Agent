//! Orchestration protocol surface (DOC-AUTO-004 · TASK-ORCH-002): runs, tasks,
//! dispatches, workers, messages and gates. This phase registers the protocol
//! types, methods and notification only; the store and handlers land in later
//! phases.
//!
//! The host generates ids with the prefixes `run_`, `task_`, `disp_`, `msg_`
//! and `gate_`. `OrchTask::attempt` counts the dispatches created so far and
//! starts at 0. Messages are plain FIFO by `(created_ms, id)`; there is no
//! priority field. Action RPCs deduplicate on `request_id`; a coordinator tool
//! passes its own `tool_call_id` there.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::common::*;

pub const ORCH_RUN_LIST: &str = "orch/run.list";
pub const ORCH_RUN_GET: &str = "orch/run.get";
pub const ORCH_TASK_LIST: &str = "orch/task.list";
pub const ORCH_WORKER_STOP: &str = "orch/worker.stop";
pub const ORCH_WORKER_ABANDON: &str = "orch/worker.abandon";
pub const ORCH_WORKER_RETRY: &str = "orch/worker.retry";
pub const ORCH_GATE_RESOLVE: &str = "orch/gate.resolve";
pub const ORCH_MESSAGE_REPLY: &str = "orch/message.reply";
pub const ORCH_MESSAGE_LIST: &str = "orch/message.list";

pub const ORCH_UPDATE: &str = "orch/update";

// Mirrors `string_id!` in `common.rs` (that macro is not exported); keep the
// expansion identical so orch ids behave like every other v3 id.
macro_rules! orch_string_id {
    ($name:ident) => {
        #[derive(
            Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
        )]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            #[must_use]
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_string())
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(&self.0)
            }
        }
    };
}

orch_string_id!(OrchRunId);
orch_string_id!(OrchTaskId);
orch_string_id!(OrchDispatchId);
orch_string_id!(OrchMessageId);
orch_string_id!(OrchGateId);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchTaskState {
    Pending,
    Ready,
    Dispatched,
    Completed,
    Failed,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchDispatchState {
    Pending,
    Dispatched,
    Completed,
    Failed,
    CircuitBroken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchWorkerState {
    Starting,
    Ready,
    StartUnknown,
    Stopping,
    StopUnknown,
    Succeeded,
    Failed,
    Stopped,
    Abandoned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchGateState {
    Pending,
    Resolved,
    Timeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchMessageKind {
    WorkerDone,
    Question,
    Answer,
    Escalation,
    Status,
    Gate,
    Stuck,
    Approval,
}

/// Structured decision for an orchestration worker approval (PH11). Sent as
/// `decision` on `orch_reply` / `orch/message.reply`; never parsed from body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchApprovalDecision {
    Allow,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchOutcome {
    Succeeded,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchIsolation {
    Shared,
    Worktree,
}

/// Task kind (PH22): company tasks reuse the orchestration task table and
/// distinguish work, independent review and CEO synthesis tasks. Older tasks
/// deserialize as `work`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchTaskKind {
    #[default]
    Work,
    Review,
    Synthesis,
}

/// One orchestration run (a coordinator session's DAG of tasks).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchRun {
    pub id: OrchRunId,
    pub objective: String,
    pub coordinator_session_id: SessionId,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
}

/// One task in a run's DAG.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchTask {
    pub id: OrchTaskId,
    pub run_id: OrchRunId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub parent_id: Option<OrchTaskId>,
    #[serde(default)]
    pub kind: OrchTaskKind,
    pub title: String,
    pub spec: String,
    pub deps: Vec<OrchTaskId>,
    pub state: OrchTaskState,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub result: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub note: Option<String>,
    /// Number of dispatches created for this task so far; starts at 0.
    pub attempt: SafeU64,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
}

/// One dispatch of a task to a worker (a retry points back via `retry_of`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchDispatch {
    pub id: OrchDispatchId,
    pub run_id: OrchRunId,
    pub task_id: OrchTaskId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub retry_of: Option<OrchDispatchId>,
    pub state: OrchDispatchState,
    pub worker: OrchWorker,
    pub depth: SafeU64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub outcome: Option<OrchOutcome>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub summary: Option<String>,
    pub files_modified: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub changeset_id: Option<ChangeSetId>,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
}

/// The worker a dispatch runs on. `agent` is `internal`, `codex`,
/// `claude_code` or `acp:<name>`; the host validates it, so it stays a string
/// on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchWorker {
    pub agent: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub model_ref: Option<ModelRef>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub effort: Option<String>,
    /// Loại việc (`code`, `web`, `docs`, `desktop`, `media`); không có thì
    /// worker giữ hành vi mặc định.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub kind: Option<String>,
    pub isolation: OrchIsolation,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub worktree_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub session_id: Option<SessionId>,
    pub state: OrchWorkerState,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub last_error: Option<String>,
}

/// One message in a run's mailbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchMessage {
    pub id: OrchMessageId,
    pub run_id: OrchRunId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub dispatch_id: Option<OrchDispatchId>,
    pub kind: OrchMessageKind,
    /// Sender: `agent:<worker>`, `coordinator`, `human` or `system`
    /// (host-generated only, e.g. escalation/stuck; never accepted from a tool).
    #[serde(rename = "from")]
    pub r#from: String,
    /// Recipient: `run:<id>`, `dispatch:<id>`, `@all`, `@idle` or `@<agent>`.
    pub to: String,
    pub subject: String,
    pub body: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub thread_id: Option<String>,
    pub created_ms: SafeU64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub delivered_ms: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub acknowledged_ms: Option<SafeU64>,
}

/// One question a worker or the run raises for the human/coordinator to
/// resolve.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchGate {
    pub id: OrchGateId,
    pub run_id: OrchRunId,
    pub task_id: OrchTaskId,
    pub question: String,
    pub options: Vec<String>,
    pub state: OrchGateState,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub resolution: Option<String>,
    pub created_ms: SafeU64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub resolved_ms: Option<SafeU64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchRunListParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchRunListResult {
    pub runs: Vec<OrchRun>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchRunGetParams {
    pub run_id: OrchRunId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchRunGetResult {
    pub run: OrchRun,
    pub tasks: Vec<OrchTask>,
    pub dispatches: Vec<OrchDispatch>,
    pub gates: Vec<OrchGate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchTaskListParams {
    pub run_id: OrchRunId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub state: Option<OrchTaskState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchTaskListResult {
    pub tasks: Vec<OrchTask>,
}

/// `request_id` is generated by the client to deduplicate the action; a
/// repeated id returns the original receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchWorkerStopParams {
    pub dispatch_id: OrchDispatchId,
    pub request_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchWorkerStopResult {
    pub dispatch: OrchDispatch,
}

/// `request_id` is generated by the client to deduplicate the action; a
/// repeated id returns the original receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchWorkerRetryParams {
    pub dispatch_id: OrchDispatchId,
    pub request_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchWorkerRetryResult {
    pub dispatch: OrchDispatch,
}

/// `request_id` is generated by the client to deduplicate the action; a
/// repeated id returns the original receipt.
///
/// Fences a worker whose start/stop outcome is unknown (`start_unknown` /
/// `stop_unknown`) into `abandoned`; `orch/worker.retry` is not used for this.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchWorkerAbandonParams {
    pub dispatch_id: OrchDispatchId,
    pub request_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchWorkerAbandonResult {
    pub dispatch: OrchDispatch,
}

/// `request_id` is generated by the client to deduplicate the action; a
/// repeated id returns the original receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchGateResolveParams {
    pub gate_id: OrchGateId,
    pub resolution: String,
    pub request_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchGateResolveResult {
    pub gate: OrchGate,
}

/// `request_id` is generated by the client to deduplicate the action; a
/// repeated id returns the original receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchMessageReplyParams {
    pub message_id: OrchMessageId,
    pub body: String,
    pub request_id: String,
    /// Required when the original message is a host `approval`; must be absent
    /// for `question` messages (PH11).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub decision: Option<OrchApprovalDecision>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchMessageReplyResult {
    pub message: OrchMessage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchMessageListParams {
    pub run_id: OrchRunId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub unread_only: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchMessageListResult {
    pub messages: Vec<OrchMessage>,
}

/// One change pushed over `orch/update`. Tagged with `type`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum OrchChange {
    RunUpserted { run: OrchRun },
    TaskUpserted { task: OrchTask },
    DispatchUpserted { dispatch: OrchDispatch },
    MessageAdded { message: OrchMessage },
    GateUpserted { gate: OrchGate },
}

/// Host-to-UI notification: an orchestration run changed (DOC-AUTO-004 PH02).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchUpdateNotification {
    pub run_id: OrchRunId,
    pub change: OrchChange,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::v3::{ClientMethod, capability_for};

    fn round_trip<T>(value: &T)
    where
        T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
    {
        let encoded = serde_json::to_value(value).expect("serializes");
        let decoded: T = serde_json::from_value(encoded).expect("round-trip deserializes");
        assert_eq!(&decoded, value);
    }

    fn rejects_unknown_field<T>(value: &T)
    where
        T: serde::Serialize + serde::de::DeserializeOwned + std::fmt::Debug,
    {
        let mut encoded = serde_json::to_value(value).expect("serializes");
        encoded
            .as_object_mut()
            .expect("strict DTO serializes as an object")
            .insert("__unexpected_orch_field".to_string(), json!(true));
        assert!(
            serde_json::from_value::<T>(encoded).is_err(),
            "{} must reject unknown fields",
            std::any::type_name::<T>()
        );
    }

    fn model(provider: &str, model: &str) -> ModelRef {
        ModelRef {
            provider_id: ProviderId::from(provider),
            model_id: ModelId::from(model),
        }
    }

    fn sample_run() -> OrchRun {
        OrchRun {
            id: OrchRunId::from("run_1"),
            objective: "Ship orchestration".to_string(),
            coordinator_session_id: SessionId::from("sess-coord"),
            created_ms: SafeU64::new(1_700_000_000_000),
            updated_ms: SafeU64::new(1_700_000_001_000),
        }
    }

    fn sample_worker() -> OrchWorker {
        OrchWorker {
            agent: "acp:opencode".to_string(),
            model_ref: Some(model("openrouter", "flint")),
            effort: Some("high".to_string()),
            kind: None,
            isolation: OrchIsolation::Worktree,
            worktree_id: Some("wt-1".to_string()),
            session_id: Some(SessionId::from("sess-worker")),
            state: OrchWorkerState::Ready,
            last_error: None,
        }
    }

    fn sample_task() -> OrchTask {
        OrchTask {
            id: OrchTaskId::from("task_1"),
            run_id: OrchRunId::from("run_1"),
            parent_id: Some(OrchTaskId::from("task_0")),
            kind: OrchTaskKind::Review,
            title: "Add protocol types".to_string(),
            spec: "Define the orch v3 surface".to_string(),
            deps: vec![OrchTaskId::from("task_0")],
            state: OrchTaskState::Ready,
            result: Some("done".to_string()),
            note: Some("working".to_string()),
            attempt: SafeU64::new(1),
            created_ms: SafeU64::new(1_700_000_000_000),
            updated_ms: SafeU64::new(1_700_000_001_000),
        }
    }

    fn sample_dispatch() -> OrchDispatch {
        OrchDispatch {
            id: OrchDispatchId::from("disp_1"),
            run_id: OrchRunId::from("run_1"),
            task_id: OrchTaskId::from("task_1"),
            retry_of: Some(OrchDispatchId::from("disp_0")),
            state: OrchDispatchState::Dispatched,
            worker: sample_worker(),
            depth: SafeU64::new(1),
            outcome: Some(OrchOutcome::Succeeded),
            summary: Some("all tests pass".to_string()),
            files_modified: vec!["crates/protocol/src/v3/orch.rs".to_string()],
            changeset_id: Some(ChangeSetId::from("cs-1")),
            created_ms: SafeU64::new(1_700_000_000_000),
            updated_ms: SafeU64::new(1_700_000_001_000),
        }
    }

    fn sample_message() -> OrchMessage {
        OrchMessage {
            id: OrchMessageId::from("msg_1"),
            run_id: OrchRunId::from("run_1"),
            dispatch_id: Some(OrchDispatchId::from("disp_1")),
            kind: OrchMessageKind::WorkerDone,
            r#from: "worker".to_string(),
            to: "coordinator".to_string(),
            subject: "Task done".to_string(),
            body: "Finished task_1".to_string(),
            thread_id: Some("thread-1".to_string()),
            created_ms: SafeU64::new(1_700_000_000_000),
            delivered_ms: Some(SafeU64::new(1_700_000_000_500)),
            acknowledged_ms: Some(SafeU64::new(1_700_000_000_800)),
        }
    }

    fn sample_gate() -> OrchGate {
        OrchGate {
            id: OrchGateId::from("gate_1"),
            run_id: OrchRunId::from("run_1"),
            task_id: OrchTaskId::from("task_1"),
            question: "Which branch?".to_string(),
            options: vec!["main".to_string(), "feature".to_string()],
            state: OrchGateState::Pending,
            resolution: Some("main".to_string()),
            created_ms: SafeU64::new(1_700_000_000_000),
            resolved_ms: Some(SafeU64::new(1_700_000_001_000)),
        }
    }

    #[test]
    fn orch_ids_are_transparent_strings() {
        assert_eq!(
            serde_json::to_value(OrchRunId::from("run_1")).expect("serializes"),
            json!("run_1")
        );
        assert_eq!(
            serde_json::from_value::<OrchTaskId>(json!("task_1")).expect("deserializes"),
            OrchTaskId::from("task_1")
        );
        assert_eq!(
            serde_json::to_value(OrchDispatchId::from("disp_1")).expect("serializes"),
            json!("disp_1")
        );
        assert_eq!(
            serde_json::from_value::<OrchMessageId>(json!("msg_1")).expect("deserializes"),
            OrchMessageId::from("msg_1")
        );
        assert_eq!(
            serde_json::to_value(OrchGateId::new("gate_1")).expect("serializes"),
            json!("gate_1")
        );
        assert_eq!(OrchRunId::from("run_1").as_str(), "run_1");
        assert_eq!(OrchTaskId::from("task_1").to_string(), "task_1");
    }

    #[test]
    fn orch_enums_round_trip_snake_case() {
        fn check<T>(cases: &[(T, &str)])
        where
            T: Copy + serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
        {
            for (value, wire) in cases {
                assert_eq!(
                    &serde_json::to_value(value).expect("serializes"),
                    &json!(wire)
                );
                assert_eq!(
                    &serde_json::from_value::<T>(json!(wire)).expect("deserializes"),
                    value
                );
            }
        }

        check(&[
            (OrchTaskState::Pending, "pending"),
            (OrchTaskState::Ready, "ready"),
            (OrchTaskState::Dispatched, "dispatched"),
            (OrchTaskState::Completed, "completed"),
            (OrchTaskState::Failed, "failed"),
            (OrchTaskState::Blocked, "blocked"),
        ]);
        check(&[
            (OrchDispatchState::Pending, "pending"),
            (OrchDispatchState::Dispatched, "dispatched"),
            (OrchDispatchState::Completed, "completed"),
            (OrchDispatchState::Failed, "failed"),
            (OrchDispatchState::CircuitBroken, "circuit_broken"),
        ]);
        check(&[
            (OrchWorkerState::Starting, "starting"),
            (OrchWorkerState::Ready, "ready"),
            (OrchWorkerState::StartUnknown, "start_unknown"),
            (OrchWorkerState::Stopping, "stopping"),
            (OrchWorkerState::StopUnknown, "stop_unknown"),
            (OrchWorkerState::Succeeded, "succeeded"),
            (OrchWorkerState::Failed, "failed"),
            (OrchWorkerState::Stopped, "stopped"),
            (OrchWorkerState::Abandoned, "abandoned"),
        ]);
        check(&[
            (OrchGateState::Pending, "pending"),
            (OrchGateState::Resolved, "resolved"),
            (OrchGateState::Timeout, "timeout"),
        ]);
        check(&[
            (OrchMessageKind::WorkerDone, "worker_done"),
            (OrchMessageKind::Question, "question"),
            (OrchMessageKind::Answer, "answer"),
            (OrchMessageKind::Escalation, "escalation"),
            (OrchMessageKind::Status, "status"),
            (OrchMessageKind::Gate, "gate"),
            (OrchMessageKind::Stuck, "stuck"),
            (OrchMessageKind::Approval, "approval"),
        ]);
        check(&[
            (OrchOutcome::Succeeded, "succeeded"),
            (OrchOutcome::Failed, "failed"),
        ]);
        check(&[
            (OrchIsolation::Shared, "shared"),
            (OrchIsolation::Worktree, "worktree"),
        ]);

        assert!(serde_json::from_value::<OrchTaskState>(json!("unknown")).is_err());
    }

    #[test]
    fn orch_structs_round_trip_and_reject_unknown_fields() {
        round_trip(&sample_run());
        round_trip(&sample_task());
        round_trip(&sample_dispatch());
        round_trip(&sample_worker());
        round_trip(&sample_message());
        round_trip(&sample_gate());

        // Optional fields may be omitted entirely.
        let minimal_task: OrchTask = serde_json::from_value(json!({
            "id": "task_1",
            "run_id": "run_1",
            "title": "Minimal",
            "spec": "No optional fields",
            "deps": [],
            "state": "pending",
            "attempt": 0,
            "created_ms": 1,
            "updated_ms": 2
        }))
        .expect("minimal task");
        assert!(minimal_task.parent_id.is_none());
        assert!(minimal_task.result.is_none());
        assert!(minimal_task.note.is_none());
        round_trip(&minimal_task);

        let minimal_dispatch: OrchDispatch = serde_json::from_value(json!({
            "id": "disp_1",
            "run_id": "run_1",
            "task_id": "task_1",
            "state": "pending",
            "worker": { "agent": "internal", "isolation": "shared", "state": "starting" },
            "depth": 0,
            "files_modified": [],
            "created_ms": 1,
            "updated_ms": 2
        }))
        .expect("minimal dispatch");
        assert!(minimal_dispatch.retry_of.is_none());
        assert!(minimal_dispatch.worker.model_ref.is_none());
        round_trip(&minimal_dispatch);

        let minimal_message: OrchMessage = serde_json::from_value(json!({
            "id": "msg_1",
            "run_id": "run_1",
            "kind": "question",
            "from": "worker",
            "to": "coordinator",
            "subject": "Need input",
            "body": "Which branch?",
            "created_ms": 1
        }))
        .expect("minimal message");
        assert!(minimal_message.dispatch_id.is_none());
        assert!(minimal_message.delivered_ms.is_none());
        assert!(minimal_message.acknowledged_ms.is_none());
        round_trip(&minimal_message);

        let minimal_gate: OrchGate = serde_json::from_value(json!({
            "id": "gate_1",
            "run_id": "run_1",
            "task_id": "task_1",
            "question": "Which branch?",
            "options": [],
            "state": "timeout",
            "created_ms": 1
        }))
        .expect("minimal gate");
        assert!(minimal_gate.resolution.is_none());
        assert!(minimal_gate.resolved_ms.is_none());
        round_trip(&minimal_gate);

        // Strict DTOs: unknown fields are rejected.
        rejects_unknown_field(&sample_run());
        rejects_unknown_field(&sample_task());
        rejects_unknown_field(&sample_dispatch());
        rejects_unknown_field(&sample_worker());
        rejects_unknown_field(&sample_message());
        rejects_unknown_field(&sample_gate());

        // Optional fields reject `null`; absent is the only "none".
        assert!(
            serde_json::from_value::<OrchTask>(json!({
                "id": "task_1",
                "run_id": "run_1",
                "parent_id": null,
                "title": "Null parent",
                "spec": "x",
                "deps": [],
                "state": "pending",
                "attempt": 0,
                "created_ms": 1,
                "updated_ms": 2
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<OrchWorker>(json!({
                "agent": "internal",
                "isolation": "shared",
                "state": "ready",
                "last_error": null
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<OrchGate>(json!({
                "id": "gate_1",
                "run_id": "run_1",
                "task_id": "task_1",
                "question": "Q",
                "options": [],
                "state": "pending",
                "resolution": null,
                "created_ms": 1
            }))
            .is_err()
        );
    }

    #[test]
    fn orch_rpc_params_and_results_round_trip_through_serde() {
        let run = sample_run();
        let task = sample_task();
        let dispatch = sample_dispatch();
        let message = sample_message();
        let gate = sample_gate();

        round_trip(&OrchRunListParams {});
        round_trip(&OrchRunListResult {
            runs: vec![run.clone()],
        });
        round_trip(&OrchRunGetParams {
            run_id: OrchRunId::from("run_1"),
        });
        round_trip(&OrchRunGetResult {
            run: run.clone(),
            tasks: vec![task.clone()],
            dispatches: vec![dispatch.clone()],
            gates: vec![gate.clone()],
        });
        round_trip(&OrchTaskListParams {
            run_id: OrchRunId::from("run_1"),
            state: Some(OrchTaskState::Ready),
        });
        round_trip(&OrchTaskListParams {
            run_id: OrchRunId::from("run_1"),
            state: None,
        });
        round_trip(&OrchTaskListResult {
            tasks: vec![task.clone()],
        });
        round_trip(&OrchWorkerStopParams {
            dispatch_id: OrchDispatchId::from("disp_1"),
            request_id: "req-1".to_string(),
        });
        round_trip(&OrchWorkerStopResult {
            dispatch: dispatch.clone(),
        });
        round_trip(&OrchWorkerRetryParams {
            dispatch_id: OrchDispatchId::from("disp_1"),
            request_id: "req-2".to_string(),
        });
        round_trip(&OrchWorkerRetryResult {
            dispatch: dispatch.clone(),
        });
        round_trip(&OrchWorkerAbandonParams {
            dispatch_id: OrchDispatchId::from("disp_1"),
            request_id: "req-5".to_string(),
        });
        round_trip(&OrchWorkerAbandonResult {
            dispatch: dispatch.clone(),
        });
        round_trip(&OrchGateResolveParams {
            gate_id: OrchGateId::from("gate_1"),
            resolution: "main".to_string(),
            request_id: "req-3".to_string(),
        });
        round_trip(&OrchGateResolveResult { gate: gate.clone() });
        round_trip(&OrchMessageReplyParams {
            message_id: OrchMessageId::from("msg_1"),
            body: "Use main".to_string(),
            request_id: "req-4".to_string(),
            decision: None,
        });
        round_trip(&OrchMessageReplyParams {
            message_id: OrchMessageId::from("msg_1"),
            body: "ok".to_string(),
            request_id: "req-5".to_string(),
            decision: Some(OrchApprovalDecision::Allow),
        });
        assert_eq!(
            serde_json::to_value(OrchApprovalDecision::Deny).unwrap(),
            serde_json::json!("deny")
        );
        round_trip(&OrchMessageReplyResult {
            message: message.clone(),
        });
        round_trip(&OrchMessageListParams {
            run_id: OrchRunId::from("run_1"),
            unread_only: Some(true),
        });
        round_trip(&OrchMessageListParams {
            run_id: OrchRunId::from("run_1"),
            unread_only: None,
        });
        round_trip(&OrchMessageListResult {
            messages: vec![message],
        });

        // Strict DTOs: unknown fields are rejected.
        rejects_unknown_field(&OrchRunListParams {});
        rejects_unknown_field(&OrchRunListResult {
            runs: vec![run.clone()],
        });
        rejects_unknown_field(&OrchRunGetParams {
            run_id: OrchRunId::from("run_1"),
        });
        rejects_unknown_field(&OrchRunGetResult {
            run,
            tasks: vec![task.clone()],
            dispatches: vec![dispatch.clone()],
            gates: vec![gate],
        });
        rejects_unknown_field(&OrchTaskListParams {
            run_id: OrchRunId::from("run_1"),
            state: None,
        });
        rejects_unknown_field(&OrchTaskListResult { tasks: vec![task] });
        rejects_unknown_field(&OrchWorkerStopParams {
            dispatch_id: OrchDispatchId::from("disp_1"),
            request_id: "req-1".to_string(),
        });
        rejects_unknown_field(&OrchWorkerStopResult {
            dispatch: dispatch.clone(),
        });
        rejects_unknown_field(&OrchWorkerRetryParams {
            dispatch_id: OrchDispatchId::from("disp_1"),
            request_id: "req-2".to_string(),
        });
        rejects_unknown_field(&OrchWorkerRetryResult {
            dispatch: dispatch.clone(),
        });
        rejects_unknown_field(&OrchWorkerAbandonParams {
            dispatch_id: OrchDispatchId::from("disp_1"),
            request_id: "req-5".to_string(),
        });
        rejects_unknown_field(&OrchWorkerAbandonResult {
            dispatch: dispatch.clone(),
        });
        rejects_unknown_field(&OrchGateResolveParams {
            gate_id: OrchGateId::from("gate_1"),
            resolution: "main".to_string(),
            request_id: "req-3".to_string(),
        });
        rejects_unknown_field(&OrchGateResolveResult {
            gate: sample_gate(),
        });
        rejects_unknown_field(&OrchMessageReplyParams {
            message_id: OrchMessageId::from("msg_1"),
            body: "Use main".to_string(),
            request_id: "req-4".to_string(),
            decision: None,
        });
        rejects_unknown_field(&OrchMessageReplyResult {
            message: sample_message(),
        });
        rejects_unknown_field(&OrchMessageListParams {
            run_id: OrchRunId::from("run_1"),
            unread_only: Some(true),
        });
        rejects_unknown_field(&OrchMessageListResult {
            messages: vec![sample_message()],
        });

        // Optional params: absent is fine, null is not.
        assert!(serde_json::from_value::<OrchTaskListParams>(json!({ "run_id": "run_1" })).is_ok());
        assert!(
            serde_json::from_value::<OrchTaskListParams>(json!({
                "run_id": "run_1",
                "state": null
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<OrchMessageListParams>(json!({ "run_id": "run_1" })).is_ok()
        );
        assert!(
            serde_json::from_value::<OrchMessageListParams>(json!({
                "run_id": "run_1",
                "unread_only": null
            }))
            .is_err()
        );
    }

    #[test]
    fn orch_change_is_tagged_and_update_notification_round_trips() {
        let cases = [
            (
                OrchChange::RunUpserted { run: sample_run() },
                "run_upserted",
            ),
            (
                OrchChange::TaskUpserted {
                    task: sample_task(),
                },
                "task_upserted",
            ),
            (
                OrchChange::DispatchUpserted {
                    dispatch: sample_dispatch(),
                },
                "dispatch_upserted",
            ),
            (
                OrchChange::MessageAdded {
                    message: sample_message(),
                },
                "message_added",
            ),
            (
                OrchChange::GateUpserted {
                    gate: sample_gate(),
                },
                "gate_upserted",
            ),
        ];
        for (change, tag) in &cases {
            let encoded = serde_json::to_value(change).expect("serializes");
            assert_eq!(encoded["type"], json!(tag));
            round_trip(change);
        }
        assert_eq!(cases.len(), 5);

        for (change, _) in cases {
            let notification = OrchUpdateNotification {
                run_id: OrchRunId::from("run_1"),
                change,
            };
            round_trip(&notification);
            rejects_unknown_field(&notification);
        }

        // Unknown tag or unknown payload field is rejected.
        assert!(
            serde_json::from_value::<OrchChange>(json!({
                "type": "task_removed",
                "task_id": "task_1"
            }))
            .is_err()
        );
        let mut extra = serde_json::to_value(&OrchChange::GateUpserted {
            gate: sample_gate(),
        })
        .expect("serializes");
        extra
            .as_object_mut()
            .expect("change object")
            .insert("__unexpected_orch_field".to_string(), json!(true));
        assert!(serde_json::from_value::<OrchChange>(extra).is_err());
    }

    #[test]
    fn orch_method_strings_map_in_both_directions() {
        for (method, wire) in [
            (ClientMethod::OrchRunList, ORCH_RUN_LIST),
            (ClientMethod::OrchRunGet, ORCH_RUN_GET),
            (ClientMethod::OrchTaskList, ORCH_TASK_LIST),
            (ClientMethod::OrchWorkerStop, ORCH_WORKER_STOP),
            (ClientMethod::OrchWorkerAbandon, ORCH_WORKER_ABANDON),
            (ClientMethod::OrchWorkerRetry, ORCH_WORKER_RETRY),
            (ClientMethod::OrchGateResolve, ORCH_GATE_RESOLVE),
            (ClientMethod::OrchMessageReply, ORCH_MESSAGE_REPLY),
            (ClientMethod::OrchMessageList, ORCH_MESSAGE_LIST),
        ] {
            assert_eq!(method.as_str(), wire);
            assert_eq!(
                wire,
                match method {
                    ClientMethod::OrchRunList => "orch/run.list",
                    ClientMethod::OrchRunGet => "orch/run.get",
                    ClientMethod::OrchTaskList => "orch/task.list",
                    ClientMethod::OrchWorkerStop => "orch/worker.stop",
                    ClientMethod::OrchWorkerAbandon => "orch/worker.abandon",
                    ClientMethod::OrchWorkerRetry => "orch/worker.retry",
                    ClientMethod::OrchGateResolve => "orch/gate.resolve",
                    ClientMethod::OrchMessageReply => "orch/message.reply",
                    ClientMethod::OrchMessageList => "orch/message.list",
                    _ => unreachable!(),
                }
            );
            assert_eq!(
                serde_json::to_value(method).expect("serializes"),
                json!(wire)
            );
            assert_eq!(
                serde_json::from_value::<ClientMethod>(json!(wire)).expect("deserializes"),
                method
            );
            assert_eq!(capability_for(method), "orch");
        }

        assert_eq!(ORCH_UPDATE, "orch/update");
    }
}
