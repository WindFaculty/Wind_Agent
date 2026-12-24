//! Host implementation of the coordinator tools (TASK-ORCH-007).
//!
//! `HostOrchestrationService` is attached to sessions by `actors.rs` when
//! `orchestration.enabled` is true and called from
//! `crates/agent/src/tools/orch.rs`. The pure store-facing logic lives in the
//! `*_in_store` functions so unit tests can exercise it against a temporary
//! `SchedulerStore` without a running host.
//!
//! Action tools (`orch_reply`, `orch_gate`, `orch_stop`, `orch_retry`) wrap
//! their state change in a PH05 receipt keyed by `(method, tool_call_id)`:
//! replaying the same tool call with the same payload returns the stored
//! result without applying it again, and a different payload for the same
//! `tool_call_id` fails with `request_conflict`.

use std::collections::HashSet;
use std::sync::{Arc, Weak};

use super::workers::{DESKTOP_KIND_DISABLED, browser_enabled, worker_tools};
use crate::models::{catalog_entry, context_window_of};
use futures_util::future::BoxFuture;
use rusqlite::{Connection, Transaction, params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use windagent_agent::context::{Thresholds, estimate_tokens_with, output_reserve};
use windagent_agent::orchestration::{
    OrchAskOutcome, OrchAskParams, OrchCaller, OrchDoneParams, OrchGateAction, OrchGateParams,
    OrchNoteParams, OrchPlanOutcome, OrchPlanParams, OrchPlanTaskOutcome, OrchReplyParams,
    OrchRetryParams, OrchStartOutcome, OrchStartParams, OrchStatusParams, OrchStopParams,
    OrchWorkerCaller, OrchWorkerDoneOutcome, OrchestrationService, OrchestrationWorkerContext,
    OrchestrationWorkerService,
};
use windagent_agent::prompt::{SYSTEM_PROMPT, workspace_instructions};
use windagent_agent::tools::ToolRegistry;
use windagent_agent::tools::desktop::DesktopService;
use windagent_agent::worker_kind::WorkerKind;
use windagent_protocol::v3::{
    ErrorCode, ModelId, ModelRef, OrchDispatch, OrchDispatchId, OrchGate, OrchGateId,
    OrchIsolation, OrchMessage, OrchMessageId, OrchMessageKind, OrchRun, OrchRunId, OrchTask,
    OrchTaskId, OrchTaskState, ProviderId, SafeU64, SessionId,
};
use windagent_store::eventlog::now_ms;

use super::commands::{self, WorkerSpec};
use super::events::flush_orch_updates;
use super::lifecycle::{
    self, DependencyOrder, LifecycleError, NewOrchTask, RetryDispatchRequest,
    validate_dependency_graph, with_receipt,
};
use super::mailbox::{SendMessage, SendOptions, dispatch_mailbox, run_mailbox, send_message_tx};
use super::store::{bare, new_orch_run_id, to_i64};
use super::tokens::WorkerToken;
use crate::scheduler::store::{SchedulerStore, StoreError};
use crate::state::HostState;

fn now_safe() -> SafeU64 {
    SafeU64::new(u64::try_from(now_ms().max(0)).unwrap_or(0))
}

fn store_error(error: StoreError) -> String {
    format!("internal: {error}")
}

fn lifecycle_error(error: LifecycleError) -> String {
    format!("{}: {}", error.code().as_str(), error.message)
}

fn lerr(code: ErrorCode, message: impl Into<String>) -> LifecycleError {
    LifecycleError {
        code: Box::new(code),
        message: message.into(),
    }
}

fn parse_model_ref(raw: &str) -> Result<ModelRef, String> {
    let Some((provider, model)) = raw.split_once('/') else {
        return Err("invalid_params: model_ref phải có dạng provider/model".to_string());
    };
    if provider.trim().is_empty() || model.trim().is_empty() || raw.contains(char::is_whitespace) {
        return Err("invalid_params: model_ref phải có dạng provider/model".to_string());
    }
    Ok(ModelRef {
        provider_id: ProviderId::from(provider),
        model_id: ModelId::from(model),
    })
}

/// Resolves an explicit `run_id` (must belong to the calling session) or the
/// session's current Run (newest Run coordinated by it). `None` means the
/// session has no Run yet.
fn resolve_existing_run(
    store: &SchedulerStore,
    session_id: &SessionId,
    run_id: Option<&str>,
) -> Result<Option<OrchRun>, String> {
    if let Some(run_id) = run_id {
        let id = OrchRunId::from(run_id);
        let run = store
            .get_orch_run(&id)
            .map_err(store_error)?
            .ok_or_else(|| format!("not_found: run {run_id} not found"))?;
        ensure_run_owner(&run, session_id)?;
        return Ok(Some(run));
    }
    let runs = store.list_orch_runs().map_err(store_error)?;
    Ok(runs
        .into_iter()
        .filter(|run| &run.coordinator_session_id == session_id)
        .max_by(|left, right| {
            left.created_ms
                .get()
                .cmp(&right.created_ms.get())
                .then_with(|| left.id.as_str().cmp(right.id.as_str()))
        }))
}

fn ensure_run_owner(run: &OrchRun, session_id: &SessionId) -> Result<(), String> {
    if &run.coordinator_session_id != session_id {
        return Err("policy_denied: run belongs to another session".to_string());
    }
    Ok(())
}

fn load_owned_run(
    store: &SchedulerStore,
    session_id: &SessionId,
    run_id: &OrchRunId,
) -> Result<OrchRun, String> {
    let run = store
        .get_orch_run(run_id)
        .map_err(store_error)?
        .ok_or_else(|| format!("not_found: run {run_id} not found"))?;
    ensure_run_owner(&run, session_id)?;
    Ok(run)
}

fn load_owned_task(
    store: &SchedulerStore,
    session_id: &SessionId,
    task_id: &OrchTaskId,
) -> Result<OrchTask, String> {
    let task = store
        .get_orch_task(task_id)
        .map_err(store_error)?
        .ok_or_else(|| format!("not_found: task {task_id} not found"))?;
    load_owned_run(store, session_id, &task.run_id)?;
    Ok(task)
}

fn load_owned_dispatch(
    store: &SchedulerStore,
    session_id: &SessionId,
    dispatch_id: &OrchDispatchId,
) -> Result<OrchDispatch, String> {
    let dispatch = store
        .get_orch_dispatch(dispatch_id)
        .map_err(store_error)?
        .ok_or_else(|| format!("not_found: dispatch {dispatch_id} not found"))?;
    load_owned_run(store, session_id, &dispatch.run_id)?;
    Ok(dispatch)
}

fn touch_run(store: &SchedulerStore, run_id: &OrchRunId, now: SafeU64) -> Result<(), String> {
    store
        .with_conn(|conn| {
            conn.execute(
                "UPDATE orch_runs SET updated_ms=?2 WHERE id=?1",
                params![run_id.as_str(), to_i64(now)],
            )?;
            Ok(())
        })
        .map_err(store_error)
}

fn touch_run_tx(tx: &Connection, run_id: &OrchRunId, now: SafeU64) -> Result<(), LifecycleError> {
    tx.execute(
        "UPDATE orch_runs SET updated_ms=?2 WHERE id=?1",
        params![run_id.as_str(), to_i64(now)],
    )?;
    Ok(())
}

/// Runs `with_receipt` in one transaction on `store`, committing only when it
/// returns `Ok`, and returns the (possibly replayed) stored result.
fn run_with_receipt<T, F>(
    store: &SchedulerStore,
    method: &str,
    request_id: &str,
    run_id: &OrchRunId,
    payload: &Value,
    now: SafeU64,
    apply: F,
) -> Result<T, String>
where
    T: Serialize + DeserializeOwned,
    F: FnOnce(&Transaction<'_>) -> Result<T, LifecycleError>,
{
    let outcome = store
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            match with_receipt(&tx, method, request_id, run_id, payload, now, apply) {
                Ok(receipt) => {
                    tx.commit()?;
                    Ok(Ok(receipt))
                }
                Err(error) => Ok(Err(error)),
            }
        })
        .map_err(store_error)?
        .map_err(lifecycle_error)?;
    Ok(outcome.result)
}

