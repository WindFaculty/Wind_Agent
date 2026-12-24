//! Builds the API v4 orchestration views from the durable rows, the live
//! executor pool and the cached session facts of the bridge.

use windagent_api_v4::ns::orchestration::{
    OrchestrationGate, OrchestrationGateState, OrchestrationMessage, OrchestrationMessageKind,
    OrchestrationRun, OrchestrationRunState, OrchestrationTask, OrchestrationTaskKind,
    OrchestrationTaskState, OrchestrationWorker, OrchestrationWorkerState, WorkerLogEntry,
    WorkerPlace,
};
use windagent_api_v4::ns::session::{FileChange, FileChangeKind, TokenUsage};
use windagent_api_v4::value::{
    ApprovalId, GateId, MessageId, ModelRef, OrchestrationRunId, SafeU64, TaskId, VmId, WorkerId,
};
use windagent_orchestration_api::OrchTaskKind;
use windagent_types::OrchRunId;

use super::super::{Bridge, convert};
use super::State;
use windagent_host_orchestration::orchestration::lifecycle::LifecycleError;
use windagent_host_orchestration::orchestration::orch_view::{
    OrchFileChange, OrchFileKind, OrchRunView, OrchRunViewState, OrchTaskView, OrchTaskViewState,
    OrchWorkerPlace, OrchWorkerView, OrchWorkerViewState, SessionFacts, read_run_and_tasks,
};

/// Everything of one run that API v4 shows in a snapshot or sends as events.
pub(super) struct Snapshot {
    pub run: OrchestrationRun,
    pub tasks: Vec<OrchestrationTask>,
    pub gates: Vec<OrchestrationGate>,
    pub messages: Vec<OrchestrationMessage>,
}

fn unknown_workspace() -> LifecycleError {
    LifecycleError {
        code: Box::new(windagent_types::ErrorCode::Internal),
        message: "run workspace is unknown".to_string(),
    }
}

/// Makes sure every worker session of the run has cached facts and a known
/// owner, reading a session log only the first time it is seen.
pub(super) async fn ensure_facts(
    bridge: &Bridge,
    state: &mut State,
    run_id: &OrchRunId,
) -> Result<(), LifecycleError> {
    let dispatches = bridge
        .state
        .work
        .list_orch_dispatches(run_id)
        .map_err(LifecycleError::from)?;
    for dispatch in dispatches {
        let Some(session_id) = dispatch.worker.session_id.clone() else {
            continue;
        };
        state.owners.insert(
            session_id.clone(),
            super::Owner {
                run_id: dispatch.run_id.clone(),
            },
        );
        if let std::collections::hash_map::Entry::Vacant(entry) =
            state.facts.entry(session_id.clone())
        {
            let facts = SessionFacts::load(&bridge.state, &session_id).await;
            entry.insert(facts);
        }
    }
    Ok(())
}

pub(super) async fn snapshot_run(
    bridge: &Bridge,
    state: &mut State,
    run_id: &OrchRunId,
) -> Result<Option<Snapshot>, LifecycleError> {
    let store = &bridge.state.work;
    if store
        .get_orch_run(run_id)
        .map_err(LifecycleError::from)?
        .is_none()
    {
        return Ok(None);
    }
    ensure_facts(bridge, state, run_id).await?;
    let Some((run_data, task_views)) =
        read_run_and_tasks(&bridge.state, run_id, &state.facts).await?
    else {
        return Ok(None);
    };
    let gates = store
        .list_orch_gates(run_id)
        .map_err(LifecycleError::from)?
        .into_iter()
        .map(gate)
        .collect();
    let messages = store
        .list_orch_messages(run_id, false)
        .map_err(LifecycleError::from)?
        .into_iter()
        .map(message)
        .collect();
    Ok(Some(Snapshot {
        run: run_view(run_data)?,
        tasks: task_views.into_iter().map(task).collect(),
        gates,
        messages,
    }))
}

pub(super) fn key_run(id: &OrchestrationRunId) -> String {
    format!("run:{}", id.0)
}

pub(super) fn key_task(id: &TaskId) -> String {
    format!("task:{}", id.0)
}

pub(super) fn key_worker(id: &WorkerId) -> String {
    format!("worker:{}", id.0)
}

pub(super) fn key_gate(id: &GateId) -> String {
    format!("gate:{}", id.0)
}

pub(super) fn key_message(id: &MessageId) -> String {
    format!("message:{}", id.0)
}