/// `orch_plan` core: validates the batch before creating a Run (so an invalid
/// batch never leaves an empty Run behind), then creates the tasks in one
/// transaction via `lifecycle::create_orch_tasks`.
pub(crate) fn plan_in_store(
    store: &SchedulerStore,
    session_id: &SessionId,
    params: OrchPlanParams,
    now: SafeU64,
) -> Result<OrchPlanOutcome, String> {
    if params.tasks.is_empty() {
        return Err("invalid_params: tasks must not be empty".to_string());
    }
    for task in &params.tasks {
        if task.title.trim().is_empty() || task.spec.trim().is_empty() {
            return Err("invalid_params: task title and spec must not be empty".to_string());
        }
    }
    let existing_run = resolve_existing_run(store, session_id, params.run_id.as_deref())?;
    let existing_ids: HashSet<String> = match &existing_run {
        Some(run) => store
            .list_orch_tasks(&run.id, None)
            .map_err(store_error)?
            .into_iter()
            .map(|task| task.id.as_str().to_string())
            .collect(),
        None => HashSet::new(),
    };
    let keys: Vec<String> = params.tasks.iter().map(|task| task.key.clone()).collect();
    let deps: Vec<Vec<String>> = params.tasks.iter().map(|task| task.deps.clone()).collect();
    validate_dependency_graph(&keys, &deps, &existing_ids, DependencyOrder::AnyAcyclic)
        .map_err(|message| format!("invalid_params: {message}"))?;
    let key_set: HashSet<&str> = keys.iter().map(String::as_str).collect();
    for task in &params.tasks {
        if let Some(parent) = &task.parent_key {
            if parent == &task.key {
                return Err("invalid_params: task cannot be its own parent".to_string());
            }
            if !key_set.contains(parent.as_str()) && !existing_ids.contains(parent) {
                return Err(format!("invalid_params: unknown parent_key {parent}"));
            }
        }
    }
    let created_run = existing_run.is_none();
    let run = match existing_run {
        Some(run) => run,
        None => {
            let objective = params
                .objective
                .as_deref()
                .map(str::trim)
                .filter(|objective| !objective.is_empty())
                .ok_or_else(|| {
                    "invalid_params: objective is required to create a run".to_string()
                })?;
            let run = OrchRun {
                id: new_orch_run_id(),
                objective: objective.to_string(),
                coordinator_session_id: session_id.clone(),
                created_ms: now,
                updated_ms: now,
            };
            store.insert_orch_run(&run).map_err(store_error)?;
            run
        }
    };
    let batch: Vec<NewOrchTask> = params
        .tasks
        .iter()
        .map(|task| NewOrchTask {
            key: task.key.clone(),
            title: task.title.clone(),
            spec: task.spec.clone(),
            deps: task.deps.clone(),
            parent_key: task.parent_key.clone(),
        })
        .collect();
    let created =
        lifecycle::create_orch_tasks(store, &run.id, &batch, now).map_err(lifecycle_error)?;
    touch_run(store, &run.id, now)?;
    let tasks = created
        .into_iter()
        .zip(params.tasks.iter())
        .map(|(task, input)| OrchPlanTaskOutcome {
            id: task.id,
            key: input.key.clone(),
            state: task.state,
            deps: task.deps,
        })
        .collect();
    Ok(OrchPlanOutcome {
        run_id: run.id,
        created_run,
        tasks,
    })
}

pub(crate) fn valid_external_agent(agent: &str) -> bool {
    matches!(agent, "codex" | "claude_code")
        || agent
            .strip_prefix("acp:")
            .is_some_and(|name| !name.trim().is_empty())
}

/// Validates `orch_start` worker fields (shared by coordinator and worker
/// callers at depth < `max_depth`). External agents (`codex`, `claude_code`,
/// `acp:<name>`, PH13) run through ACP and require `isolation=worktree`.
fn worker_spec_from_params(agent: &str, params: &OrchStartParams) -> Result<WorkerSpec, String> {
    let agent = agent.trim();
    if agent.is_empty() {
        return Err("invalid_params: agent must not be empty".to_string());
    }
    if agent != "internal" {
        if !valid_external_agent(agent) {
            return Err(format!(
                "invalid_params: agent không hỗ trợ: {agent}; dùng internal, codex, claude_code hoặc acp:<name>"
            ));
        }
        if params.isolation != OrchIsolation::Worktree {
            return Err(format!(
                "invalid_params: agent {agent} chỉ chạy với isolation=worktree"
            ));
        }
    }
    let model_ref = match params.model_ref.as_deref() {
        Some(raw) => Some(parse_model_ref(raw)?),
        None => None,
    };
    let kind = match params.kind.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(_) if agent != "internal" => {
            return Err(format!(
                "invalid_params: kind chỉ dùng cho worker internal, không dùng cho {agent}"
            ));
        }
        Some(raw) => {
            let kind =
                WorkerKind::parse(raw).map_err(|error| format!("invalid_params: {error}"))?;
            Some(kind.spec().name.to_string())
        }
    };
    Ok(WorkerSpec {
        agent: agent.to_string(),
        model_ref,
        effort: params
            .effort
            .as_deref()
            .map(str::trim)
            .filter(|effort| !effort.is_empty())
            .map(str::to_string),
        kind,
        isolation: params.isolation,
        worktree_id: params
            .worktree_id
            .as_deref()
            .map(str::trim)
            .filter(|worktree| !worktree.is_empty())
            .map(str::to_string),
    })
}

/// Room a fresh typed worker needs below the compaction threshold to do
/// anything at all. Its first prompt can never be compacted.
const BRIEF_WORK_MARGIN: u64 = 16_000;
/// Environment instructions and skill catalog, on top of the system prompt.
const PROMPT_EXTRA_BYTES: u64 = 3_000;
/// Worker preamble around the task spec.
const PREAMBLE_BYTES: u64 = 2_500;

/// Rejects a brief that would leave a typed worker no room to work.
fn check_brief(
    kind: WorkerKind,
    window: u64,
    catalog_max_output: Option<u64>,
    tool_bytes: u64,
    instruction_bytes: u64,
    spec_bytes: u64,
) -> Result<(), String> {
    let output = output_reserve(kind.spec().max_output_tokens, catalog_max_output, window);
    let compact = match output {
        Some(output) => Thresholds::for_output(window, output, None, None, None).compact,
        None => window * 85 / 100,
    };
    // Small local windows keep a quarter for work instead of a fixed margin.
    let limit = compact - BRIEF_WORK_MARGIN.min(compact / 4);
    let brief = estimate_tokens_with(spec_bytes + PREAMBLE_BYTES, true);
    let fixed = estimate_tokens_with(
        SYSTEM_PROMPT.len() as u64 + PROMPT_EXTRA_BYTES + tool_bytes + instruction_bytes,
        true,
    );
    if fixed + brief <= limit {
        return Ok(());
    }
    Err(format!(
        "invalid_params: brief quá dài cho worker {}: khoảng {brief} token, cộng {fixed} token \
         phần cố định, vượt giới hạn {limit} token (cửa sổ {window}). Hãy chia nhỏ việc, hoặc ghi \
         phần dài ra tệp trong workspace rồi chỉ giao đường dẫn.",
        kind.spec().name
    ))
}

fn tool_spec_bytes(registry: &ToolRegistry) -> u64 {
    registry
        .specs()
        .iter()
        .map(|spec| {
            (spec.name.len() + spec.description.len() + spec.parameters.to_string().len()) as u64
        })
        .sum()
}

/// Applies [`check_brief`] for the model and workspace the worker will get.
fn check_brief_for_dispatch(
    state: &Arc<HostState>,
    session_id: &SessionId,
    params: &OrchStartParams,
) -> Result<(), String> {
    let Some(Ok(kind)) = params.kind.as_deref().map(WorkerKind::parse) else {
        return Ok(()); // no kind, or `worker_spec_from_params` rejects it
    };
    let Some(actor) = state.session(session_id) else {
        return Ok(());
    };
    let Some(task) = state
        .scheduler
        .store()
        .get_orch_task(&OrchTaskId::from(params.task_id.clone()))
        .map_err(store_error)?
    else {
        return Ok(()); // the dispatch itself reports `not_found`
    };
    let model = match params.model_ref.as_deref() {
        Some(raw) => parse_model_ref(raw)?,
        None => actor
            .session
            .model_ref()
            .map_err(|error| format!("internal: {error}"))?,
    };
    let instructions =
        workspace_instructions(actor.session.workspace()).map_or(0, |text| text.len() as u64);
    let settings = state.settings_snapshot();
    if kind == WorkerKind::Desktop && !settings.effective_worker_desktop_enabled() {
        return Err(format!("invalid_params: {DESKTOP_KIND_DISABLED}"));
    }
    let desktop: Option<Arc<dyn DesktopService>> =
        (kind == WorkerKind::Desktop).then(|| state.worker_desktop.clone() as _);
    let registry = worker_tools(
        1,
        settings.effective_orchestration_max_depth(),
        Some(kind),
        browser_enabled(&settings),
        desktop,
    );
    check_brief(
        kind,
        context_window_of(state, &model),
        catalog_entry(state, &model).and_then(|entry| entry.max_output_tokens),
        tool_spec_bytes(&registry),
        instructions,
        task.spec.len() as u64,
    )
}

/// `orch_start` core: creates a `pending` dispatch + `starting` worker for a
/// `ready` task of the session's Run. Coordinator dispatches start at depth 1
/// (DES-ORCH-012); `max_depth == 0` disables workers; external agents (PH13)
/// are validated here and resolved/probed at launch by the runner.
#[cfg(test)]
pub(crate) fn start_in_store(
    store: &SchedulerStore,
    session_id: &SessionId,
    params: OrchStartParams,
    now: SafeU64,
    max_depth: u32,
) -> Result<OrchStartOutcome, String> {
    let (outcome, _token) = start_in_store_issued(store, session_id, params, now, max_depth)?;
    Ok(outcome)
}

/// Like [`start_in_store`] but also returns the raw worker token issued for
/// the new dispatch (PH12; kept in `HostState.orchestration_tokens`).
pub(crate) fn start_in_store_issued(
    store: &SchedulerStore,
    session_id: &SessionId,
    params: OrchStartParams,
    now: SafeU64,
    max_depth: u32,
) -> Result<(OrchStartOutcome, WorkerToken), String> {
    if max_depth == 0 {
        return Err("invalid_params: max_depth is 0; no workers can be started".to_string());
    }
    let worker = worker_spec_from_params(&params.agent, &params)?;
    let task_id = OrchTaskId::from(params.task_id.clone());
    let task = load_owned_task(store, session_id, &task_id)?;
    let (dispatch, token) = commands::start_dispatch_issued(store, &task.id, worker, 1, None, now)
        .map_err(lifecycle_error)?;
    Ok((
        OrchStartOutcome {
            dispatch_id: dispatch.id,
            task_id: dispatch.task_id,
            state: dispatch.state,
        },
        token,
    ))
}

/// `orch_start` from a worker session: creates a helper dispatch for a `ready`
/// task of the same Run at `depth + 1`, refusing when the caller is already at
/// `max_depth` (`depth >= max_depth`).
#[cfg(test)]
pub(crate) fn start_helper_in_store(
    store: &SchedulerStore,
    worker: &OrchestrationWorkerContext,
    params: OrchStartParams,
    now: SafeU64,
    max_depth: u32,
) -> Result<OrchStartOutcome, String> {
    let (outcome, _token) = start_helper_in_store_issued(store, worker, params, now, max_depth)?;
    Ok(outcome)
}

/// Like [`start_helper_in_store`] but also returns the raw worker token.
pub(crate) fn start_helper_in_store_issued(
    store: &SchedulerStore,
    worker: &OrchestrationWorkerContext,
    params: OrchStartParams,
    now: SafeU64,
    max_depth: u32,
) -> Result<(OrchStartOutcome, WorkerToken), String> {
    if worker.depth >= max_depth {
        return Err(format!(
            "invalid_params: worker at depth {} cannot start helper workers (max_depth {max_depth})",
            worker.depth
        ));
    }
    let spec = worker_spec_from_params(&params.agent, &params)?;
    let task_id = OrchTaskId::from(params.task_id.clone());
    let task = store
        .get_orch_task(&task_id)
        .map_err(store_error)?
        .ok_or_else(|| format!("not_found: task {task_id} not found"))?;
    if task.run_id != worker.run_id {
        return Err("policy_denied: task belongs to another run".to_string());
    }
    let depth = u64::from(worker.depth).saturating_add(1);
    let (dispatch, token) = commands::start_dispatch_issued(
        store,
        &task.id,
        spec,
        depth,
        Some(&worker.dispatch_id),
        now,
    )
    .map_err(lifecycle_error)?;
    Ok((
        OrchStartOutcome {
            dispatch_id: dispatch.id,
            task_id: dispatch.task_id,
            state: dispatch.state,
        },
        token,
    ))
}

/// `orch_status` core: read-only snapshot of the session's current Run.
pub(crate) fn status_in_store(
    store: &SchedulerStore,
    session_id: &SessionId,
    params: OrchStatusParams,
) -> Result<Value, String> {
    let run =
        resolve_existing_run(store, session_id, params.run_id.as_deref())?.ok_or_else(|| {
            "not_found: no run for this session yet; call orch_plan first".to_string()
        })?;
    let tasks = store.list_orch_tasks(&run.id, None).map_err(store_error)?;
    let dispatches = store.list_orch_dispatches(&run.id).map_err(store_error)?;
    let gates = store.list_orch_gates(&run.id).map_err(store_error)?;
    let unread_messages = store
        .list_orch_messages(&run.id, true)
        .map_err(store_error)?;
    let ready_tasks: Vec<OrchTaskId> = tasks
        .iter()
        .filter(|task| task.state == OrchTaskState::Ready)
        .map(|task| task.id.clone())
        .collect();
    Ok(json!({
        "run": run,
        "tasks": tasks,
        "ready_tasks": ready_tasks,
        "dispatches": dispatches,
        "gates": gates,
        "unread_messages": unread_messages,
    }))
}

fn apply_reply(
    tx: &Transaction<'_>,
    original: &OrchMessage,
    root: &str,
    dispatch_id: &OrchDispatchId,
    body: &str,
    from: &str,
    now: SafeU64,
) -> Result<OrchMessage, LifecycleError> {
    let existing: i64 = tx.query_row(
        "SELECT COUNT(*) FROM orch_messages WHERE run_id=?1 AND kind=?2 AND thread_id=?3",
        params![
            original.run_id.as_str(),
            bare(&OrchMessageKind::Answer),
            root,
        ],
        |row| row.get(0),
    )?;
    if existing > 0 {
        return Err(lerr(
            ErrorCode::AnswerConflict,
            format!("thread {root} already has an answer"),
        ));
    }
    let draft = SendMessage {
        run_id: original.run_id.clone(),
        from: from.to_string(),
        sender_dispatch_id: None,
        to: dispatch_mailbox(dispatch_id),
        kind: OrchMessageKind::Answer,
        subject: format!("Re: {}", original.subject),
        body: body.to_string(),
        thread_id: Some(root.to_string()),
    };
    let sent = send_message_tx(tx, &draft, &SendOptions::default(), now)?;
    touch_run_tx(tx, &original.run_id, now)?;
    Ok(sent)
}

/// Answers a worker `question` / worker-sent `approval` message once per
/// thread with an `answer` message (`from` is `coordinator` or `human`),
/// wrapped in a receipt on `(run_id, method, request_id)`. Shared by the
/// coordinator tool (`orch_reply`), the human RPC (`orch/message.reply`) and
/// the host-approval path is separate (`approvals::resolve_approval`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn reply_with_from(
    store: &SchedulerStore,
    original: &OrchMessage,
    request_id: &str,
    body: &str,
    from: &str,
    method: &str,
    payload: &Value,
    now: SafeU64,
) -> Result<OrchMessage, String> {
    if body.trim().is_empty() {
        return Err("invalid_params: body must not be empty".to_string());
    }
    if !matches!(
        original.kind,
        OrchMessageKind::Question | OrchMessageKind::Approval
    ) {
        return Err(
            "invalid_params: chỉ trả lời được thư question hoặc approval của worker".to_string(),
        );
    }
    if !original.r#from.starts_with("agent:") {
        return Err("invalid_params: chỉ trả lời được thư do worker gửi".to_string());
    }
    let Some(dispatch_id) = original.dispatch_id.clone() else {
        return Err("invalid_params: thư của worker thiếu dispatch_id".to_string());
    };
    let root = original
        .thread_id
        .clone()
        .unwrap_or_else(|| original.id.as_str().to_string());
    run_with_receipt(
        store,
        method,
        request_id,
        &original.run_id,
        payload,
        now,
        |tx| apply_reply(tx, original, &root, &dispatch_id, body, from, now),
    )
}