pub(super) fn run_view(view: OrchRunView) -> Result<OrchestrationRun, LifecycleError> {
    let workspace_id = view.workspace_id.ok_or_else(unknown_workspace)?;
    Ok(OrchestrationRun {
        run_id: view.run_id.0.into(),
        objective: view.objective,
        workspace_id: workspace_id.0.into(),
        coordinator_session_id: view.coordinator_session_id.0.into(),
        state: run_state(view.state),
        started_ms: view.started_ms.map(convert::num),
        finished_ms: view.finished_ms.map(convert::num),
        progress: view.progress,
        created_ms: convert::num(view.created_ms),
        updated_ms: convert::num(view.updated_ms),
    })
}

fn run_state(state: OrchRunViewState) -> OrchestrationRunState {
    match state {
        OrchRunViewState::Idle => OrchestrationRunState::Idle,
        OrchRunViewState::Running => OrchestrationRunState::Running,
        OrchRunViewState::WaitingUser => OrchestrationRunState::WaitingUser,
        OrchRunViewState::Completed => OrchestrationRunState::Completed,
        OrchRunViewState::Failed => OrchestrationRunState::Failed,
    }
}

pub(super) fn task(view: OrchTaskView) -> OrchestrationTask {
    OrchestrationTask {
        task_id: view.task_id.0.into(),
        parent_id: view.parent_id.map(|id| id.0.into()),
        kind: task_kind(view.kind),
        title: view.title,
        spec: view.spec,
        deps: view.deps.into_iter().map(|id| id.0.into()).collect(),
        state: task_state(view.state),
        result: view.result,
        started_ms: view.started_ms.map(convert::num),
        finished_ms: view.finished_ms.map(convert::num),
        progress: view.progress,
        workers: view.workers.into_iter().map(worker).collect(),
    }
}

fn task_kind(kind: OrchTaskKind) -> OrchestrationTaskKind {
    match kind {
        OrchTaskKind::Work => OrchestrationTaskKind::Work,
        OrchTaskKind::Review => OrchestrationTaskKind::Review,
        OrchTaskKind::Synthesis => OrchestrationTaskKind::Synthesis,
    }
}

fn task_state(state: OrchTaskViewState) -> OrchestrationTaskState {
    match state {
        OrchTaskViewState::Pending => OrchestrationTaskState::Pending,
        OrchTaskViewState::Ready => OrchestrationTaskState::Ready,
        OrchTaskViewState::Running => OrchestrationTaskState::Running,
        OrchTaskViewState::Completed => OrchestrationTaskState::Completed,
        OrchTaskViewState::Failed => OrchestrationTaskState::Failed,
        OrchTaskViewState::Blocked => OrchestrationTaskState::Blocked,
    }
}

pub(super) fn worker(view: OrchWorkerView) -> OrchestrationWorker {
    let model_ref = view
        .model_ref
        .map(convert::model_ref)
        .unwrap_or_else(auto_model);
    let usage = view.usage.unwrap_or_default();
    OrchestrationWorker {
        worker_id: view.worker_id.0.clone().into(),
        task_id: view.task_id.0.into(),
        title: view.title,
        runner: view.runner,
        model_ref,
        place: place(view.place),
        state: worker_state(view.state),
        activity: view.activity,
        started_ms: view.started_ms.map(convert::num),
        finished_ms: view.finished_ms.map(convert::num),
        calls: u32::try_from(view.calls).unwrap_or(u32::MAX),
        usage: TokenUsage {
            input_tokens: SafeU64::new(usage.input_tokens),
            output_tokens: SafeU64::new(usage.output_tokens),
            reasoning_tokens: SafeU64::new(usage.reasoning_tokens),
            cached_tokens: SafeU64::new(usage.cached_tokens),
        },
        cost_usd: view.cost_usd.unwrap_or_else(|| "0.00".to_string()),
        files: view.files.into_iter().map(file_change).collect(),
        progress: view.progress,
        session_id: view.session_id.map(|id| id.0.into()),
        spec: view.spec,
        approval_id: view.approval_id.map(ApprovalId::from),
    }
}

fn auto_model() -> ModelRef {
    ModelRef {
        provider_id: "auto".into(),
        model_id: "auto".into(),
    }
}