/// `orch_reply` core: answers a worker's `question` (or a legacy
/// worker-sent `approval`) once per thread (the first answer wins) with an
/// `answer` message to the worker's dispatch mailbox, wrapped in an
/// `orch_reply` receipt. `from` is `coordinator`.
pub(crate) fn reply_in_store(
    store: &SchedulerStore,
    session_id: &SessionId,
    request_id: &str,
    params: OrchReplyParams,
    from: &str,
    now: SafeU64,
) -> Result<OrchMessage, String> {
    if params.body.trim().is_empty() {
        return Err("invalid_params: body must not be empty".to_string());
    }
    if params.decision.is_some() {
        // Host approval mails are routed to `approvals::coordinator_reply`;
        // this path only serves questions and legacy worker-sent approvals.
        return Err("invalid_params: decision is only valid for approval messages".to_string());
    }
    let message_id = OrchMessageId::from(params.message_id.clone());
    let original = store
        .get_orch_message(&message_id)
        .map_err(store_error)?
        .ok_or_else(|| format!("not_found: message {message_id} not found"))?;
    load_owned_run(store, session_id, &original.run_id)?;
    if !matches!(
        original.kind,
        OrchMessageKind::Question | OrchMessageKind::Approval
    ) {
        return Err(
            "invalid_params: chỉ trả lời được thư question hoặc approval của worker".to_string(),
        );
    }
    if !original.r#from.starts_with("agent:") {
        return Err("invalid_params: chỉ trả lời được thư do worker gửi".to_string());
    }
    let payload = serde_json::to_value(&params).map_err(|error| format!("internal: {error}"))?;
    reply_with_from(
        store,
        &original,
        request_id,
        &params.body,
        from,
        "orch_reply",
        &payload,
        now,
    )
}

/// `orch_gate` core: opens a decision gate (task `pending`/`ready` ->
/// `blocked`) or resolves it (first resolution wins; the task returns to
/// `ready` once no pending gate remains), wrapped in an `orch_gate` receipt.
pub(crate) fn gate_in_store(
    store: &SchedulerStore,
    session_id: &SessionId,
    request_id: &str,
    params: OrchGateParams,
    now: SafeU64,
) -> Result<OrchGate, String> {
    let payload = serde_json::to_value(&params).map_err(|error| format!("internal: {error}"))?;
    match params.action {
        OrchGateAction::Open => {
            let task_id = params
                .task_id
                .clone()
                .ok_or_else(|| "invalid_params: action=open cần task_id".to_string())?;
            let question = params
                .question
                .clone()
                .ok_or_else(|| "invalid_params: action=open cần question".to_string())?;
            if question.trim().is_empty() {
                return Err("invalid_params: question must not be empty".to_string());
            }
            let options = params.options.clone().unwrap_or_default();
            if options.iter().any(|option| option.trim().is_empty()) {
                return Err("invalid_params: options must not contain empty entries".to_string());
            }
            let task_id = OrchTaskId::from(task_id);
            let task = load_owned_task(store, session_id, &task_id)?;
            let gate = run_with_receipt(
                store,
                "orch_gate",
                request_id,
                &task.run_id,
                &payload,
                now,
                |tx| commands::open_gate_tx(tx, &task.id, &question, &options, now),
            )?;
            let _ = lifecycle::detect_stuck(store, &gate.run_id, now);
            Ok(gate)
        }
        OrchGateAction::Resolve => {
            let gate_id = params
                .gate_id
                .clone()
                .ok_or_else(|| "invalid_params: action=resolve cần gate_id".to_string())?;
            let resolution = params
                .resolution
                .clone()
                .ok_or_else(|| "invalid_params: action=resolve cần resolution".to_string())?;
            if resolution.trim().is_empty() {
                return Err("invalid_params: resolution must not be empty".to_string());
            }
            let gate_id = OrchGateId::from(gate_id);
            let existing = store
                .get_orch_gate(&gate_id)
                .map_err(store_error)?
                .ok_or_else(|| format!("not_found: gate {gate_id} not found"))?;
            load_owned_run(store, session_id, &existing.run_id)?;
            let gate = run_with_receipt(
                store,
                "orch_gate",
                request_id,
                &existing.run_id,
                &payload,
                now,
                |tx| commands::resolve_gate_tx(tx, &gate_id, &resolution, now),
            )?;
            let _ = lifecycle::detect_stuck(store, &gate.run_id, now);
            Ok(gate)
        }
    }
}

/// `orch_stop` core: stops a dispatch of the session's Run, wrapped in an
/// `orch_stop` receipt. A `pending` dispatch settles immediately (with the
/// circuit breaker applied against `breaker_threshold`); a `dispatched`
/// worker only moves to `stopping`.
pub(crate) fn stop_in_store(
    store: &SchedulerStore,
    session_id: &SessionId,
    request_id: &str,
    params: OrchStopParams,
    now: SafeU64,
    breaker_threshold: u32,
) -> Result<OrchDispatch, String> {
    let dispatch_id = OrchDispatchId::from(params.dispatch_id.clone());
    let dispatch = load_owned_dispatch(store, session_id, &dispatch_id)?;
    let payload = serde_json::to_value(&params).map_err(|error| format!("internal: {error}"))?;
    let stopped = run_with_receipt(
        store,
        "orch_stop",
        request_id,
        &dispatch.run_id,
        &payload,
        now,
        |tx| {
            commands::stop_dispatch_tx(
                tx,
                &dispatch_id,
                breaker_threshold,
                now,
                super::store::StopCause::Coordinator,
            )
        },
    )?;
    let _ = lifecycle::detect_stuck(store, &stopped.run_id, now);
    Ok(stopped)
}

/// `orch_retry` core: delegates to PH05 `lifecycle::retry_dispatch` (which
/// already wraps the change in an `orch_retry` receipt keyed by the tool call
/// id), optionally overriding the worker isolation, then touches the Run.
#[cfg(test)]
pub(crate) fn retry_in_store(
    store: &SchedulerStore,
    session_id: &SessionId,
    request_id: &str,
    params: OrchRetryParams,
    now: SafeU64,
) -> Result<OrchDispatch, String> {
    let (dispatch, _token) = retry_in_store_issued(store, session_id, request_id, params, now)?;
    Ok(dispatch)
}

/// Like [`retry_in_store`] but also returns the raw worker token issued for
/// the new dispatch (PH12); a replayed receipt returns `None`.
pub(crate) fn retry_in_store_issued(
    store: &SchedulerStore,
    session_id: &SessionId,
    request_id: &str,
    params: OrchRetryParams,
    now: SafeU64,
) -> Result<(OrchDispatch, Option<WorkerToken>), String> {
    let dispatch_id = OrchDispatchId::from(params.dispatch_id.clone());
    let previous = load_owned_dispatch(store, session_id, &dispatch_id)?;
    let request = RetryDispatchRequest {
        method: "orch_retry".to_string(),
        request_id: request_id.to_string(),
        dispatch_id,
        worktree_id: None,
        isolation: params.isolation,
    };
    let (outcome, token) =
        lifecycle::retry_dispatch_issued(store, &request, now).map_err(lifecycle_error)?;
    // A replayed receipt changed nothing; skip the run touch so no extra
    // `orch/update` event is logged for an idempotent retry.
    if !outcome.replayed {
        touch_run(store, &previous.run_id, now)?;
    }
    Ok((outcome.result.dispatch, token))
}

/// Host service bound to sessions (`Session::set_orchestration_service`).
pub struct HostOrchestrationService {
    state: Weak<HostState>,
}

impl HostOrchestrationService {
    #[must_use]
    pub fn new(state: &Arc<HostState>) -> Arc<Self> {
        Arc::new(Self {
            state: Arc::downgrade(state),
        })
    }

    fn state(&self) -> Result<Arc<HostState>, String> {
        self.state
            .upgrade()
            .ok_or_else(|| "internal: runtime host đã đóng".to_string())
    }

    /// Upgrades the host and re-checks `orchestration.enabled` before every
    /// command (the session handler and service attach already gate on it).
    fn enabled_state(&self) -> Result<Arc<HostState>, String> {
        let state = self.state()?;
        if !state.settings_snapshot().effective_orchestration_enabled() {
            return Err(
                "policy_denied: orchestration đang tắt (orchestration.enabled=false)".to_string(),
            );
        }
        Ok(state)
    }
}

impl OrchestrationService for HostOrchestrationService {
    fn plan<'a>(
        &'a self,
        caller: OrchCaller,
        params: OrchPlanParams,
    ) -> BoxFuture<'a, Result<OrchPlanOutcome, String>> {
        Box::pin(async move {
            let state = self.enabled_state()?;
            let outcome = plan_in_store(
                state.scheduler.store(),
                &caller.session_id,
                params,
                now_safe(),
            );
            if outcome.is_ok() {
                flush_orch_updates(&state).await;
            }
            outcome
        })
    }

    fn start<'a>(
        &'a self,
        caller: OrchCaller,
        params: OrchStartParams,
    ) -> BoxFuture<'a, Result<OrchStartOutcome, String>> {
        Box::pin(async move {
            let state = self.enabled_state()?;
            let settings = state.settings_snapshot();
            if params.agent.trim() != "internal"
                && !settings.effective_orchestration_external_workers_enabled()
            {
                return Err(
                    "policy_denied: external workers are disabled (orchestration.external_workers_enabled=false)"
                        .to_string(),
                );
            }
            let max_depth = settings.effective_orchestration_max_depth();
            let now = now_safe();
            check_brief_for_dispatch(&state, &caller.session_id, &params)?;
            let caller_worker = state
                .session(&caller.session_id)
                .and_then(|actor| actor.session.worker_context().ok().flatten());
            let (outcome, parent, token) = match caller_worker {
                Some(worker) => {
                    let (outcome, token) = start_helper_in_store_issued(
                        state.scheduler.store(),
                        &worker,
                        params,
                        now,
                        max_depth,
                    )?;
                    (outcome, Some(worker.dispatch_id), token)
                }
                None => {
                    let (outcome, token) = start_in_store_issued(
                        state.scheduler.store(),
                        &caller.session_id,
                        params,
                        now,
                        max_depth,
                    )?;
                    (outcome, None, token)
                }
            };
            state
                .orchestration_tokens
                .store(outcome.dispatch_id.clone(), token);
            super::workers::enqueue(&state, outcome.dispatch_id.clone(), parent);
            flush_orch_updates(&state).await;
            Ok(outcome)
        })
    }

    fn status<'a>(
        &'a self,
        caller: OrchCaller,
        params: OrchStatusParams,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            let state = self.enabled_state()?;
            flush_orch_updates(&state).await;
            status_in_store(state.scheduler.store(), &caller.session_id, params)
        })
    }

    fn reply<'a>(
        &'a self,
        caller: OrchCaller,
        params: OrchReplyParams,
    ) -> BoxFuture<'a, Result<OrchMessage, String>> {
        Box::pin(async move {
            let state = self.enabled_state()?;
            let now = now_safe();
            let store = state.scheduler.store();
            let message_id = OrchMessageId::from(params.message_id.clone());
            let original = store
                .get_orch_message(&message_id)
                .map_err(store_error)?
                .ok_or_else(|| format!("not_found: message {message_id} not found"))?;
            load_owned_run(store, &caller.session_id, &original.run_id)?;
            if original.kind == OrchMessageKind::Approval && original.r#from == "system" {
                let Some(decision) = params.decision else {
                    return Err(
                        "invalid_params: approval replies require decision \"allow\" or \"deny\""
                            .to_string(),
                    );
                };
                let payload =
                    serde_json::to_value(&params).map_err(|error| format!("internal: {error}"))?;
                let payload_hash = lifecycle::receipt_payload_hash(&payload);
                let answer = super::approvals::coordinator_reply(
                    &state,
                    &original,
                    decision,
                    &params.body,
                    caller.tool_call_id.as_str(),
                    &payload_hash,
                    now,
                )
                .await
                .map_err(|error| error.wire())?;
                flush_orch_updates(&state).await;
                return Ok(answer);
            }
            if params.decision.is_some() {
                return Err(
                    "invalid_params: decision is only valid for approval messages".to_string(),
                );
            }
            let outcome = reply_in_store(
                store,
                &caller.session_id,
                caller.tool_call_id.as_str(),
                params,
                "coordinator",
                now,
            );
            if let Ok(message) = &outcome {
                state.orchestration_wake.notify_message(message);
                flush_orch_updates(&state).await;
            }
            outcome
        })
    }

    fn gate<'a>(
        &'a self,
        caller: OrchCaller,
        params: OrchGateParams,
    ) -> BoxFuture<'a, Result<OrchGate, String>> {
        Box::pin(async move {
            let state = self.enabled_state()?;
            let outcome = gate_in_store(
                state.scheduler.store(),
                &caller.session_id,
                caller.tool_call_id.as_str(),
                params,
                now_safe(),
            );
            if let Ok(gate) = &outcome {
                state
                    .orchestration_wake
                    .notify_mailbox(&run_mailbox(&gate.run_id));
                flush_orch_updates(&state).await;
            }
            outcome
        })
    }

    fn stop<'a>(
        &'a self,
        caller: OrchCaller,
        params: OrchStopParams,
    ) -> BoxFuture<'a, Result<OrchDispatch, String>> {
        Box::pin(async move {
            let state = self.enabled_state()?;
            let breaker_threshold = state
                .settings_snapshot()
                .effective_circuit_breaker_failures();
            let now = now_safe();
            let dispatch = stop_in_store(
                state.scheduler.store(),
                &caller.session_id,
                caller.tool_call_id.as_str(),
                params,
                now,
                breaker_threshold,
            )?;
            let outcome = super::workers::finish_stop(
                &state,
                dispatch,
                now,
                breaker_threshold,
                super::store::StopCause::Coordinator,
            )
            .await
            .map_err(|error| error.to_string());
            if let Ok(dispatch) = &outcome {
                state.orchestration_tokens.remove(&dispatch.id);
                state
                    .orchestration_wake
                    .notify_mailbox(&run_mailbox(&dispatch.run_id));
            }
            flush_orch_updates(&state).await;
            outcome
        })
    }

    fn retry<'a>(
        &'a self,
        caller: OrchCaller,
        params: OrchRetryParams,
    ) -> BoxFuture<'a, Result<OrchDispatch, String>> {
        Box::pin(async move {
            let state = self.enabled_state()?;
            let (dispatch, token) = retry_in_store_issued(
                state.scheduler.store(),
                &caller.session_id,
                caller.tool_call_id.as_str(),
                params,
                now_safe(),
            )?;
            if let Some(token) = token {
                state.orchestration_tokens.store(dispatch.id.clone(), token);
            }
            let parent = dispatch
                .retry_of
                .as_ref()
                .and_then(|previous| state.orchestration_workers.parent_of(previous));
            super::workers::enqueue(&state, dispatch.id.clone(), parent);
            state
                .orchestration_wake
                .notify_mailbox(&run_mailbox(&dispatch.run_id));
            flush_orch_updates(&state).await;
            Ok(dispatch)
        })
    }
}