fn place(place: OrchWorkerPlace) -> WorkerPlace {
    match place {
        OrchWorkerPlace::Host => WorkerPlace::Host,
        OrchWorkerPlace::Vm { vm_id } => WorkerPlace::Vm {
            vm_id: VmId::from(vm_id),
        },
    }
}

fn worker_state(state: OrchWorkerViewState) -> OrchestrationWorkerState {
    match state {
        OrchWorkerViewState::Queued => OrchestrationWorkerState::Queued,
        OrchWorkerViewState::Starting => OrchestrationWorkerState::Starting,
        OrchWorkerViewState::Running => OrchestrationWorkerState::Running,
        OrchWorkerViewState::WaitingUser => OrchestrationWorkerState::WaitingUser,
        OrchWorkerViewState::Pausing => OrchestrationWorkerState::Pausing,
        OrchWorkerViewState::Paused => OrchestrationWorkerState::Paused,
        OrchWorkerViewState::Stopping => OrchestrationWorkerState::Stopping,
        OrchWorkerViewState::Stopped => OrchestrationWorkerState::Stopped,
        OrchWorkerViewState::Succeeded => OrchestrationWorkerState::Succeeded,
        OrchWorkerViewState::Failed => OrchestrationWorkerState::Failed,
        OrchWorkerViewState::Uncertain => OrchestrationWorkerState::Uncertain,
        OrchWorkerViewState::Abandoned => OrchestrationWorkerState::Abandoned,
    }
}

fn file_change(change: OrchFileChange) -> FileChange {
    FileChange {
        path: change.path,
        kind: match change.kind {
            Some(OrchFileKind::Created) => FileChangeKind::Created,
            Some(OrchFileKind::Deleted) => FileChangeKind::Deleted,
            Some(OrchFileKind::Renamed) => FileChangeKind::Renamed,
            Some(OrchFileKind::Modified) | None => FileChangeKind::Modified,
        },
        old_path: change.old_path,
        added_lines: SafeU64::new(change.added_lines.unwrap_or(0)),
        removed_lines: SafeU64::new(change.removed_lines.unwrap_or(0)),
    }
}

pub(super) fn gate(gate: windagent_orchestration_api::OrchGate) -> OrchestrationGate {
    OrchestrationGate {
        gate_id: gate.id.0.into(),
        task_id: gate.task_id.0.into(),
        question: gate.question,
        options: gate.options,
        state: match gate.state {
            windagent_orchestration_api::OrchGateState::Pending => OrchestrationGateState::Pending,
            windagent_orchestration_api::OrchGateState::Resolved => {
                OrchestrationGateState::Resolved
            }
            windagent_orchestration_api::OrchGateState::Timeout => OrchestrationGateState::Timeout,
        },
        resolution: gate.resolution,
        created_ms: convert::num(gate.created_ms),
        resolved_ms: gate.resolved_ms.map(convert::num),
    }
}

pub(super) fn message(message: windagent_orchestration_api::OrchMessage) -> OrchestrationMessage {
    OrchestrationMessage {
        message_id: message.id.0.into(),
        worker_id: message.dispatch_id.map(|id| id.0.into()),
        kind: match message.kind {
            windagent_orchestration_api::OrchMessageKind::WorkerDone => {
                OrchestrationMessageKind::WorkerDone
            }
            windagent_orchestration_api::OrchMessageKind::Question => {
                OrchestrationMessageKind::Question
            }
            windagent_orchestration_api::OrchMessageKind::Answer => {
                OrchestrationMessageKind::Answer
            }
            windagent_orchestration_api::OrchMessageKind::Escalation => {
                OrchestrationMessageKind::Escalation
            }
            windagent_orchestration_api::OrchMessageKind::Status => {
                OrchestrationMessageKind::Status
            }
            windagent_orchestration_api::OrchMessageKind::Gate => OrchestrationMessageKind::Gate,
            windagent_orchestration_api::OrchMessageKind::Stuck => OrchestrationMessageKind::Stuck,
            windagent_orchestration_api::OrchMessageKind::Approval => {
                OrchestrationMessageKind::Approval
            }
        },
        from: message.r#from,
        to: message.to,
        subject: message.subject,
        body: message.body,
        thread_id: message.thread_id,
        created_ms: convert::num(message.created_ms),
    }
}

pub(super) fn log_entry(entry: windagent_orchestration::store::OrchLogEntry) -> WorkerLogEntry {
    WorkerLogEntry {
        at_ms: convert::num(entry.at_ms),
        text: entry.text,
    }
}