impl OrchestrationWorkerService for HostOrchestrationService {
    fn ask<'a>(
        &'a self,
        caller: OrchWorkerCaller,
        params: OrchAskParams,
    ) -> BoxFuture<'a, Result<OrchAskOutcome, String>> {
        Box::pin(async move {
            // A running worker finishes normally even if the flag was toggled
            // off mid-run (PH10/PH11 handle mass stops).
            let state = self.state()?;
            super::workers::worker_ask(&state, &caller, params).await
        })
    }

    fn note<'a>(
        &'a self,
        caller: OrchWorkerCaller,
        params: OrchNoteParams,
    ) -> BoxFuture<'a, Result<OrchTask, String>> {
        Box::pin(async move {
            let state = self.state()?;
            super::workers::worker_note(&state, &caller, params).await
        })
    }

    fn done<'a>(
        &'a self,
        caller: OrchWorkerCaller,
        params: OrchDoneParams,
    ) -> BoxFuture<'a, Result<OrchWorkerDoneOutcome, String>> {
        Box::pin(async move {
            let state = self.state()?;
            super::workers::worker_done(&state, &caller, params).await
        })
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;
    use tempfile::tempdir;
    use windagent_agent::orchestration::OrchPlanTask;
    use windagent_protocol::v3::{
        OrchDispatchState, OrchGateState, OrchIsolation, OrchWorkerState,
    };

    use super::super::mailbox::{
        SendMessage, SendOptions, dispatch_mailbox, receive_batch, run_mailbox, send_message,
    };
    use super::*;

    fn open_store() -> (SchedulerStore, TempDir) {
        let dir = tempdir().unwrap();
        let store = SchedulerStore::open(&dir.path().join("scheduler.sqlite")).unwrap();
        (store, dir)
    }

    fn task(key: &str, deps: &[&str]) -> OrchPlanTask {
        OrchPlanTask {
            key: key.to_string(),
            title: format!("Task {key}"),
            spec: format!("Spec {key}"),
            deps: deps.iter().map(|dep| (*dep).to_string()).collect(),
            parent_key: None,
        }
    }

    fn plan_one(store: &SchedulerStore, session: &SessionId, now: SafeU64) -> OrchPlanOutcome {
        plan_in_store(
            store,
            session,
            OrchPlanParams {
                objective: Some("Ship feature".to_string()),
                run_id: None,
                tasks: vec![task("a", &[]), task("b", &["a"])],
            },
            now,
        )
        .unwrap()
    }

    #[test]
    fn a_brief_that_leaves_no_room_to_work_is_refused() {
        let check = |window, max_output, instructions, spec| {
            check_brief(
                WorkerKind::Docs,
                window,
                max_output,
                17_000,
                instructions,
                spec,
            )
        };
        assert_eq!(check(262_144, None, 32_000, 40_000), Ok(()));
        // Small local models (small output limit) still accept a short brief.
        assert_eq!(check(32_768, Some(4_096), 0, 2_000), Ok(()));
        let long = check(131_072, None, 0, 600_000).unwrap_err();
        assert!(long.starts_with("invalid_params:"), "{long}");
        assert!(
            long.contains("token") && long.contains("đường dẫn"),
            "{long}"
        );
    }

    fn start_params(task_id: &str) -> OrchStartParams {
        OrchStartParams {
            task_id: task_id.to_string(),
            agent: "internal".to_string(),
            model_ref: None,
            effort: None,
            kind: None,
            isolation: OrchIsolation::Shared,
            worktree_id: None,
        }
    }

    fn worker_question(
        store: &SchedulerStore,
        run_id: &OrchRunId,
        dispatch: &OrchDispatch,
        now: SafeU64,
    ) -> OrchMessage {
        send_message(
            store,
            &SendMessage {
                run_id: run_id.clone(),
                from: "agent:internal".to_string(),
                sender_dispatch_id: Some(dispatch.id.clone()),
                to: run_mailbox(run_id),
                kind: OrchMessageKind::Question,
                subject: "Which branch?".to_string(),
                body: "main or dev?".to_string(),
                thread_id: None,
            },
            &SendOptions::default(),
            now,
        )
        .unwrap()
    }

    #[test]
    fn plan_creates_run_and_dag_then_adds_to_the_current_run() {
        let (store, _dir) = open_store();
        let session = SessionId::from("sess_coord");
        let now = SafeU64::new(1_000);
        let outcome = plan_in_store(
            &store,
            &session,
            OrchPlanParams {
                objective: Some("Ship feature".to_string()),
                run_id: None,
                tasks: vec![task("a", &[]), task("b", &["a"]), task("c", &["a"])],
            },
            now,
        )
        .unwrap();
        assert!(outcome.created_run);
        assert_eq!(outcome.tasks.len(), 3);
        let a = outcome.tasks[0].clone();
        let b = outcome.tasks[1].clone();
        let c = outcome.tasks[2].clone();
        assert_eq!(a.state, OrchTaskState::Ready);
        assert_eq!(b.state, OrchTaskState::Pending);
        assert_eq!(c.state, OrchTaskState::Pending);
        assert_eq!(b.deps, vec![a.id.clone()]);
        assert_eq!(c.deps, vec![a.id.clone()]);
        assert_eq!(a.key, "a");

        // Second plan on the same session extends the same Run.
        let more = plan_in_store(
            &store,
            &session,
            OrchPlanParams {
                objective: Some("ignored".to_string()),
                run_id: None,
                tasks: vec![task("d", &[b.id.as_str()])],
            },
            SafeU64::new(2_000),
        )
        .unwrap();
        assert!(!more.created_run);
        assert_eq!(more.run_id, outcome.run_id);
        assert_eq!(more.tasks[0].state, OrchTaskState::Pending);
        assert_eq!(more.tasks[0].deps, vec![b.id.clone()]);

        let run = store.get_orch_run(&outcome.run_id).unwrap().unwrap();
        assert_eq!(run.objective, "Ship feature");
        assert_eq!(run.coordinator_session_id, session);
        assert_eq!(run.updated_ms, SafeU64::new(2_000));
        assert_eq!(
            store.list_orch_tasks(&outcome.run_id, None).unwrap().len(),
            4
        );
    }

    #[test]
    fn plan_rejects_invalid_batches_without_leaving_a_run_behind() {
        let (store, _dir) = open_store();
        let session = SessionId::from("sess_coord");
        let now = SafeU64::new(1_000);
        let cases: Vec<OrchPlanParams> = vec![
            OrchPlanParams {
                objective: Some("x".to_string()),
                run_id: None,
                tasks: vec![task("a", &["a"])],
            },
            OrchPlanParams {
                objective: Some("x".to_string()),
                run_id: None,
                tasks: vec![task("a", &["b"]), task("b", &["a"])],
            },
            OrchPlanParams {
                objective: Some("x".to_string()),
                run_id: None,
                tasks: vec![task("a", &["missing"])],
            },
            OrchPlanParams {
                objective: None,
                run_id: None,
                tasks: vec![task("a", &[])],
            },
            OrchPlanParams {
                objective: Some(" ".to_string()),
                run_id: None,
                tasks: vec![task("a", &[])],
            },
            OrchPlanParams {
                objective: Some("x".to_string()),
                run_id: None,
                tasks: vec![OrchPlanTask {
                    parent_key: Some("missing".to_string()),
                    ..task("a", &[])
                }],
            },
        ];
        for params in cases {
            let error = plan_in_store(&store, &session, params, now).unwrap_err();
            assert!(error.starts_with("invalid_params:"), "{error}");
        }
        assert!(store.list_orch_runs().unwrap().is_empty());
    }

    #[test]
    fn plan_and_status_enforce_run_ownership() {
        let (store, _dir) = open_store();
        let owner = SessionId::from("sess_owner");
        let other = SessionId::from("sess_other");
        let now = SafeU64::new(1_000);
        let outcome = plan_in_store(
            &store,
            &owner,
            OrchPlanParams {
                objective: Some("Own".to_string()),
                run_id: None,
                tasks: vec![task("a", &[])],
            },
            now,
        )
        .unwrap();

        let denied = plan_in_store(
            &store,
            &other,
            OrchPlanParams {
                objective: None,
                run_id: Some(outcome.run_id.as_str().to_string()),
                tasks: vec![task("b", &[])],
            },
            now,
        )
        .unwrap_err();
        assert!(denied.starts_with("policy_denied:"), "{denied}");
        let denied = status_in_store(
            &store,
            &other,
            OrchStatusParams {
                run_id: Some(outcome.run_id.as_str().to_string()),
            },
        )
        .unwrap_err();
        assert!(denied.starts_with("policy_denied:"), "{denied}");
        let missing = status_in_store(
            &store,
            &owner,
            OrchStatusParams {
                run_id: Some("run_missing".to_string()),
            },
        )
        .unwrap_err();
        assert!(missing.starts_with("not_found:"), "{missing}");
        let none = status_in_store(&store, &other, OrchStatusParams { run_id: None }).unwrap_err();
        assert!(none.starts_with("not_found:"), "{none}");

        let status = status_in_store(&store, &owner, OrchStatusParams { run_id: None }).unwrap();
        assert_eq!(status["run"]["id"], outcome.run_id.as_str());
        assert_eq!(status["tasks"].as_array().map(Vec::len), Some(1));
        assert_eq!(status["ready_tasks"][0], outcome.tasks[0].id.as_str());
        assert_eq!(status["dispatches"].as_array().map(Vec::len), Some(0));
        assert_eq!(status["gates"].as_array().map(Vec::len), Some(0));
        assert_eq!(status["unread_messages"].as_array().map(Vec::len), Some(0));
    }

    #[test]
    fn start_creates_pending_dispatch_and_enforces_ready_task_and_ownership() {
        let (store, _dir) = open_store();
        let owner = SessionId::from("sess_owner");
        let other = SessionId::from("sess_other");
        let outcome = plan_one(&store, &owner, SafeU64::new(1_000));
        let ready_id = outcome.tasks[0].id.as_str().to_string();
        let pending_id = outcome.tasks[1].id.as_str().to_string();

        let denied = start_in_store(
            &store,
            &other,
            start_params(&ready_id),
            SafeU64::new(1_100),
            2,
        )
        .unwrap_err();
        assert!(denied.starts_with("policy_denied:"), "{denied}");

        let not_ready = start_in_store(
            &store,
            &owner,
            start_params(&pending_id),
            SafeU64::new(1_100),
            2,
        )
        .unwrap_err();
        assert!(not_ready.starts_with("lifecycle_conflict:"), "{not_ready}");

        let missing = start_in_store(
            &store,
            &owner,
            start_params("task_missing"),
            SafeU64::new(1_100),
            2,
        )
        .unwrap_err();
        assert!(missing.starts_with("not_found:"), "{missing}");

        let bad_model = start_in_store(
            &store,
            &owner,
            OrchStartParams {
                model_ref: Some("no-slash".to_string()),
                ..start_params(&ready_id)
            },
            SafeU64::new(1_100),
            2,
        )
        .unwrap_err();
        assert!(bad_model.starts_with("invalid_params:"), "{bad_model}");

        for (agent, kind) in [
            ("internal", "Docs"),
            ("internal", "admin"),
            ("codex", "docs"),
        ] {
            let refused = start_in_store(
                &store,
                &owner,
                OrchStartParams {
                    agent: agent.to_string(),
                    kind: Some(kind.to_string()),
                    isolation: OrchIsolation::Worktree,
                    ..start_params(&ready_id)
                },
                SafeU64::new(1_120),
                2,
            )
            .unwrap_err();
            assert!(
                refused.starts_with("invalid_params:"),
                "{agent}/{kind}: {refused}"
            );
        }

        // External agents (PH13) require isolation=worktree; unknown agents
        // are rejected by name.
        let external_shared = start_in_store(
            &store,
            &owner,
            OrchStartParams {
                agent: "codex".to_string(),
                ..start_params(&ready_id)
            },
            SafeU64::new(1_150),
            2,
        )
        .unwrap_err();
        assert!(
            external_shared.starts_with("invalid_params:") && external_shared.contains("worktree"),
            "{external_shared}"
        );
        let unknown_agent = start_in_store(
            &store,
            &owner,
            OrchStartParams {
                agent: "bogus".to_string(),
                isolation: OrchIsolation::Worktree,
                ..start_params(&ready_id)
            },
            SafeU64::new(1_160),
            2,
        )
        .unwrap_err();
        assert!(
            unknown_agent.starts_with("invalid_params:"),
            "{unknown_agent}"
        );
        let started = start_in_store(
            &store,
            &owner,
            OrchStartParams {
                agent: "internal".to_string(),
                model_ref: Some("openai/gpt-5".to_string()),
                effort: Some("high".to_string()),
                kind: Some(" docs ".to_string()),
                isolation: OrchIsolation::Worktree,
                worktree_id: Some("wt-1".to_string()),
                ..start_params(&ready_id)
            },
            SafeU64::new(1_200),
            2,
        )
        .unwrap();
        assert_eq!(started.state, OrchDispatchState::Pending);
        assert_eq!(started.task_id.as_str(), ready_id);
        let dispatch = store
            .get_orch_dispatch(&started.dispatch_id)
            .unwrap()
            .unwrap();
        assert_eq!(dispatch.state, OrchDispatchState::Pending);
        assert_eq!(dispatch.worker.state, OrchWorkerState::Starting);
        assert_eq!(dispatch.worker.agent, "internal");
        assert_eq!(dispatch.worker.kind.as_deref(), Some("docs"));
        assert_eq!(
            dispatch.worker.model_ref,
            Some(ModelRef {
                provider_id: ProviderId::from("openai"),
                model_id: ModelId::from("gpt-5"),
            })
        );
        assert_eq!(dispatch.worker.effort.as_deref(), Some("high"));
        assert_eq!(dispatch.worker.isolation, OrchIsolation::Worktree);
        assert_eq!(dispatch.worker.worktree_id.as_deref(), Some("wt-1"));
        assert_eq!(dispatch.depth, SafeU64::new(1));
        assert_eq!(dispatch.retry_of, None);
        let task = store.get_orch_task(&started.task_id).unwrap().unwrap();
        assert_eq!(task.state, OrchTaskState::Dispatched);

        // Starting the same task again conflicts.
        let again = start_in_store(
            &store,
            &owner,
            start_params(&ready_id),
            SafeU64::new(1_300),
            2,
        )
        .unwrap_err();
        assert!(again.starts_with("lifecycle_conflict:"), "{again}");
    }

    #[test]
    fn reply_sends_one_answer_per_thread_and_replays_receipts() {
        let (store, _dir) = open_store();
        let owner = SessionId::from("sess_owner");
        let other = SessionId::from("sess_other");
        let now = SafeU64::new(1_000);
        let outcome = plan_one(&store, &owner, now);
        let started = start_in_store(
            &store,
            &owner,
            start_params(outcome.tasks[0].id.as_str()),
            SafeU64::new(1_100),
            2,
        )
        .unwrap();
        let dispatch = store
            .get_orch_dispatch(&started.dispatch_id)
            .unwrap()
            .unwrap();
        let question = worker_question(&store, &outcome.run_id, &dispatch, SafeU64::new(1_200));
        let params = OrchReplyParams {
            message_id: question.id.as_str().to_string(),
            body: "Dùng main.".to_string(),
            decision: None,
        };

        // Another session cannot answer.
        let denied = reply_in_store(
            &store,
            &other,
            "call-1",
            params.clone(),
            "coordinator",
            SafeU64::new(1_300),
        )
        .unwrap_err();
        assert!(denied.starts_with("policy_denied:"), "{denied}");

        // First answer succeeds and lands in the worker's dispatch mailbox.
        let answer = reply_in_store(
            &store,
            &owner,
            "call-1",
            params.clone(),
            "coordinator",
            SafeU64::new(1_300),
        )
        .unwrap();
        assert_eq!(answer.kind, OrchMessageKind::Answer);
        assert_eq!(answer.r#from, "coordinator");
        assert_eq!(answer.to, dispatch_mailbox(&dispatch.id));
        assert_eq!(answer.subject, "Re: Which branch?");
        assert_eq!(answer.body, "Dùng main.");
        assert_eq!(answer.thread_id.as_deref(), Some(question.id.as_str()));
        assert_eq!(answer.dispatch_id.as_ref(), Some(&dispatch.id));
        let batch = receive_batch(
            &store,
            &dispatch_mailbox(&dispatch.id),
            None,
            SafeU64::new(1_350),
        )
        .unwrap()
        .expect("worker batch");
        assert_eq!(batch.messages.len(), 1);
        assert_eq!(batch.messages[0].id, answer.id);

        // Replaying the same tool call returns the stored answer without a
        // second message.
        let replayed = reply_in_store(
            &store,
            &owner,
            "call-1",
            params.clone(),
            "coordinator",
            SafeU64::new(1_400),
        )
        .unwrap();
        assert_eq!(replayed.id, answer.id);

        // Same tool call id with a different payload conflicts.
        let conflict = reply_in_store(
            &store,
            &owner,
            "call-1",
            OrchReplyParams {
                body: "Dùng dev.".to_string(),
                ..params.clone()
            },
            "coordinator",
            SafeU64::new(1_450),
        )
        .unwrap_err();
        assert!(conflict.starts_with("request_conflict:"), "{conflict}");

        // A new tool call answering the same thread loses (first answer wins).
        let second = reply_in_store(
            &store,
            &owner,
            "call-2",
            OrchReplyParams {
                body: "Dùng dev.".to_string(),
                ..params.clone()
            },
            "coordinator",
            SafeU64::new(1_500),
        )
        .unwrap_err();
        assert!(second.starts_with("answer_conflict:"), "{second}");

        let all = store.list_orch_messages(&outcome.run_id, false).unwrap();
        assert_eq!(
            all.iter()
                .filter(|message| message.kind == OrchMessageKind::Answer)
                .count(),
            1
        );

        // Non-question/approval messages cannot be answered.
        let worker_done = send_message(
            &store,
            &SendMessage {
                run_id: outcome.run_id.clone(),
                from: "agent:internal".to_string(),
                sender_dispatch_id: Some(dispatch.id.clone()),
                to: run_mailbox(&outcome.run_id),
                kind: OrchMessageKind::WorkerDone,
                subject: "done".to_string(),
                body: "done".to_string(),
                thread_id: None,
            },
            &SendOptions::default(),
            SafeU64::new(1_600),
        )
        .unwrap();
        let rejected = reply_in_store(
            &store,
            &owner,
            "call-3",
            OrchReplyParams {
                message_id: worker_done.id.as_str().to_string(),
                body: "ok".to_string(),
                decision: None,
            },
            "coordinator",
            SafeU64::new(1_700),
        )
        .unwrap_err();
        assert!(rejected.starts_with("invalid_params:"), "{rejected}");

        let missing = reply_in_store(
            &store,
            &owner,
            "call-4",
            OrchReplyParams {
                message_id: "msg_missing".to_string(),
                body: "ok".to_string(),
                decision: None,
            },
            "coordinator",
            SafeU64::new(1_700),
        )
        .unwrap_err();
        assert!(missing.starts_with("not_found:"), "{missing}");
    }

    #[test]
    fn gate_open_resolve_is_receipted_and_idempotent() {
        let (store, _dir) = open_store();
        let owner = SessionId::from("sess_owner");
        let other = SessionId::from("sess_other");
        let now = SafeU64::new(1_000);
        let outcome = plan_one(&store, &owner, now);
        let task_id = outcome.tasks[0].id.as_str().to_string();
        let open = OrchGateParams {
            action: OrchGateAction::Open,
            task_id: Some(task_id.clone()),
            gate_id: None,
            question: Some("Ship it?".to_string()),
            options: Some(vec!["yes".to_string(), "no".to_string()]),
            resolution: None,
        };

        let denied = gate_in_store(
            &store,
            &other,
            "call-open",
            open.clone(),
            SafeU64::new(1_100),
        )
        .unwrap_err();
        assert!(denied.starts_with("policy_denied:"), "{denied}");

        let gate = gate_in_store(
            &store,
            &owner,
            "call-open",
            open.clone(),
            SafeU64::new(1_100),
        )
        .unwrap();
        assert_eq!(gate.state, OrchGateState::Pending);
        assert_eq!(gate.question, "Ship it?");
        assert_eq!(gate.options, vec!["yes".to_string(), "no".to_string()]);
        assert_eq!(
            store
                .get_orch_task(&outcome.tasks[0].id)
                .unwrap()
                .unwrap()
                .state,
            OrchTaskState::Blocked
        );

        // Replaying the same tool call returns the stored gate; only one gate row.
        let replayed = gate_in_store(
            &store,
            &owner,
            "call-open",
            open.clone(),
            SafeU64::new(1_150),
        )
        .unwrap();
        assert_eq!(replayed, gate);
        assert_eq!(store.list_orch_gates(&outcome.run_id).unwrap().len(), 1);

        let resolve = |resolution: &str| OrchGateParams {
            action: OrchGateAction::Resolve,
            task_id: None,
            gate_id: Some(gate.id.as_str().to_string()),
            question: None,
            options: None,
            resolution: Some(resolution.to_string()),
        };

        let bad_option = gate_in_store(
            &store,
            &owner,
            "call-res-0",
            resolve("maybe"),
            SafeU64::new(1_200),
        )
        .unwrap_err();
        assert!(bad_option.starts_with("invalid_params:"), "{bad_option}");

        let resolved = gate_in_store(
            &store,
            &owner,
            "call-res-1",
            resolve("yes"),
            SafeU64::new(1_250),
        )
        .unwrap();
        assert_eq!(resolved.state, OrchGateState::Resolved);
        assert_eq!(resolved.resolution.as_deref(), Some("yes"));
        assert_eq!(resolved.resolved_ms, Some(SafeU64::new(1_250)));
        assert_eq!(
            store
                .get_orch_task(&outcome.tasks[0].id)
                .unwrap()
                .unwrap()
                .state,
            OrchTaskState::Ready
        );

        // Receipt replay of the same resolve call returns the stored gate.
        let replayed = gate_in_store(
            &store,
            &owner,
            "call-res-1",
            resolve("yes"),
            SafeU64::new(1_300),
        )
        .unwrap();
        assert_eq!(replayed, resolved);

        // A new call with the same answer is an idempotent no-op.
        let again = gate_in_store(
            &store,
            &owner,
            "call-res-2",
            resolve("yes"),
            SafeU64::new(1_350),
        )
        .unwrap();
        assert_eq!(again, resolved);

        // A new call with a different answer conflicts.
        let conflict = gate_in_store(
            &store,
            &owner,
            "call-res-3",
            resolve("no"),
            SafeU64::new(1_400),
        )
        .unwrap_err();
        assert!(conflict.starts_with("answer_conflict:"), "{conflict}");

        let missing = gate_in_store(
            &store,
            &owner,
            "call-res-4",
            OrchGateParams {
                gate_id: Some("gate_missing".to_string()),
                ..resolve("yes")
            },
            SafeU64::new(1_450),
        )
        .unwrap_err();
        assert!(missing.starts_with("not_found:"), "{missing}");
    }

    #[test]
    fn stop_and_retry_are_receipted_and_retry_overrides_isolation() {
        let (store, _dir) = open_store();
        let owner = SessionId::from("sess_owner");
        let other = SessionId::from("sess_other");
        let now = SafeU64::new(1_000);
        let outcome = plan_one(&store, &owner, now);
        let task_id = outcome.tasks[0].id.clone();
        let started = start_in_store(
            &store,
            &owner,
            start_params(task_id.as_str()),
            SafeU64::new(1_100),
            2,
        )
        .unwrap();
        let dispatch_id = started.dispatch_id.as_str().to_string();

        let denied = stop_in_store(
            &store,
            &other,
            "call-stop",
            OrchStopParams {
                dispatch_id: dispatch_id.clone(),
            },
            SafeU64::new(1_200),
            3,
        )
        .unwrap_err();
        assert!(denied.starts_with("policy_denied:"), "{denied}");

        let stopped = stop_in_store(
            &store,
            &owner,
            "call-stop",
            OrchStopParams {
                dispatch_id: dispatch_id.clone(),
            },
            SafeU64::new(1_200),
            3,
        )
        .unwrap();
        assert_eq!(stopped.state, OrchDispatchState::Failed);
        assert_eq!(stopped.worker.state, OrchWorkerState::Stopped);
        assert_eq!(
            stopped.outcome,
            Some(windagent_protocol::v3::OrchOutcome::Failed)
        );
        assert_eq!(
            store.get_orch_task(&task_id).unwrap().unwrap().state,
            OrchTaskState::Ready
        );

        // Receipt replay returns the stored dispatch even though the row is terminal.
        let replayed = stop_in_store(
            &store,
            &owner,
            "call-stop",
            OrchStopParams {
                dispatch_id: dispatch_id.clone(),
            },
            SafeU64::new(1_250),
            3,
        )
        .unwrap();
        assert_eq!(replayed, stopped);

        let retry_params = OrchRetryParams {
            dispatch_id: dispatch_id.clone(),
            isolation: Some(OrchIsolation::Worktree),
        };
        let denied_retry = retry_in_store(
            &store,
            &other,
            "call-retry",
            retry_params.clone(),
            SafeU64::new(1_300),
        )
        .unwrap_err();
        assert!(denied_retry.starts_with("policy_denied:"), "{denied_retry}");

        let retried = retry_in_store(
            &store,
            &owner,
            "call-retry",
            retry_params.clone(),
            SafeU64::new(1_300),
        )
        .unwrap();
        assert_ne!(retried.id.as_str(), dispatch_id);
        assert_eq!(
            retried.retry_of.as_ref().map(OrchDispatchId::as_str),
            Some(dispatch_id.as_str())
        );
        assert_eq!(retried.state, OrchDispatchState::Pending);
        assert_eq!(retried.worker.isolation, OrchIsolation::Worktree);
        let task = store.get_orch_task(&task_id).unwrap().unwrap();
        assert_eq!(task.state, OrchTaskState::Dispatched);
        assert_eq!(task.attempt, SafeU64::new(1));
        assert_eq!(
            store
                .get_orch_run(&outcome.run_id)
                .unwrap()
                .unwrap()
                .updated_ms,
            SafeU64::new(1_300)
        );

        // Receipt replay of the same retry call returns the same new dispatch.
        let replayed = retry_in_store(
            &store,
            &owner,
            "call-retry",
            retry_params.clone(),
            SafeU64::new(1_400),
        )
        .unwrap();
        assert_eq!(replayed, retried);
        assert_eq!(
            store.list_orch_dispatches(&outcome.run_id).unwrap().len(),
            2
        );

        // Same tool call id with a different payload conflicts.
        let conflict = retry_in_store(
            &store,
            &owner,
            "call-retry",
            OrchRetryParams {
                isolation: Some(OrchIsolation::Shared),
                ..retry_params
            },
            SafeU64::new(1_500),
        )
        .unwrap_err();
        assert!(conflict.starts_with("request_conflict:"), "{conflict}");
    }

    #[test]
    fn stop_pending_dispatch_trips_breaker_and_escalates_to_run_mailbox() {
        let (store, _dir) = open_store();
        let owner = SessionId::from("sess_owner");
        let outcome = plan_one(&store, &owner, SafeU64::new(1_000));
        let task_id = outcome.tasks[0].id.clone();
        let started = start_in_store(
            &store,
            &owner,
            start_params(task_id.as_str()),
            SafeU64::new(1_100),
            2,
        )
        .unwrap();
        let stopped = stop_in_store(
            &store,
            &owner,
            "call-stop",
            OrchStopParams {
                dispatch_id: started.dispatch_id.as_str().to_string(),
            },
            SafeU64::new(1_200),
            1,
        )
        .unwrap();
        assert_eq!(stopped.state, OrchDispatchState::CircuitBroken);
        assert_eq!(
            store.get_orch_task(&task_id).unwrap().unwrap().state,
            OrchTaskState::Failed
        );
        let batch = receive_batch(
            &store,
            &run_mailbox(&outcome.run_id),
            None,
            SafeU64::new(1_300),
        )
        .unwrap()
        .expect("escalation mail");
        assert!(
            batch
                .messages
                .iter()
                .any(|message| message.kind == OrchMessageKind::Escalation)
        );
    }
}
