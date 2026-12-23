//! Task/Dispatch/Worker state machine, DAG validation, fencing, circuit
//! breaker, receipts and stuck detection for orchestration
//! (DOC-AUTO-005 · DES-ORCH-002, DES-ORCH-003, DES-ORCH-004, DES-ORCH-005).
//!
//! Every transition runs in one SQLite transaction on the scheduler store's
//! shared connection; completing a task also promotes its dependents inside
//! that same transaction. Illegal edges return an error carrying
//! [`ErrorCode::LifecycleConflict`]; invalid batches (unknown/self/cyclic
//! dependencies, bad keys) return [`ErrorCode::InvalidParams`] without
//! writing anything.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

use rusqlite::{Connection, Transaction, params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sha2::{Digest, Sha256};
use windagent_protocol::v3::{
    ChangeSetId, ErrorCode, OrchDispatch, OrchDispatchId, OrchDispatchState, OrchIsolation,
    OrchMessage, OrchMessageKind, OrchOutcome, OrchRunId, OrchTask, OrchTaskId, OrchTaskState,
    OrchWorker, OrchWorkerState, SafeU64,
};

use super::mailbox::{MailboxError, SendMessage, SendOptions, send_message_tx};
use super::store::{
    OrchReceipt, bare, fetch_orch_dispatch, fetch_orch_dispatches, fetch_orch_dispatches_for_task,
    fetch_orch_receipt, fetch_orch_run, fetch_orch_task, fetch_orch_tasks, fetch_orch_worker,
    insert_orch_dispatch_row, insert_orch_receipt_row, insert_orch_task_row, new_orch_dispatch_id,
    new_orch_task_id, to_i64, touch_orch_run_row,
};
use super::tokens::{self, WorkerToken};
use crate::scheduler::store::{SchedulerStore, StoreError};

/// `from` used on host-generated Run messages (escalation, stuck); `system`
/// is reserved for the host and must not be accepted from tool/RPC callers.
const HOST_SENDER: &str = "system";

/// Lifecycle error carrying the protocol [`ErrorCode`] the RPC layer maps it
/// to. `invalid_params` covers bad batches, `lifecycle_conflict` illegal
/// state edges, `not_found` missing rows and `internal` store failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleError {
    pub code: Box<ErrorCode>,
    pub message: String,
}

impl LifecycleError {
    #[must_use]
    pub fn code(&self) -> &ErrorCode {
        &self.code
    }

    #[must_use]
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self {
            code: Box::new(ErrorCode::InvalidParams),
            message: message.into(),
        }
    }

    #[must_use]
    pub fn lifecycle_conflict(message: impl Into<String>) -> Self {
        Self {
            code: Box::new(ErrorCode::LifecycleConflict),
            message: message.into(),
        }
    }

    #[must_use]
    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            code: Box::new(ErrorCode::NotFound),
            message: message.into(),
        }
    }

    #[must_use]
    pub fn stale_dispatch(message: impl Into<String>) -> Self {
        Self {
            code: Box::new(ErrorCode::StaleDispatch),
            message: message.into(),
        }
    }

    #[must_use]
    pub fn request_conflict(message: impl Into<String>) -> Self {
        Self {
            code: Box::new(ErrorCode::RequestConflict),
            message: message.into(),
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Self {
            code: Box::new(ErrorCode::Internal),
            message: message.into(),
        }
    }
}

impl From<StoreError> for LifecycleError {
    fn from(error: StoreError) -> Self {
        Self::internal(error.to_string())
    }
}

impl From<rusqlite::Error> for LifecycleError {
    fn from(error: rusqlite::Error) -> Self {
        Self::internal(StoreError::from(error).to_string())
    }
}

impl From<serde_json::Error> for LifecycleError {
    fn from(error: serde_json::Error) -> Self {
        Self::internal(error.to_string())
    }
}

impl From<MailboxError> for LifecycleError {
    fn from(error: MailboxError) -> Self {
        Self {
            code: error.code,
            message: error.message,
        }
    }
}

impl std::fmt::Display for LifecycleError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for LifecycleError {}

// -- State transition tables (DES-ORCH-002) --------------------------------

/// Legal `OrchTaskState` edges. Terminal states (`completed`, `failed`) have
/// no outgoing edge; same-state requests are idempotent no-ops in
/// [`transition_task`] and are not edges.
pub const TASK_TRANSITIONS: &[(OrchTaskState, OrchTaskState)] = &[
    (OrchTaskState::Pending, OrchTaskState::Ready),
    (OrchTaskState::Pending, OrchTaskState::Blocked),
    (OrchTaskState::Pending, OrchTaskState::Failed),
    (OrchTaskState::Ready, OrchTaskState::Dispatched),
    (OrchTaskState::Ready, OrchTaskState::Blocked),
    (OrchTaskState::Ready, OrchTaskState::Failed),
    (OrchTaskState::Dispatched, OrchTaskState::Completed),
    (OrchTaskState::Dispatched, OrchTaskState::Ready),
    (OrchTaskState::Dispatched, OrchTaskState::Failed),
    (OrchTaskState::Blocked, OrchTaskState::Ready),
    (OrchTaskState::Blocked, OrchTaskState::Failed),
];

/// Legal `OrchDispatchState` edges.
pub const DISPATCH_TRANSITIONS: &[(OrchDispatchState, OrchDispatchState)] = &[
    (OrchDispatchState::Pending, OrchDispatchState::Dispatched),
    (OrchDispatchState::Pending, OrchDispatchState::Failed),
    (OrchDispatchState::Pending, OrchDispatchState::CircuitBroken),
    (OrchDispatchState::Dispatched, OrchDispatchState::Completed),
    (OrchDispatchState::Dispatched, OrchDispatchState::Failed),
    (
        OrchDispatchState::Dispatched,
        OrchDispatchState::CircuitBroken,
    ),
];

/// Legal `OrchWorkerState` edges (including the rev 2 fence
/// `start_unknown`/`stop_unknown` → `abandoned`).
pub const WORKER_TRANSITIONS: &[(OrchWorkerState, OrchWorkerState)] = &[
    (OrchWorkerState::Starting, OrchWorkerState::Ready),
    (OrchWorkerState::Starting, OrchWorkerState::StartUnknown),
    (OrchWorkerState::Starting, OrchWorkerState::Stopping),
    (OrchWorkerState::Starting, OrchWorkerState::Failed),
    (OrchWorkerState::Starting, OrchWorkerState::Stopped),
    (OrchWorkerState::Starting, OrchWorkerState::Abandoned),
    (OrchWorkerState::StartUnknown, OrchWorkerState::Ready),
    (OrchWorkerState::StartUnknown, OrchWorkerState::Stopping),
    (OrchWorkerState::StartUnknown, OrchWorkerState::Failed),
    (OrchWorkerState::StartUnknown, OrchWorkerState::Stopped),
    (OrchWorkerState::StartUnknown, OrchWorkerState::Abandoned),
    (OrchWorkerState::Ready, OrchWorkerState::StartUnknown),
    (OrchWorkerState::Ready, OrchWorkerState::Succeeded),
    (OrchWorkerState::Ready, OrchWorkerState::Stopping),
    (OrchWorkerState::Ready, OrchWorkerState::Failed),
    (OrchWorkerState::Ready, OrchWorkerState::Abandoned),
    (OrchWorkerState::Stopping, OrchWorkerState::Stopped),
    (OrchWorkerState::Stopping, OrchWorkerState::StopUnknown),
    (OrchWorkerState::Stopping, OrchWorkerState::Ready),
    (OrchWorkerState::Stopping, OrchWorkerState::Failed),
    (OrchWorkerState::Stopping, OrchWorkerState::Abandoned),
    (OrchWorkerState::StopUnknown, OrchWorkerState::Ready),
    (OrchWorkerState::StopUnknown, OrchWorkerState::Stopped),
    (OrchWorkerState::StopUnknown, OrchWorkerState::Failed),
    (OrchWorkerState::StopUnknown, OrchWorkerState::Abandoned),
];

#[must_use]
pub fn task_transition_allowed(from: OrchTaskState, to: OrchTaskState) -> bool {
    TASK_TRANSITIONS.contains(&(from, to))
}

#[must_use]
pub fn dispatch_transition_allowed(from: OrchDispatchState, to: OrchDispatchState) -> bool {
    DISPATCH_TRANSITIONS.contains(&(from, to))
}

#[must_use]
pub fn worker_transition_allowed(from: OrchWorkerState, to: OrchWorkerState) -> bool {
    WORKER_TRANSITIONS.contains(&(from, to))
}

// -- DAG dependency validation (shared with the CEO plan validator) --------

/// Ordering rule for a batch of keyed tasks' dependencies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DependencyOrder {
    /// Dependencies may only name keys that appear earlier in the batch
    /// (the `validate_plan` rule of the CEO company tier).
    EarlierOnly,
    /// Dependencies may name any batch key or an existing Run task id, as
    /// long as the batch graph is acyclic (`orch_plan`).
    AnyAcyclic,
}

/// Pure key + dependency validation shared by the CEO plan validator
/// (`scheduler::company::validate_plan`) and `orch_plan` batches
/// (DES-ORCH-003). `existing` holds ids of tasks already in the Run; those
/// are valid dependency targets for [`DependencyOrder::AnyAcyclic`] only.
pub(crate) fn validate_dependency_graph(
    keys: &[String],
    deps: &[Vec<String>],
    existing: &HashSet<String>,
    order: DependencyOrder,
) -> Result<(), String> {
    if keys.len() != deps.len() {
        return Err("task keys and dependencies differ in length".to_string());
    }
    let mut index_by_key: HashMap<&str, usize> = HashMap::with_capacity(keys.len());
    for (index, key) in keys.iter().enumerate() {
        if key.trim().is_empty()
            || !key
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        {
            return Err(format!("invalid task key: {key}"));
        }
        if index_by_key.insert(key.as_str(), index).is_some() {
            return Err(format!("duplicate task key: {key}"));
        }
    }
    for (index, (key, task_deps)) in keys.iter().zip(deps).enumerate() {
        for dependency in task_deps {
            if let Some(&dep_index) = index_by_key.get(dependency.as_str()) {
                if order == DependencyOrder::EarlierOnly && dep_index >= index {
                    return Err(format!(
                        "task {key} depends on later or self key {dependency}"
                    ));
                }
                if order == DependencyOrder::AnyAcyclic && dependency == key {
                    return Err(format!("task {key} depends on itself"));
                }
            } else if order == DependencyOrder::AnyAcyclic && existing.contains(dependency) {
                // Dependency on a task already in the Run.
            } else {
                return Err(format!("task {key} depends on unknown key {dependency}"));
            }
        }
    }
    if order == DependencyOrder::AnyAcyclic {
        detect_dependency_cycle(keys, deps, &index_by_key)?;
    }
    Ok(())
}

/// Kahn's algorithm over the batch-internal dependency edges.
fn detect_dependency_cycle(
    keys: &[String],
    deps: &[Vec<String>],
    index_by_key: &HashMap<&str, usize>,
) -> Result<(), String> {
    let count = keys.len();
    let mut in_degree = vec![0_usize; count];
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); count];
    for (index, task_deps) in deps.iter().enumerate() {
        let mut seen = BTreeSet::new();
        for dependency in task_deps {
            if let Some(&dep_index) = index_by_key.get(dependency.as_str())
                && seen.insert(dep_index)
            {
                in_degree[index] += 1;
                dependents[dep_index].push(index);
            }
        }
    }
    let mut ready: Vec<usize> = (0..count).filter(|&index| in_degree[index] == 0).collect();
    let mut processed = 0_usize;
    while let Some(index) = ready.pop() {
        processed += 1;
        for &dependent in &dependents[index] {
            in_degree[dependent] -= 1;
            if in_degree[dependent] == 0 {
                ready.push(dependent);
            }
        }
    }
    if processed == count {
        return Ok(());
    }
    let remaining: Vec<&str> = (0..count)
        .filter(|&index| in_degree[index] > 0)
        .map(|index| keys[index].as_str())
        .collect();
    Err(format!(
        "dependency cycle among task keys: {}",
        remaining.join(", ")
    ))
}

// -- Task batches (DES-ORCH-003) --------------------------------------------

/// One task of an `orch_plan` batch. `deps` references other batch keys or
/// ids of existing tasks in the Run; `parent_key` is grouping only and never
/// affects readiness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewOrchTask {
    pub key: String,
    pub title: String,
    pub spec: String,
    pub deps: Vec<String>,
    pub parent_key: Option<String>,
}

/// Creates a batch of tasks for `run_id` in one transaction. The whole batch
/// is rejected (nothing written) on an empty batch, an invalid/duplicate
/// key, an unknown/self/cyclic dependency or an unknown `parent_key`.
/// Tasks with no unmet dependency start `ready`, the rest `pending`, with
/// `attempt = 0`. Returns the created tasks in batch order.
pub fn create_orch_tasks(
    store: &SchedulerStore,
    run_id: &OrchRunId,
    batch: &[NewOrchTask],
    now_ms: SafeU64,
) -> Result<Vec<OrchTask>, LifecycleError> {
    store.with_conn(|conn| Ok(create_orch_tasks_tx(conn, run_id, batch, now_ms)))?
}

fn create_orch_tasks_tx(
    conn: &Connection,
    run_id: &OrchRunId,
    batch: &[NewOrchTask],
    now_ms: SafeU64,
) -> Result<Vec<OrchTask>, LifecycleError> {
    let tx = conn.unchecked_transaction()?;
    let created = create_orch_tasks_in_tx(&tx, run_id, batch, now_ms)?;
    tx.commit()?;
    Ok(created)
}

/// Transaction-level body of [`create_orch_tasks`] for callers that create a
/// Run/task/dispatch atomically (PH20 trigger runs).
pub(crate) fn create_orch_tasks_in_tx(
    tx: &Transaction<'_>,
    run_id: &OrchRunId,
    batch: &[NewOrchTask],
    now_ms: SafeU64,
) -> Result<Vec<OrchTask>, LifecycleError> {
    if batch.is_empty() {
        return Err(LifecycleError::invalid_params("task batch is empty"));
    }
    if fetch_orch_run(tx, run_id)?.is_none() {
        return Err(LifecycleError::not_found(format!("run {run_id} not found")));
    }
    let existing = fetch_orch_tasks(tx, run_id, None)?;
    let existing_ids: HashSet<String> = existing
        .iter()
        .map(|task| task.id.as_str().to_string())
        .collect();
    let completed_ids: HashSet<&str> = existing
        .iter()
        .filter(|task| task.state == OrchTaskState::Completed)
        .map(|task| task.id.as_str())
        .collect();

    let keys: Vec<String> = batch.iter().map(|task| task.key.clone()).collect();
    let deps: Vec<Vec<String>> = batch.iter().map(|task| task.deps.clone()).collect();
    validate_dependency_graph(&keys, &deps, &existing_ids, DependencyOrder::AnyAcyclic)
        .map_err(LifecycleError::invalid_params)?;

    let ids: Vec<OrchTaskId> = batch.iter().map(|_| new_orch_task_id()).collect();
    let id_by_key: HashMap<&str, &OrchTaskId> = keys
        .iter()
        .zip(&ids)
        .map(|(key, id)| (key.as_str(), id))
        .collect();
    let mut created = Vec::with_capacity(batch.len());
    for (index, new_task) in batch.iter().enumerate() {
        let id = &ids[index];
        let parent_id = match new_task.parent_key.as_deref() {
            None => None,
            Some(key) => {
                if key == new_task.key {
                    return Err(LifecycleError::invalid_params(format!(
                        "task {} cannot be its own parent",
                        new_task.key
                    )));
                }
                match id_by_key.get(key) {
                    Some(parent) => Some((*parent).clone()),
                    None if existing_ids.contains(key) => Some(OrchTaskId::new(key)),
                    None => {
                        return Err(LifecycleError::invalid_params(format!(
                            "task {} has unknown parent_key {key}",
                            new_task.key
                        )));
                    }
                }
            }
        };
        let mut resolved_deps = Vec::with_capacity(new_task.deps.len());
        for dependency in &new_task.deps {
            if let Some(dep_id) = id_by_key.get(dependency.as_str()) {
                resolved_deps.push((*dep_id).clone());
            } else {
                // Already validated: an existing Run task id.
                resolved_deps.push(OrchTaskId::new(dependency.as_str()));
            }
        }
        let ready = resolved_deps
            .iter()
            .all(|dependency| completed_ids.contains(dependency.as_str()));
        let task = OrchTask {
            id: id.clone(),
            run_id: run_id.clone(),
            kind: Default::default(),
            parent_id,
            title: new_task.title.clone(),
            spec: new_task.spec.clone(),
            deps: resolved_deps,
            state: if ready {
                OrchTaskState::Ready
            } else {
                OrchTaskState::Pending
            },
            result: None,
            note: None,
            attempt: SafeU64::new(0),
            created_ms: now_ms,
            updated_ms: now_ms,
        };
        insert_orch_task_row(tx, &task)?;
        created.push(task);
    }
    rearm_stuck_if_runnable(tx, run_id)?;
    Ok(created)
}

// -- Transitions ------------------------------------------------------------

/// Result of a task transition: the task afterwards and, on completion, the
/// pending tasks of the Run that were promoted to `ready` in the same
/// transaction (in `(created_ms, id)` order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskTransition {
    pub task: OrchTask,
    pub promoted: Vec<OrchTask>,
}

/// Orders a transition error message with the current and requested states.
fn illegal_edge<T: std::fmt::Debug>(kind: &str, id: &str, from: T, to: T) -> LifecycleError {
    LifecycleError::lifecycle_conflict(format!(
        "{kind} {id}: {from:?} -> {to:?} is not a legal transition"
    ))
}

/// Transitions a task to `to` in one transaction. Same-state is an
/// idempotent no-op (nothing written). Moving to `completed` promotes every
/// pending task of the Run whose deps are all `completed` to `ready` inside
/// the same transaction (DES-ORCH-003).
pub fn transition_task(
    store: &SchedulerStore,
    task_id: &OrchTaskId,
    to: OrchTaskState,
    now_ms: SafeU64,
) -> Result<TaskTransition, LifecycleError> {
    store.with_conn(|conn| Ok(transition_task_tx(conn, task_id, to, now_ms)))?
}

fn transition_task_tx(
    conn: &Connection,
    task_id: &OrchTaskId,
    to: OrchTaskState,
    now_ms: SafeU64,
) -> Result<TaskTransition, LifecycleError> {
    let tx = conn.unchecked_transaction()?;
    let current = fetch_orch_task(&tx, task_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("task {task_id} not found")))?;
    if current.state == to {
        tx.commit()?;
        return Ok(TaskTransition {
            task: current,
            promoted: Vec::new(),
        });
    }
    if !task_transition_allowed(current.state, to) {
        return Err(illegal_edge("task", task_id.as_str(), current.state, to));
    }
    let changed = tx.execute(
        "UPDATE orch_tasks SET state=?1, updated_ms=?2 WHERE id=?3 AND state=?4",
        params![
            bare(&to),
            to_i64(now_ms),
            task_id.as_str(),
            bare(&current.state),
        ],
    )?;
    if changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "task {task_id} changed while transitioning"
        )));
    }
    let mut updated = current;
    updated.state = to;
    updated.updated_ms = now_ms;
    let promoted = if to == OrchTaskState::Completed {
        promote_ready_tasks(&tx, &updated.run_id, now_ms)?
    } else {
        Vec::new()
    };
    rearm_stuck_if_runnable(&tx, &updated.run_id)?;
    tx.commit()?;
    Ok(TaskTransition {
        task: updated,
        promoted,
    })
}

/// Promotes pending tasks of `run_id` whose deps are all completed to
/// `ready` inside the caller's transaction.
fn promote_ready_tasks(
    conn: &Connection,
    run_id: &OrchRunId,
    now_ms: SafeU64,
) -> Result<Vec<OrchTask>, LifecycleError> {
    let tasks = fetch_orch_tasks(conn, run_id, None)?;
    let completed: HashSet<String> = tasks
        .iter()
        .filter(|task| task.state == OrchTaskState::Completed)
        .map(|task| task.id.as_str().to_string())
        .collect();
    let mut promoted = Vec::new();
    for task in tasks {
        if task.state != OrchTaskState::Pending {
            continue;
        }
        if !task
            .deps
            .iter()
            .all(|dependency| completed.contains(dependency.as_str()))
        {
            continue;
        }
        let changed = conn.execute(
            "UPDATE orch_tasks SET state=?1, updated_ms=?2 WHERE id=?3 AND state=?4",
            params![
                bare(&OrchTaskState::Ready),
                to_i64(now_ms),
                task.id.as_str(),
                bare(&OrchTaskState::Pending),
            ],
        )?;
        if changed == 1 {
            let mut updated = task;
            updated.state = OrchTaskState::Ready;
            updated.updated_ms = now_ms;
            promoted.push(updated);
        }
    }
    Ok(promoted)
}

/// Transitions a dispatch to `to` in one transaction; same-state is an
/// idempotent no-op.
pub fn transition_dispatch(
    store: &SchedulerStore,
    dispatch_id: &OrchDispatchId,
    to: OrchDispatchState,
    now_ms: SafeU64,
) -> Result<OrchDispatch, LifecycleError> {
    store.with_conn(|conn| Ok(transition_dispatch_tx(conn, dispatch_id, to, now_ms)))?
}

fn transition_dispatch_tx(
    conn: &Connection,
    dispatch_id: &OrchDispatchId,
    to: OrchDispatchState,
    now_ms: SafeU64,
) -> Result<OrchDispatch, LifecycleError> {
    let tx = conn.unchecked_transaction()?;
    let current = fetch_orch_dispatch(&tx, dispatch_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("dispatch {dispatch_id} not found")))?;
    if current.state == to {
        tx.commit()?;
        return Ok(current);
    }
    if !dispatch_transition_allowed(current.state, to) {
        return Err(illegal_edge(
            "dispatch",
            dispatch_id.as_str(),
            current.state,
            to,
        ));
    }
    let changed = tx.execute(
        "UPDATE orch_dispatches SET state=?1, updated_ms=?2 WHERE id=?3 AND state=?4",
        params![
            bare(&to),
            to_i64(now_ms),
            dispatch_id.as_str(),
            bare(&current.state),
        ],
    )?;
    if changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "dispatch {dispatch_id} changed while transitioning"
        )));
    }
    if matches!(
        to,
        OrchDispatchState::Completed | OrchDispatchState::Failed | OrchDispatchState::CircuitBroken
    ) {
        tokens::revoke_tx(&tx, dispatch_id, now_ms)?;
    }
    let mut updated = current;
    updated.state = to;
    updated.updated_ms = now_ms;
    rearm_stuck_if_runnable(&tx, &updated.run_id)?;
    tx.commit()?;
    Ok(updated)
}

/// Transitions the worker of `dispatch_id` to `to` in one transaction;
/// same-state is an idempotent no-op.
pub fn transition_worker(
    store: &SchedulerStore,
    dispatch_id: &OrchDispatchId,
    to: OrchWorkerState,
) -> Result<OrchWorker, LifecycleError> {
    store.with_conn(|conn| Ok(transition_worker_tx(conn, dispatch_id, to)))?
}

fn transition_worker_tx(
    conn: &Connection,
    dispatch_id: &OrchDispatchId,
    to: OrchWorkerState,
) -> Result<OrchWorker, LifecycleError> {
    let tx = conn.unchecked_transaction()?;
    let current = fetch_orch_worker(&tx, dispatch_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("worker {dispatch_id} not found")))?;
    if current.state == to {
        tx.commit()?;
        return Ok(current);
    }
    if !worker_transition_allowed(current.state, to) {
        return Err(illegal_edge(
            "worker",
            dispatch_id.as_str(),
            current.state,
            to,
        ));
    }
    let changed = tx.execute(
        "UPDATE orch_workers SET state=?1 WHERE dispatch_id=?2 AND state=?3",
        params![bare(&to), dispatch_id.as_str(), bare(&current.state),],
    )?;
    if changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {dispatch_id} changed while transitioning"
        )));
    }
    if matches!(
        to,
        OrchWorkerState::Stopping
            | OrchWorkerState::Stopped
            | OrchWorkerState::Succeeded
            | OrchWorkerState::Failed
            | OrchWorkerState::Abandoned
            | OrchWorkerState::StartUnknown
            | OrchWorkerState::StopUnknown
    ) {
        let now =
            SafeU64::new(u64::try_from(windagent_store::eventlog::now_ms().max(0)).unwrap_or(0));
        tokens::revoke_tx(&tx, dispatch_id, now)?;
    }
    let mut updated = current;
    updated.state = to;
    tx.commit()?;
    Ok(updated)
}

// -- Receipts (DES-ORCH-005) ------------------------------------------------

/// Result of a receipt-wrapped operation. `replayed` is true when
/// `(method, request_id)` already existed with the same payload and the
/// stored result was returned without running the operation again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptOutcome<T> {
    pub result: T,
    pub replayed: bool,
}

/// SHA-256 (lowercase hex) of the canonical JSON of `payload` with the
/// top-level `request_id` removed (DES-ORCH-005). Canonical = compact JSON
/// with object keys sorted recursively.
#[must_use]
pub fn receipt_payload_hash(payload: &Value) -> String {
    let mut normalized = payload.clone();
    if let Some(object) = normalized.as_object_mut() {
        object.remove("request_id");
    }
    let canonical = canonical_json(&normalized);
    let digest = Sha256::digest(canonical.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical_json(value, &mut out);
    out
}

fn write_canonical_json(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(text) => out.push_str(&serde_json::to_string(text).unwrap_or_default()),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|left, right| left.0.cmp(right.0));
            for (index, (key, item)) in entries.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).unwrap_or_default());
                out.push(':');
                write_canonical_json(item, out);
            }
            out.push('}');
        }
    }
}

/// Runs `apply` at most once per `(method, request_id)` key (DES-ORCH-005)
/// inside the caller's transaction `tx`:
///
/// - no receipt for the key yet: runs `apply(tx)` and stores `result_json`
///   plus `payload_hash` in `orch_receipts` within `tx`; if `apply` fails
///   nothing is written (the caller must not commit);
/// - existing receipt with the same payload hash: returns the stored result
///   with `replayed = true` and does not call `apply`;
/// - existing receipt with a different payload hash: returns
///   `ErrorCode::RequestConflict` and changes nothing.
///
/// `payload` is the JSON parameters of the action (a top-level `request_id`
/// is ignored when hashing); `now_ms` stamps a new receipt. The caller owns
/// `tx` and commits it only when this returns `Ok`, so the change and its
/// receipt commit together.
pub fn with_receipt<T, F>(
    tx: &Transaction<'_>,
    method: &str,
    request_id: &str,
    run_id: &OrchRunId,
    payload: &Value,
    now_ms: SafeU64,
    apply: F,
) -> Result<ReceiptOutcome<T>, LifecycleError>
where
    T: Serialize + DeserializeOwned,
    F: FnOnce(&Transaction<'_>) -> Result<T, LifecycleError>,
{
    if method.trim().is_empty() || request_id.trim().is_empty() {
        return Err(LifecycleError::invalid_params(
            "method and request_id must not be empty",
        ));
    }
    let payload_hash = receipt_payload_hash(payload);
    if let Some(existing) = fetch_orch_receipt(tx, run_id, method, request_id)? {
        if existing.payload_hash != payload_hash {
            return Err(LifecycleError::request_conflict(format!(
                "request_id {request_id} for {method} was already used with a different payload"
            )));
        }
        let result: T = serde_json::from_str(&existing.result_json).map_err(|error| {
            LifecycleError::internal(format!("stored receipt result is invalid: {error}"))
        })?;
        return Ok(ReceiptOutcome {
            result,
            replayed: true,
        });
    }
    let result = apply(tx)?;
    let result_json = serde_json::to_string(&result)?;
    insert_orch_receipt_row(
        tx,
        &OrchReceipt {
            method: method.to_string(),
            request_id: request_id.to_string(),
            run_id: run_id.clone(),
            payload_hash,
            result_json,
            created_ms: now_ms,
        },
    )?;
    Ok(ReceiptOutcome {
        result,
        replayed: false,
    })
}

// -- Dispatch completion, retry and circuit breaker (DES-ORCH-004) ----------

/// One dispatch-completion request. `method` is the receipt namespace (e.g.
/// `"orch_done"` for the internal worker tool, later MCP/ACP done methods);
/// `request_id` is the caller's idempotency key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompleteDispatchRequest {
    pub method: String,
    pub request_id: String,
    pub dispatch_id: OrchDispatchId,
    pub outcome: OrchOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default)]
    pub files_modified: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changeset_id: Option<ChangeSetId>,
}

/// Result of a completed (or replayed) dispatch report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct DispatchCompletion {
    pub dispatch: OrchDispatch,
    pub task: OrchTask,
    /// Tasks promoted `pending -> ready` by this completion.
    pub promoted: Vec<OrchTask>,
    /// The escalation message inserted when the circuit breaker tripped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalation: Option<OrchMessage>,
    /// The `stuck` message inserted when the Run ended up stuck.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stuck: Option<OrchMessage>,
}

/// One retry request for a failed dispatch. `worktree_id` overrides the
/// reused worktree when the worker uses `worktree` isolation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetryDispatchRequest {
    pub method: String,
    pub request_id: String,
    pub dispatch_id: OrchDispatchId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_id: Option<String>,
    /// Optional isolation override for the new worker (defaults to the old
    /// worker's isolation; PH07 `orch_retry` exposes it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation: Option<OrchIsolation>,
}

/// Result of a retry (or replayed retry): the new dispatch and the task
/// now `dispatched` with `attempt` incremented.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct RetryOutcome {
    pub dispatch: OrchDispatch,
    pub task: OrchTask,
}

pub(crate) fn completion_payload(request: &CompleteDispatchRequest) -> Value {
    serde_json::json!({
        "dispatch_id": request.dispatch_id.as_str(),
        "outcome": request.outcome,
        "summary": request.summary.as_deref(),
        "files_modified": &request.files_modified,
        "changeset_id": request.changeset_id.as_ref().map(ChangeSetId::as_str),
    })
}

fn retry_payload(request: &RetryDispatchRequest) -> Value {
    serde_json::json!({
        "dispatch_id": request.dispatch_id.as_str(),
        "worktree_id": request.worktree_id.as_deref(),
        "isolation": request.isolation,
    })
}

/// Completes a dispatched attempt (fencing, DES-ORCH-004):
///
/// - only the task's current (latest) dispatch, in state `dispatched`, may
///   report done; an ended/replaced/older dispatch returns
///   `ErrorCode::StaleDispatch` and changes nothing;
/// - `succeeded`: dispatch `completed`, task `completed`, dependents
///   promoted to `ready`, worker `succeeded`;
/// - `failed` under the breaker threshold: dispatch `failed`, task
///   `dispatched -> ready`, worker `failed`;
/// - `failed` reaching `breaker_threshold` consecutive failures (task's
///   `failed`/`circuit_broken` dispatches + 1): dispatch goes straight to
///   `circuit_broken`, task `dispatched -> failed`, worker `failed`, and one
///   `escalation` message is inserted into the Run mailbox;
/// - a `stuck` check runs in the same transaction.
///
/// Wrapped in a receipt on `(method, request_id)`: a repeated key with the
/// same payload returns the stored result (`replayed = true`) even if the
/// dispatch has since moved on.
pub fn complete_dispatch(
    store: &SchedulerStore,
    request: &CompleteDispatchRequest,
    breaker_threshold: u32,
    now_ms: SafeU64,
) -> Result<ReceiptOutcome<DispatchCompletion>, LifecycleError> {
    store.with_conn(|conn| {
        Ok(complete_dispatch_tx(
            conn,
            request,
            breaker_threshold,
            now_ms,
        ))
    })?
}

fn complete_dispatch_tx(
    conn: &Connection,
    request: &CompleteDispatchRequest,
    breaker_threshold: u32,
    now_ms: SafeU64,
) -> Result<ReceiptOutcome<DispatchCompletion>, LifecycleError> {
    let tx = conn.unchecked_transaction()?;
    let dispatch = fetch_orch_dispatch(&tx, &request.dispatch_id)?.ok_or_else(|| {
        LifecycleError::not_found(format!("dispatch {} not found", request.dispatch_id))
    })?;
    let run_id = dispatch.run_id.clone();
    let payload = completion_payload(request);
    let mut notice = None;
    let outcome = with_receipt(
        &tx,
        &request.method,
        &request.request_id,
        &run_id,
        &payload,
        now_ms,
        |tx| {
            let completion = apply_complete_dispatch(tx, request, breaker_threshold, now_ms)?;
            let (activity, text) = super::worker_log::completion_lines(
                completion.dispatch.outcome.as_ref(),
                completion.dispatch.summary.as_deref(),
            );
            notice = Some(super::worker_log::finish_worker_tx(
                tx,
                &completion.dispatch.id,
                &completion.dispatch.run_id,
                &activity,
                &text,
                now_ms,
            )?);
            Ok(completion)
        },
    )?;
    tx.commit()?;
    if let Some(notice) = notice {
        super::worker_log::notify_worker_log(notice);
    }
    Ok(outcome)
}

pub(crate) fn apply_complete_dispatch(
    tx: &Transaction<'_>,
    request: &CompleteDispatchRequest,
    breaker_threshold: u32,
    now_ms: SafeU64,
) -> Result<DispatchCompletion, LifecycleError> {
    let dispatch = fetch_orch_dispatch(tx, &request.dispatch_id)?.ok_or_else(|| {
        LifecycleError::not_found(format!("dispatch {} not found", request.dispatch_id))
    })?;
    let task = fetch_orch_task(tx, &dispatch.task_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("task {} not found", dispatch.task_id)))?;
    match dispatch.state {
        OrchDispatchState::Dispatched => {}
        OrchDispatchState::Pending => {
            return Err(LifecycleError::lifecycle_conflict(format!(
                "dispatch {} is pending, not dispatched",
                dispatch.id
            )));
        }
        other => {
            return Err(LifecycleError::stale_dispatch(format!(
                "dispatch {} already ended ({other:?})",
                dispatch.id
            )));
        }
    }
    let dispatches = fetch_orch_dispatches_for_task(tx, &dispatch.task_id)?;
    if dispatches.last().map(|item| item.id.as_str()) != Some(dispatch.id.as_str()) {
        return Err(LifecycleError::stale_dispatch(format!(
            "dispatch {} was replaced by a newer dispatch",
            dispatch.id
        )));
    }
    if task.state != OrchTaskState::Dispatched {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "task {} is {:?}, expected dispatched",
            task.id, task.state
        )));
    }

    let succeeded = request.outcome == OrchOutcome::Succeeded;
    let worker_to = if succeeded {
        OrchWorkerState::Succeeded
    } else {
        OrchWorkerState::Failed
    };
    if !worker_transition_allowed(dispatch.worker.state, worker_to) {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {}: {:?} -> {worker_to:?} is not a legal transition",
            dispatch.id, dispatch.worker.state
        )));
    }

    let previous_failures: i64 = tx.query_row(
        "SELECT COUNT(*) FROM orch_dispatches WHERE task_id=?1 \
         AND state IN ('failed', 'circuit_broken')",
        params![task.id.as_str()],
        |row| row.get(0),
    )?;
    let previous_failures = u64::try_from(previous_failures.max(0)).unwrap_or(0);
    let failure_total = previous_failures.saturating_add(1);
    let tripped = !succeeded && u64::from(breaker_threshold) <= failure_total;
    let (dispatch_to, task_to) = match request.outcome {
        OrchOutcome::Succeeded => (OrchDispatchState::Completed, OrchTaskState::Completed),
        OrchOutcome::Failed if tripped => (OrchDispatchState::CircuitBroken, OrchTaskState::Failed),
        OrchOutcome::Failed => (OrchDispatchState::Failed, OrchTaskState::Ready),
    };
    if !dispatch_transition_allowed(dispatch.state, dispatch_to)
        || !task_transition_allowed(task.state, task_to)
    {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "completion {:?}/{:?} is not a legal transition for dispatch {}",
            dispatch_to, task_to, dispatch.id
        )));
    }

    let changed = tx.execute(
        "UPDATE orch_dispatches SET state=?1, outcome=?2, summary=?3, files_modified=?4, \
         changeset_id=?5, updated_ms=?6 WHERE id=?7 AND state=?8",
        params![
            bare(&dispatch_to),
            bare(&request.outcome),
            request.summary.as_deref(),
            serde_json::to_string(&request.files_modified)?,
            request.changeset_id.as_ref().map(ChangeSetId::as_str),
            to_i64(now_ms),
            dispatch.id.as_str(),
            bare(&dispatch.state),
        ],
    )?;
    if changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "dispatch {} changed while completing",
            dispatch.id
        )));
    }
    let worker_changed = tx.execute(
        "UPDATE orch_workers SET state=?1 WHERE dispatch_id=?2 AND state=?3",
        params![
            bare(&worker_to),
            dispatch.id.as_str(),
            bare(&dispatch.worker.state),
        ],
    )?;
    if worker_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {} changed while completing",
            dispatch.id
        )));
    }
    let task_changed = tx.execute(
        "UPDATE orch_tasks SET state=?1, updated_ms=?2 WHERE id=?3 AND state=?4",
        params![
            bare(&task_to),
            to_i64(now_ms),
            task.id.as_str(),
            bare(&task.state),
        ],
    )?;
    if task_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "task {} changed while completing",
            task.id
        )));
    }

    let mut updated_dispatch = dispatch;
    updated_dispatch.state = dispatch_to;
    updated_dispatch.outcome = Some(request.outcome);
    updated_dispatch.summary = request.summary.clone();
    updated_dispatch.files_modified = request.files_modified.clone();
    updated_dispatch.changeset_id = request.changeset_id.clone();
    updated_dispatch.updated_ms = now_ms;
    updated_dispatch.worker.state = worker_to;
    let mut updated_task = task;
    updated_task.state = task_to;
    updated_task.updated_ms = now_ms;
    let promoted = if task_to == OrchTaskState::Completed {
        promote_ready_tasks(tx, &updated_dispatch.run_id, now_ms)?
    } else {
        Vec::new()
    };
    let escalation = if tripped {
        let draft = escalation_draft(&updated_dispatch, &updated_task, failure_total);
        Some(send_message_tx(
            tx,
            &draft,
            &SendOptions::default(),
            now_ms,
        )?)
    } else {
        None
    };
    let stuck = stuck_step(tx, &updated_dispatch.run_id, now_ms)?;
    // Terminal dispatch: the worker token is no longer valid.
    tokens::revoke_tx(tx, &updated_dispatch.id, now_ms)?;
    crate::scheduler::trigger::attention::record_terminal_dispatch_tx(
        tx,
        &updated_dispatch,
        now_ms,
    )?;
    Ok(DispatchCompletion {
        dispatch: updated_dispatch,
        task: updated_task,
        promoted,
        escalation,
        stuck,
    })
}

fn escalation_draft(dispatch: &OrchDispatch, task: &OrchTask, failures: u64) -> SendMessage {
    let last_error = dispatch
        .summary
        .clone()
        .or_else(|| dispatch.worker.last_error.clone())
        .unwrap_or_else(|| "unknown error".to_string());
    SendMessage {
        run_id: dispatch.run_id.clone(),
        from: HOST_SENDER.to_string(),
        sender_dispatch_id: Some(dispatch.id.clone()),
        to: format!("run:{}", dispatch.run_id.as_str()),
        kind: OrchMessageKind::Escalation,
        subject: format!("circuit breaker: task {} failed {failures} times", task.id),
        body: format!(
            "Task {} tripped the circuit breaker after {failures} consecutive dispatch \
             failures (attempt {}); last error: {last_error}",
            task.id,
            task.attempt.get()
        ),
        thread_id: None,
    }
}

/// Retries a failed dispatch (DES-ORCH-004): only the task's current
/// dispatch, in state `failed`, with the task `ready`, is accepted (anything
/// else is `ErrorCode::LifecycleConflict`). Creates a new dispatch with
/// `retry_of` pointing at the old one (state `pending`, worker `starting`,
/// copying agent/model/effort/isolation and reusing the worktree unless
/// `worktree_id` overrides it), increments the task's `attempt`, moves the
/// task `ready -> dispatched` and re-arms stuck detection — all in one
/// transaction wrapped in a receipt on `(method, request_id)`.
pub fn retry_dispatch(
    store: &SchedulerStore,
    request: &RetryDispatchRequest,
    now_ms: SafeU64,
) -> Result<ReceiptOutcome<RetryOutcome>, LifecycleError> {
    let (outcome, _token) = retry_dispatch_issued(store, request, now_ms)?;
    Ok(outcome)
}

/// Like [`retry_dispatch`] but also returns the raw worker token issued for
/// the new dispatch (PH12). A replayed receipt returns `None` and does not
/// issue a new token.
pub fn retry_dispatch_issued(
    store: &SchedulerStore,
    request: &RetryDispatchRequest,
    now_ms: SafeU64,
) -> Result<(ReceiptOutcome<RetryOutcome>, Option<WorkerToken>), LifecycleError> {
    store.with_conn(|conn| Ok(retry_dispatch_tx(conn, request, now_ms)))?
}

fn retry_dispatch_tx(
    conn: &Connection,
    request: &RetryDispatchRequest,
    now_ms: SafeU64,
) -> Result<(ReceiptOutcome<RetryOutcome>, Option<WorkerToken>), LifecycleError> {
    let tx = conn.unchecked_transaction()?;
    let dispatch = fetch_orch_dispatch(&tx, &request.dispatch_id)?.ok_or_else(|| {
        LifecycleError::not_found(format!("dispatch {} not found", request.dispatch_id))
    })?;
    let run_id = dispatch.run_id.clone();
    let payload = retry_payload(request);
    let outcome = with_receipt(
        &tx,
        &request.method,
        &request.request_id,
        &run_id,
        &payload,
        now_ms,
        |tx| apply_retry_dispatch(tx, request, now_ms),
    )?;
    // Issue the token for the new dispatch in the same transaction as its
    // creation; a replayed receipt created nothing and issues nothing.
    let token = if outcome.replayed {
        None
    } else {
        Some(tokens::issue_tx(
            &tx,
            &run_id,
            &outcome.result.dispatch.id,
            now_ms,
        )?)
    };
    tx.commit()?;
    Ok((outcome, token))
}

fn apply_retry_dispatch(
    tx: &Transaction<'_>,
    request: &RetryDispatchRequest,
    now_ms: SafeU64,
) -> Result<RetryOutcome, LifecycleError> {
    let previous = fetch_orch_dispatch(tx, &request.dispatch_id)?.ok_or_else(|| {
        LifecycleError::not_found(format!("dispatch {} not found", request.dispatch_id))
    })?;
    let task = fetch_orch_task(tx, &previous.task_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("task {} not found", previous.task_id)))?;
    let dispatches = fetch_orch_dispatches_for_task(tx, &previous.task_id)?;
    if dispatches.last().map(|item| item.id.as_str()) != Some(previous.id.as_str()) {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "dispatch {} is not the task's current dispatch",
            previous.id
        )));
    }
    if previous.state != OrchDispatchState::Failed {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "dispatch {} is {:?}; retry requires a failed dispatch",
            previous.id, previous.state
        )));
    }
    if task.state != OrchTaskState::Ready {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "task {} is {:?}; retry requires a ready task",
            task.id, task.state
        )));
    }

    let attempt = SafeU64::saturating(task.attempt.get().saturating_add(1));
    let worker = OrchWorker {
        agent: previous.worker.agent.clone(),
        model_ref: previous.worker.model_ref.clone(),
        effort: previous.worker.effort.clone(),
        kind: previous.worker.kind.clone(),
        isolation: request.isolation.unwrap_or(previous.worker.isolation),
        worktree_id: request
            .worktree_id
            .clone()
            .or_else(|| previous.worker.worktree_id.clone()),
        session_id: None,
        state: OrchWorkerState::Starting,
        last_error: None,
    };
    let next = OrchDispatch {
        id: new_orch_dispatch_id(),
        run_id: previous.run_id.clone(),
        task_id: previous.task_id.clone(),
        retry_of: Some(previous.id.clone()),
        state: OrchDispatchState::Pending,
        worker,
        depth: previous.depth,
        outcome: None,
        summary: None,
        files_modified: Vec::new(),
        changeset_id: None,
        created_ms: now_ms,
        updated_ms: now_ms,
    };
    insert_orch_dispatch_row(tx, &next)?;
    let parent = super::store::orch_dispatch_parent(tx, &previous.id)?;
    super::store::set_orch_dispatch_parent(tx, &next.id, parent.as_ref())?;
    let changed = tx.execute(
        "UPDATE orch_tasks SET state=?1, attempt=?2, updated_ms=?3 WHERE id=?4 AND state=?5",
        params![
            bare(&OrchTaskState::Dispatched),
            to_i64(attempt),
            to_i64(now_ms),
            task.id.as_str(),
            bare(&task.state),
        ],
    )?;
    if changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "task {} changed while retrying",
            task.id
        )));
    }
    let mut updated_task = task;
    updated_task.state = OrchTaskState::Dispatched;
    updated_task.attempt = attempt;
    updated_task.updated_ms = now_ms;
    // The task is runnable again: this also clears a previous stuck marker.
    let _ = stuck_step(tx, &previous.run_id, now_ms)?;
    Ok(RetryOutcome {
        dispatch: next,
        task: updated_task,
    })
}

// -- Host restart: unknown workers and fencing (PH09) ------------------------

/// Marks a `dispatched` worker whose host process is gone as unknown
/// (DES-ORCH-008): worker `starting|ready -> start_unknown`,
/// `stopping -> stop_unknown`; dispatch and task stay untouched; exactly one
/// `status` mail (`from=system`, `sender_dispatch_id=Some(dispatch)`) is
/// inserted in the same transaction. Returns `Ok(None)` when the dispatch is
/// not `dispatched` or the worker is already unknown/terminal (idempotent
/// across repeated restarts).
pub fn mark_worker_unknown(
    store: &SchedulerStore,
    dispatch_id: &OrchDispatchId,
    reason: &str,
    now_ms: SafeU64,
) -> Result<Option<OrchMessage>, LifecycleError> {
    let (outcome, notice) = store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let mut notice = None;
        match mark_worker_unknown_tx(&tx, dispatch_id, reason, now_ms, &mut notice) {
            Ok(outcome) => {
                tx.commit()?;
                Ok(Ok((outcome, notice)))
            }
            Err(error) => Ok(Err(error)),
        }
    })??;
    if let Some(notice) = notice {
        super::worker_log::notify_worker_log(notice);
    }
    Ok(outcome)
}

fn mark_worker_unknown_tx(
    tx: &Transaction<'_>,
    dispatch_id: &OrchDispatchId,
    reason: &str,
    now_ms: SafeU64,
    notice: &mut Option<super::worker_log::WorkerLogNotice>,
) -> Result<Option<OrchMessage>, LifecycleError> {
    let dispatch = fetch_orch_dispatch(tx, dispatch_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("dispatch {dispatch_id} not found")))?;
    if dispatch.state != OrchDispatchState::Dispatched {
        return Ok(None);
    }
    let was = dispatch.worker.state;
    let to = match was {
        OrchWorkerState::Starting | OrchWorkerState::Ready => OrchWorkerState::StartUnknown,
        OrchWorkerState::Stopping => OrchWorkerState::StopUnknown,
        OrchWorkerState::StartUnknown
        | OrchWorkerState::StopUnknown
        | OrchWorkerState::Succeeded
        | OrchWorkerState::Failed
        | OrchWorkerState::Stopped
        | OrchWorkerState::Abandoned => return Ok(None),
    };
    if !worker_transition_allowed(was, to) {
        return Err(illegal_edge("worker", dispatch.id.as_str(), was, to));
    }
    let task = fetch_orch_task(tx, &dispatch.task_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("task {} not found", dispatch.task_id)))?;
    let changed = tx.execute(
        "UPDATE orch_workers SET state=?1, last_error=?2 WHERE dispatch_id=?3 AND state=?4",
        params![bare(&to), reason, dispatch.id.as_str(), bare(&was),],
    )?;
    if changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {} changed while marking unknown",
            dispatch.id
        )));
    }
    let body = format!(
        "task: {} ({})\ndispatch: {} (dispatched)\nworker: {} was {} before the host restarted; \
         no live executor exists in this host, so the worker state is unknown ({}).\n\
         reason: {reason}\nThe host did not retry and will not restart this worker. It may still \
         be running if it was an external process. Use orch/worker.abandon to fence it, then \
         orch_retry to run the task again.",
        task.id,
        bare(&task.state),
        dispatch.id,
        dispatch.worker.agent,
        bare(&was),
        bare(&to),
    );
    let draft = SendMessage {
        run_id: dispatch.run_id.clone(),
        from: HOST_SENDER.to_string(),
        sender_dispatch_id: Some(dispatch.id.clone()),
        to: format!("run:{}", dispatch.run_id.as_str()),
        kind: OrchMessageKind::Status,
        subject: "worker state unknown".to_string(),
        body,
        thread_id: None,
    };
    let message = send_message_tx(tx, &draft, &SendOptions::default(), now_ms)?;
    touch_orch_run_row(tx, &dispatch.run_id, now_ms)?;
    tokens::revoke_tx(tx, dispatch_id, now_ms)?;
    let text = if to == OrchWorkerState::StartUnknown {
        "Không rõ kết quả sau khi host khởi động lại"
    } else {
        "Không xác nhận được việc dừng worker"
    };
    super::store::set_worker_activity(tx, dispatch_id, text)?;
    let entry =
        super::worker_log::append_worker_log_tx(tx, dispatch_id, &dispatch.run_id, text, now_ms)?;
    *notice = Some(super::worker_log::WorkerLogNotice {
        run_id: dispatch.run_id.clone(),
        worker_id: dispatch.id.clone(),
        entry,
    });
    Ok(Some(message))
}

/// `orch/worker.abandon` request (DES-ORCH-008): fences an unknown worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbandonDispatchRequest {
    pub method: String,
    pub request_id: String,
    pub dispatch_id: OrchDispatchId,
}

/// Result stored in the `orch/worker.abandon` receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct AbandonOutcome {
    pub dispatch: OrchDispatch,
    pub task: OrchTask,
    pub status: OrchMessage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalation: Option<OrchMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stuck: Option<OrchMessage>,
}

/// Fences a worker left in `start_unknown`/`stop_unknown` after a host
/// restart (DES-ORCH-008): worker -> `abandoned`, dispatch -> `failed` (or
/// `circuit_broken` when the circuit breaker trips), task -> `ready` (or
/// `failed`), plus one `status` mail and an `escalation` mail on breaker trip,
/// in one receipted transaction keyed by `(method, request_id)`.
pub fn abandon_dispatch(
    store: &SchedulerStore,
    request: &AbandonDispatchRequest,
    breaker_threshold: u32,
    now_ms: SafeU64,
) -> Result<ReceiptOutcome<AbandonOutcome>, LifecycleError> {
    store.with_conn(|conn| {
        Ok(abandon_dispatch_tx(
            conn,
            request,
            breaker_threshold,
            now_ms,
        ))
    })?
}

fn abandon_dispatch_tx(
    conn: &Connection,
    request: &AbandonDispatchRequest,
    breaker_threshold: u32,
    now_ms: SafeU64,
) -> Result<ReceiptOutcome<AbandonOutcome>, LifecycleError> {
    let tx = conn.unchecked_transaction()?;
    let dispatch = fetch_orch_dispatch(&tx, &request.dispatch_id)?.ok_or_else(|| {
        LifecycleError::not_found(format!("dispatch {} not found", request.dispatch_id))
    })?;
    let payload = serde_json::json!({
        "dispatch_id": request.dispatch_id.as_str(),
    });
    let mut notice = None;
    let outcome = with_receipt(
        &tx,
        &request.method,
        &request.request_id,
        &dispatch.run_id,
        &payload,
        now_ms,
        |tx| {
            let outcome = apply_abandon_dispatch(
                tx,
                &request.dispatch_id,
                breaker_threshold,
                now_ms,
                &mut notice,
            )?;
            Ok(outcome)
        },
    )?;
    tx.commit()?;
    if let Some(notice) = notice {
        super::worker_log::notify_worker_log(notice);
    }
    Ok(outcome)
}

fn apply_abandon_dispatch(
    tx: &Transaction<'_>,
    dispatch_id: &OrchDispatchId,
    breaker_threshold: u32,
    now_ms: SafeU64,
    notice: &mut Option<super::worker_log::WorkerLogNotice>,
) -> Result<AbandonOutcome, LifecycleError> {
    let dispatch = fetch_orch_dispatch(tx, dispatch_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("dispatch {dispatch_id} not found")))?;
    let task = fetch_orch_task(tx, &dispatch.task_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("task {} not found", dispatch.task_id)))?;
    match dispatch.state {
        OrchDispatchState::Dispatched => {}
        OrchDispatchState::Pending => {
            return Err(LifecycleError::lifecycle_conflict(format!(
                "dispatch {} is pending; use orch_stop for a dispatch that has not started",
                dispatch.id
            )));
        }
        other => {
            return Err(LifecycleError::stale_dispatch(format!(
                "dispatch {} already ended ({other:?})",
                dispatch.id
            )));
        }
    }
    let dispatches = fetch_orch_dispatches_for_task(tx, &dispatch.task_id)?;
    if dispatches.last().map(|item| item.id.as_str()) != Some(dispatch.id.as_str()) {
        return Err(LifecycleError::stale_dispatch(format!(
            "dispatch {} was replaced by a newer dispatch",
            dispatch.id
        )));
    }
    let previous_unknown = match dispatch.worker.state {
        OrchWorkerState::StartUnknown | OrchWorkerState::StopUnknown => dispatch.worker.state,
        OrchWorkerState::Starting
        | OrchWorkerState::Ready
        | OrchWorkerState::Stopping
        | OrchWorkerState::Succeeded
        | OrchWorkerState::Failed
        | OrchWorkerState::Stopped
        | OrchWorkerState::Abandoned => {
            return Err(LifecycleError::lifecycle_conflict(format!(
                "worker {} is {:?}; only start_unknown or stop_unknown can be abandoned \
                 (use orch_stop for a live worker)",
                dispatch.id, dispatch.worker.state
            )));
        }
    };
    if task.state != OrchTaskState::Dispatched {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "task {} is {:?}, expected dispatched",
            task.id, task.state
        )));
    }
    if !worker_transition_allowed(dispatch.worker.state, OrchWorkerState::Abandoned) {
        return Err(illegal_edge(
            "worker",
            dispatch.id.as_str(),
            dispatch.worker.state,
            OrchWorkerState::Abandoned,
        ));
    }

    let previous_failures: i64 = tx.query_row(
        "SELECT COUNT(*) FROM orch_dispatches WHERE task_id=?1 \
         AND state IN ('failed', 'circuit_broken')",
        params![task.id.as_str()],
        |row| row.get(0),
    )?;
    let previous_failures = u64::try_from(previous_failures.max(0)).unwrap_or(0);
    let failure_total = previous_failures.saturating_add(1);
    let tripped = u64::from(breaker_threshold) <= failure_total;
    let (dispatch_to, task_to) = if tripped {
        (OrchDispatchState::CircuitBroken, OrchTaskState::Failed)
    } else {
        (OrchDispatchState::Failed, OrchTaskState::Ready)
    };
    if !dispatch_transition_allowed(dispatch.state, dispatch_to)
        || !task_transition_allowed(task.state, task_to)
    {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "abandon {:?}/{:?} is not a legal transition for dispatch {}",
            dispatch_to, task_to, dispatch.id
        )));
    }
    let summary = format!("worker abandoned ({})", bare(&previous_unknown));
    let dispatch_changed = tx.execute(
        "UPDATE orch_dispatches SET state=?1, outcome=?2, summary=?3, files_modified='[]', \
         changeset_id=NULL, updated_ms=?4 WHERE id=?5 AND state=?6",
        params![
            bare(&dispatch_to),
            bare(&OrchOutcome::Failed),
            summary.as_str(),
            to_i64(now_ms),
            dispatch.id.as_str(),
            bare(&dispatch.state),
        ],
    )?;
    if dispatch_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "dispatch {} changed while abandoning",
            dispatch.id
        )));
    }
    let worker_changed = tx.execute(
        "UPDATE orch_workers SET state=?1, last_error=?2 WHERE dispatch_id=?3 AND state=?4",
        params![
            bare(&OrchWorkerState::Abandoned),
            summary.as_str(),
            dispatch.id.as_str(),
            bare(&previous_unknown),
        ],
    )?;
    if worker_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {} changed while abandoning",
            dispatch.id
        )));
    }
    let task_changed = tx.execute(
        "UPDATE orch_tasks SET state=?1, updated_ms=?2 WHERE id=?3 AND state=?4",
        params![
            bare(&task_to),
            to_i64(now_ms),
            task.id.as_str(),
            bare(&task.state),
        ],
    )?;
    if task_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "task {} changed while abandoning a dispatch",
            task.id
        )));
    }

    let mut updated_dispatch = dispatch;
    updated_dispatch.state = dispatch_to;
    updated_dispatch.outcome = Some(OrchOutcome::Failed);
    updated_dispatch.summary = Some(summary.clone());
    updated_dispatch.files_modified = Vec::new();
    updated_dispatch.changeset_id = None;
    updated_dispatch.updated_ms = now_ms;
    updated_dispatch.worker.state = OrchWorkerState::Abandoned;
    updated_dispatch.worker.last_error = Some(summary.clone());
    let mut updated_task = task;
    updated_task.state = task_to;
    updated_task.updated_ms = now_ms;

    let escalation = if tripped {
        let draft = escalation_draft(&updated_dispatch, &updated_task, failure_total);
        Some(send_message_tx(
            tx,
            &draft,
            &SendOptions::default(),
            now_ms,
        )?)
    } else {
        None
    };
    let body = format!(
        "task: {} ({})\ndispatch: {} ({})\nworker: {} was {} after the host restarted and had \
         no live executor; it is now abandoned.\nThe old worker process may still be running if \
         it was an external process. The dispatch is failed, so orch_retry is now allowed to \
         run the task again.",
        updated_task.id,
        bare(&updated_task.state),
        updated_dispatch.id,
        bare(&updated_dispatch.state),
        updated_dispatch.worker.agent,
        bare(&previous_unknown),
    );
    let draft = SendMessage {
        run_id: updated_dispatch.run_id.clone(),
        from: HOST_SENDER.to_string(),
        sender_dispatch_id: Some(updated_dispatch.id.clone()),
        to: format!("run:{}", updated_dispatch.run_id.as_str()),
        kind: OrchMessageKind::Status,
        subject: "worker abandoned".to_string(),
        body,
        thread_id: None,
    };
    let status = send_message_tx(tx, &draft, &SendOptions::default(), now_ms)?;
    touch_orch_run_row(tx, &updated_dispatch.run_id, now_ms)?;
    let stuck = stuck_step(tx, &updated_dispatch.run_id, now_ms)?;
    tokens::revoke_tx(tx, dispatch_id, now_ms)?;
    crate::scheduler::trigger::attention::record_terminal_dispatch_tx(
        tx,
        &updated_dispatch,
        now_ms,
    )?;
    *notice = Some(super::worker_log::finish_worker_tx(
        tx,
        &updated_dispatch.id,
        &updated_dispatch.run_id,
        "Đã bỏ worker",
        "Bạn bỏ worker không rõ kết quả",
        now_ms,
    )?);
    Ok(AbandonOutcome {
        dispatch: updated_dispatch,
        task: updated_task,
        status,
        escalation,
        stuck,
    })
}

// -- Stuck detection (DES-ORCH-004) -----------------------------------------

/// Checks one Run for the stuck condition and inserts exactly one `stuck`
/// message into the Run mailbox per stuck episode: no task is `ready` or
/// `dispatched`, no dispatch is active (`pending`/`dispatched`), and at least
/// one task is `blocked` or `pending`. Returns the newly inserted message,
/// or `None` if the Run is not stuck or this stuck state was already
/// reported.
///
/// The anti-repeat mechanism is the `orch_runs.stuck_reported` marker: it is
/// set when a stuck message is emitted and cleared as soon as the Run has a
/// runnable task again (`ready`/`dispatched` task or active dispatch), so a
/// later stuck episode emits a fresh message.
pub fn detect_stuck(
    store: &SchedulerStore,
    run_id: &OrchRunId,
    now_ms: SafeU64,
) -> Result<Option<OrchMessage>, LifecycleError> {
    store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let outcome = stuck_step(&tx, run_id, now_ms);
        if outcome.is_ok() {
            tx.commit()?;
        }
        Ok(outcome)
    })?
}

fn stuck_step(
    tx: &Transaction<'_>,
    run_id: &OrchRunId,
    now_ms: SafeU64,
) -> Result<Option<OrchMessage>, LifecycleError> {
    let conn: &Connection = tx;
    if fetch_orch_run(conn, run_id)?.is_none() {
        return Err(LifecycleError::not_found(format!("run {run_id} not found")));
    }
    let tasks = fetch_orch_tasks(conn, run_id, None)?;
    let dispatches = fetch_orch_dispatches(conn, run_id)?;
    let has_runnable_task = tasks
        .iter()
        .any(|task| matches!(task.state, OrchTaskState::Ready | OrchTaskState::Dispatched));
    let has_waiting_task = tasks
        .iter()
        .any(|task| matches!(task.state, OrchTaskState::Pending | OrchTaskState::Blocked));
    let has_active_dispatch = dispatches.iter().any(|dispatch| {
        matches!(
            dispatch.state,
            OrchDispatchState::Pending | OrchDispatchState::Dispatched
        )
    });
    let stuck = !has_runnable_task && !has_active_dispatch && has_waiting_task;
    let reported: i64 = conn.query_row(
        "SELECT stuck_reported FROM orch_runs WHERE id=?1",
        params![run_id.as_str()],
        |row| row.get(0),
    )?;
    if stuck && reported == 0 {
        let waiting = tasks
            .iter()
            .filter(|task| matches!(task.state, OrchTaskState::Pending | OrchTaskState::Blocked))
            .map(|task| format!("{} ({:?})", task.id, task.state))
            .collect::<Vec<_>>()
            .join(", ");
        let draft = SendMessage {
            run_id: run_id.clone(),
            from: HOST_SENDER.to_string(),
            sender_dispatch_id: None,
            to: format!("run:{}", run_id.as_str()),
            kind: OrchMessageKind::Stuck,
            subject: "run stuck".to_string(),
            body: format!("Run {run_id} has no runnable task; waiting on: {waiting}"),
            thread_id: None,
        };
        let message = send_message_tx(tx, &draft, &SendOptions::default(), now_ms)?;
        conn.execute(
            "UPDATE orch_runs SET stuck_reported=1 WHERE id=?1",
            params![run_id.as_str()],
        )?;
        return Ok(Some(message));
    }
    if !stuck && reported != 0 {
        conn.execute(
            "UPDATE orch_runs SET stuck_reported=0 WHERE id=?1",
            params![run_id.as_str()],
        )?;
    }
    Ok(None)
}

/// Clears the stuck marker as soon as the Run has work that can run again
/// (`ready`/`dispatched` task or active `pending`/`dispatched` dispatch), so a
/// later stuck episode emits a fresh `stuck` message (DES-ORCH-004, FIX-3).
/// Called inside every state-changing transaction that can make a Run
/// runnable; `stuck_step` keeps the full emit/rearm logic.
pub(crate) fn rearm_stuck_if_runnable(
    conn: &Connection,
    run_id: &OrchRunId,
) -> Result<(), LifecycleError> {
    let tasks = fetch_orch_tasks(conn, run_id, None)?;
    let runnable_task = tasks
        .iter()
        .any(|task| matches!(task.state, OrchTaskState::Ready | OrchTaskState::Dispatched));
    let runnable_dispatch = if runnable_task {
        true
    } else {
        fetch_orch_dispatches(conn, run_id)?.iter().any(|dispatch| {
            matches!(
                dispatch.state,
                OrchDispatchState::Pending | OrchDispatchState::Dispatched
            )
        })
    };
    if runnable_task || runnable_dispatch {
        conn.execute(
            "UPDATE orch_runs SET stuck_reported=0 WHERE id=?1 AND stuck_reported<>0",
            params![run_id.as_str()],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;
    use tempfile::tempdir;
    use windagent_protocol::v3::{OrchIsolation, OrchRun, OrchTaskState, SessionId};

    use super::*;

    const EXPECTED_TASK_EDGES: &[(OrchTaskState, OrchTaskState)] = &[
        (OrchTaskState::Pending, OrchTaskState::Ready),
        (OrchTaskState::Pending, OrchTaskState::Blocked),
        (OrchTaskState::Pending, OrchTaskState::Failed),
        (OrchTaskState::Ready, OrchTaskState::Dispatched),
        (OrchTaskState::Ready, OrchTaskState::Blocked),
        (OrchTaskState::Ready, OrchTaskState::Failed),
        (OrchTaskState::Dispatched, OrchTaskState::Completed),
        (OrchTaskState::Dispatched, OrchTaskState::Ready),
        (OrchTaskState::Dispatched, OrchTaskState::Failed),
        (OrchTaskState::Blocked, OrchTaskState::Ready),
        (OrchTaskState::Blocked, OrchTaskState::Failed),
    ];
    const EXPECTED_DISPATCH_EDGES: &[(OrchDispatchState, OrchDispatchState)] = &[
        (OrchDispatchState::Pending, OrchDispatchState::Dispatched),
        (OrchDispatchState::Pending, OrchDispatchState::Failed),
        (OrchDispatchState::Pending, OrchDispatchState::CircuitBroken),
        (OrchDispatchState::Dispatched, OrchDispatchState::Completed),
        (OrchDispatchState::Dispatched, OrchDispatchState::Failed),
        (
            OrchDispatchState::Dispatched,
            OrchDispatchState::CircuitBroken,
        ),
    ];
    const EXPECTED_WORKER_EDGES: &[(OrchWorkerState, OrchWorkerState)] = &[
        (OrchWorkerState::Starting, OrchWorkerState::Ready),
        (OrchWorkerState::Starting, OrchWorkerState::StartUnknown),
        (OrchWorkerState::Starting, OrchWorkerState::Stopping),
        (OrchWorkerState::Starting, OrchWorkerState::Failed),
        (OrchWorkerState::Starting, OrchWorkerState::Stopped),
        (OrchWorkerState::Starting, OrchWorkerState::Abandoned),
        (OrchWorkerState::StartUnknown, OrchWorkerState::Ready),
        (OrchWorkerState::StartUnknown, OrchWorkerState::Stopping),
        (OrchWorkerState::StartUnknown, OrchWorkerState::Failed),
        (OrchWorkerState::StartUnknown, OrchWorkerState::Stopped),
        (OrchWorkerState::StartUnknown, OrchWorkerState::Abandoned),
        (OrchWorkerState::Ready, OrchWorkerState::StartUnknown),
        (OrchWorkerState::Ready, OrchWorkerState::Succeeded),
        (OrchWorkerState::Ready, OrchWorkerState::Stopping),
        (OrchWorkerState::Ready, OrchWorkerState::Failed),
        (OrchWorkerState::Ready, OrchWorkerState::Abandoned),
        (OrchWorkerState::Stopping, OrchWorkerState::Stopped),
        (OrchWorkerState::Stopping, OrchWorkerState::StopUnknown),
        (OrchWorkerState::Stopping, OrchWorkerState::Ready),
        (OrchWorkerState::Stopping, OrchWorkerState::Failed),
        (OrchWorkerState::Stopping, OrchWorkerState::Abandoned),
        (OrchWorkerState::StopUnknown, OrchWorkerState::Ready),
        (OrchWorkerState::StopUnknown, OrchWorkerState::Stopped),
        (OrchWorkerState::StopUnknown, OrchWorkerState::Failed),
        (OrchWorkerState::StopUnknown, OrchWorkerState::Abandoned),
    ];
    const TASK_STATES: [OrchTaskState; 6] = [
        OrchTaskState::Pending,
        OrchTaskState::Ready,
        OrchTaskState::Dispatched,
        OrchTaskState::Completed,
        OrchTaskState::Failed,
        OrchTaskState::Blocked,
    ];
    const DISPATCH_STATES: [OrchDispatchState; 5] = [
        OrchDispatchState::Pending,
        OrchDispatchState::Dispatched,
        OrchDispatchState::Completed,
        OrchDispatchState::Failed,
        OrchDispatchState::CircuitBroken,
    ];
    const WORKER_STATES: [OrchWorkerState; 9] = [
        OrchWorkerState::Starting,
        OrchWorkerState::Ready,
        OrchWorkerState::StartUnknown,
        OrchWorkerState::Stopping,
        OrchWorkerState::StopUnknown,
        OrchWorkerState::Succeeded,
        OrchWorkerState::Failed,
        OrchWorkerState::Stopped,
        OrchWorkerState::Abandoned,
    ];

    fn open_store() -> (SchedulerStore, TempDir) {
        let dir = tempdir().unwrap();
        let store = SchedulerStore::open(&dir.path().join("scheduler.sqlite")).unwrap();
        (store, dir)
    }

    fn insert_run(store: &SchedulerStore, id: &str) -> OrchRunId {
        let run_id = OrchRunId::from(id);
        store
            .insert_orch_run(&OrchRun {
                id: run_id.clone(),
                objective: "test run".to_string(),
                coordinator_session_id: SessionId::from("sess-coord"),
                created_ms: SafeU64::new(1_000),
                updated_ms: SafeU64::new(1_000),
            })
            .unwrap();
        run_id
    }

    fn make_task(run_id: &OrchRunId, id: &str, state: OrchTaskState) -> OrchTask {
        OrchTask {
            id: OrchTaskId::from(id),
            run_id: run_id.clone(),
            kind: Default::default(),
            parent_id: None,
            title: format!("Task {id}"),
            spec: "spec".to_string(),
            deps: Vec::new(),
            state,
            result: None,
            note: None,
            attempt: SafeU64::new(0),
            created_ms: SafeU64::new(100),
            updated_ms: SafeU64::new(100),
        }
    }

    fn make_dispatch(
        run_id: &OrchRunId,
        id: &str,
        state: OrchDispatchState,
        worker_state: OrchWorkerState,
    ) -> OrchDispatch {
        OrchDispatch {
            id: OrchDispatchId::from(id),
            run_id: run_id.clone(),
            task_id: OrchTaskId::from("task_any"),
            retry_of: None,
            state,
            worker: OrchWorker {
                agent: "internal".to_string(),
                model_ref: None,
                effort: None,
                kind: None,
                isolation: OrchIsolation::Shared,
                worktree_id: None,
                session_id: None,
                state: worker_state,
                last_error: None,
            },
            depth: SafeU64::new(0),
            outcome: None,
            summary: None,
            files_modified: Vec::new(),
            changeset_id: None,
            created_ms: SafeU64::new(100),
            updated_ms: SafeU64::new(100),
        }
    }

    fn plan_task(key: &str, deps: &[&str]) -> NewOrchTask {
        NewOrchTask {
            key: key.to_string(),
            title: format!("Task {key}"),
            spec: format!("Spec {key}"),
            deps: deps.iter().map(|dep| (*dep).to_string()).collect(),
            parent_key: None,
        }
    }

    #[test]
    fn transition_tables_match_des_orch_002_and_cover_every_pair() {
        assert_eq!(TASK_TRANSITIONS, EXPECTED_TASK_EDGES);
        assert_eq!(DISPATCH_TRANSITIONS, EXPECTED_DISPATCH_EDGES);
        assert_eq!(WORKER_TRANSITIONS, EXPECTED_WORKER_EDGES);
        // Terminal states have no outgoing edge.
        for terminal in [OrchTaskState::Completed, OrchTaskState::Failed] {
            assert!(!TASK_TRANSITIONS.iter().any(|(from, _)| *from == terminal));
        }
        for terminal in [
            OrchDispatchState::Completed,
            OrchDispatchState::Failed,
            OrchDispatchState::CircuitBroken,
        ] {
            assert!(
                !DISPATCH_TRANSITIONS
                    .iter()
                    .any(|(from, _)| *from == terminal)
            );
        }
        for terminal in [
            OrchWorkerState::Succeeded,
            OrchWorkerState::Failed,
            OrchWorkerState::Stopped,
            OrchWorkerState::Abandoned,
        ] {
            assert!(!WORKER_TRANSITIONS.iter().any(|(from, _)| *from == terminal));
        }

        let (store, _dir) = open_store();
        let now = SafeU64::new(9_999);

        // Every task pair.
        for (from_index, from) in TASK_STATES.into_iter().enumerate() {
            for (to_index, to) in TASK_STATES.into_iter().enumerate() {
                let run_id = insert_run(&store, &format!("run_{from_index}_{to_index}"));
                let initial = make_task(&run_id, &format!("task_{from_index}_{to_index}"), from);
                store.insert_orch_task(&initial).unwrap();
                let result = transition_task(&store, &initial.id, to, now);
                if from == to {
                    let outcome = result.expect("same-state is an idempotent no-op");
                    assert_eq!(outcome.task, initial);
                    assert!(outcome.promoted.is_empty());
                    assert_eq!(store.get_orch_task(&initial.id).unwrap(), Some(initial));
                } else if EXPECTED_TASK_EDGES.contains(&(from, to)) {
                    let outcome = result.expect("legal edge");
                    assert_eq!(outcome.task.state, to);
                    assert_eq!(outcome.task.updated_ms, now);
                    assert_eq!(store.get_orch_task(&initial.id).unwrap().unwrap().state, to);
                } else {
                    let error = result.expect_err("illegal edge");
                    assert_eq!(*error.code, ErrorCode::LifecycleConflict);
                    assert!(
                        store.get_orch_task(&initial.id).unwrap().unwrap().state == from,
                        "task {from:?} -> {to:?} must leave state unchanged"
                    );
                }
            }
        }

        // Every dispatch pair.
        for (from_index, from) in DISPATCH_STATES.into_iter().enumerate() {
            for (to_index, to) in DISPATCH_STATES.into_iter().enumerate() {
                let run_id = insert_run(&store, &format!("run_d_{from_index}_{to_index}"));
                let initial = make_dispatch(
                    &run_id,
                    &format!("disp_{from_index}_{to_index}"),
                    from,
                    OrchWorkerState::Ready,
                );
                store.insert_orch_dispatch(&initial).unwrap();
                let result = transition_dispatch(&store, &initial.id, to, now);
                if from == to {
                    assert_eq!(result.expect("same-state is an idempotent no-op"), initial);
                } else if EXPECTED_DISPATCH_EDGES.contains(&(from, to)) {
                    let updated = result.expect("legal edge");
                    assert_eq!(updated.state, to);
                    assert_eq!(updated.updated_ms, now);
                    assert_eq!(
                        store.get_orch_dispatch(&initial.id).unwrap().unwrap().state,
                        to
                    );
                } else {
                    let error = result.expect_err("illegal edge");
                    assert_eq!(*error.code, ErrorCode::LifecycleConflict);
                    assert!(
                        store.get_orch_dispatch(&initial.id).unwrap().unwrap().state == from,
                        "dispatch {from:?} -> {to:?} must leave state unchanged"
                    );
                }
            }
        }

        // Every worker pair.
        for (from_index, from) in WORKER_STATES.into_iter().enumerate() {
            for (to_index, to) in WORKER_STATES.into_iter().enumerate() {
                let run_id = insert_run(&store, &format!("run_w_{from_index}_{to_index}"));
                let initial = make_dispatch(
                    &run_id,
                    &format!("disp_w_{from_index}_{to_index}"),
                    OrchDispatchState::Dispatched,
                    from,
                );
                store.insert_orch_dispatch(&initial).unwrap();
                let result = transition_worker(&store, &initial.id, to);
                if from == to {
                    assert_eq!(
                        result.expect("same-state is an idempotent no-op"),
                        initial.worker
                    );
                } else if EXPECTED_WORKER_EDGES.contains(&(from, to)) {
                    let updated = result.expect("legal edge");
                    assert_eq!(updated.state, to);
                    assert_eq!(
                        store.get_orch_worker(&initial.id).unwrap().unwrap().state,
                        to
                    );
                } else {
                    let error = result.expect_err("illegal edge");
                    assert_eq!(*error.code, ErrorCode::LifecycleConflict);
                    assert!(
                        store.get_orch_worker(&initial.id).unwrap().unwrap().state == from,
                        "worker {from:?} -> {to:?} must leave state unchanged"
                    );
                }
            }
        }
    }

    #[test]
    fn dag_plan_creates_ready_roots_and_pending_children_then_promotes_on_completion() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_dag");
        let now = SafeU64::new(5_000);
        let mut b = plan_task("b", &["a"]);
        b.parent_key = Some("a".to_string());
        let batch = vec![
            plan_task("a", &[]),
            b,
            plan_task("c", &["a"]),
            plan_task("d", &["b", "c"]),
        ];
        let created = create_orch_tasks(&store, &run_id, &batch, now).unwrap();
        assert_eq!(created.len(), 4);
        let [a, b, c, d] = created.as_slice() else {
            panic!("expected 4 created tasks");
        };
        assert_eq!(a.state, OrchTaskState::Ready);
        assert_eq!(b.state, OrchTaskState::Pending);
        assert_eq!(c.state, OrchTaskState::Pending);
        assert_eq!(d.state, OrchTaskState::Pending);
        for task in &created {
            assert_eq!(task.attempt, SafeU64::new(0));
            assert_eq!(task.created_ms, now);
            assert_eq!(task.updated_ms, now);
            assert_eq!(task.run_id, run_id);
        }
        assert!(a.id.as_str().starts_with("task_"));
        assert_eq!(b.parent_id, Some(a.id.clone()));
        assert_eq!(b.deps, vec![a.id.clone()]);
        assert_eq!(c.deps, vec![a.id.clone()]);
        assert_eq!(d.deps, vec![b.id.clone(), c.id.clone()]);

        // A: ready -> dispatched (no promotion), then dispatched -> completed.
        let dispatched = transition_task(
            &store,
            &a.id,
            OrchTaskState::Dispatched,
            SafeU64::new(5_100),
        )
        .unwrap();
        assert_eq!(dispatched.task.state, OrchTaskState::Dispatched);
        assert!(dispatched.promoted.is_empty());
        let completed =
            transition_task(&store, &a.id, OrchTaskState::Completed, SafeU64::new(5_200)).unwrap();
        assert_eq!(completed.task.state, OrchTaskState::Completed);
        // B and C share created_ms, so (created_ms, id) order is id-based.
        let mut promoted_ids: Vec<&str> = completed
            .promoted
            .iter()
            .map(|task| task.id.as_str())
            .collect();
        promoted_ids.sort_unstable();
        let mut expected_ids = vec![b.id.as_str(), c.id.as_str()];
        expected_ids.sort_unstable();
        assert_eq!(promoted_ids, expected_ids);
        assert!(
            completed
                .promoted
                .iter()
                .all(|task| task.state == OrchTaskState::Ready)
        );
        assert_eq!(
            store.get_orch_task(&d.id).unwrap().unwrap().state,
            OrchTaskState::Pending
        );

        // Completing B alone does not satisfy D (still waits for C).
        transition_task(
            &store,
            &b.id,
            OrchTaskState::Dispatched,
            SafeU64::new(5_300),
        )
        .unwrap();
        let b_done =
            transition_task(&store, &b.id, OrchTaskState::Completed, SafeU64::new(5_400)).unwrap();
        assert!(b_done.promoted.is_empty());
        assert_eq!(
            store.get_orch_task(&d.id).unwrap().unwrap().state,
            OrchTaskState::Pending
        );
        // Completing C promotes D.
        transition_task(
            &store,
            &c.id,
            OrchTaskState::Dispatched,
            SafeU64::new(5_500),
        )
        .unwrap();
        let c_done =
            transition_task(&store, &c.id, OrchTaskState::Completed, SafeU64::new(5_600)).unwrap();
        assert_eq!(
            c_done
                .promoted
                .iter()
                .map(|task| task.id.as_str())
                .collect::<Vec<_>>(),
            vec![d.id.as_str()]
        );
        assert_eq!(
            store.get_orch_task(&d.id).unwrap().unwrap().state,
            OrchTaskState::Ready
        );

        // Repeating the same completion is an idempotent no-op.
        let again =
            transition_task(&store, &c.id, OrchTaskState::Completed, SafeU64::new(5_700)).unwrap();
        assert!(again.promoted.is_empty());
        assert_eq!(again.task.updated_ms, SafeU64::new(5_600));
    }

    #[test]
    fn plan_batch_rejects_cycle_unknown_dep_self_and_duplicates_without_writing() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_invalid");
        let now = SafeU64::new(6_000);
        let existing = create_orch_tasks(&store, &run_id, &[plan_task("x", &[])], now).unwrap();
        assert_eq!(existing.len(), 1);

        let cases: Vec<(Vec<NewOrchTask>, &str)> = vec![
            (
                vec![plan_task("a", &["b"]), plan_task("b", &["a"])],
                "cycle",
            ),
            (vec![plan_task("self", &["self"])], "itself"),
            (vec![plan_task("u", &["ghost"])], "ghost"),
            (
                vec![plan_task("dup", &[]), plan_task("dup", &[])],
                "duplicate",
            ),
            (
                vec![NewOrchTask {
                    key: "Bad Key".to_string(),
                    title: "t".to_string(),
                    spec: "s".to_string(),
                    deps: Vec::new(),
                    parent_key: None,
                }],
                "invalid task key",
            ),
            (
                vec![NewOrchTask {
                    parent_key: Some("nope".to_string()),
                    ..plan_task("orphan", &[])
                }],
                "parent_key",
            ),
            (
                vec![plan_task("ok", &[]), plan_task("bad", &["ghost"])],
                "ghost",
            ),
        ];
        for (batch, expected_fragment) in &cases {
            let error = create_orch_tasks(&store, &run_id, batch, now).expect_err("batch rejected");
            assert_eq!(*error.code, ErrorCode::InvalidParams, "{error:?}");
            assert!(
                error.message.contains(expected_fragment),
                "expected {expected_fragment:?} in {:?}",
                error.message
            );
            assert_eq!(
                store.list_orch_tasks(&run_id, None).unwrap().len(),
                1,
                "rejected batch must write nothing"
            );
        }

        // Three-node cycle pointing forward and backward.
        let error = create_orch_tasks(
            &store,
            &run_id,
            &[
                plan_task("n1", &["n2"]),
                plan_task("n2", &["n3"]),
                plan_task("n3", &["n1"]),
            ],
            now,
        )
        .unwrap_err();
        assert_eq!(*error.code, ErrorCode::InvalidParams);
        assert!(error.message.contains("cycle"));

        // Empty batch and missing run.
        let error = create_orch_tasks(&store, &run_id, &[], now).unwrap_err();
        assert_eq!(*error.code, ErrorCode::InvalidParams);
        let error = create_orch_tasks(
            &store,
            &OrchRunId::from("run_missing"),
            &[plan_task("x", &[])],
            now,
        )
        .unwrap_err();
        assert_eq!(*error.code, ErrorCode::NotFound);
    }

    #[test]
    fn plan_batch_can_depend_on_existing_run_tasks_across_batches() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_cross");
        let now = SafeU64::new(7_000);
        let first = create_orch_tasks(
            &store,
            &run_id,
            &[plan_task("a", &[]), plan_task("b", &["a"])],
            now,
        )
        .unwrap();
        let [a, b] = first.as_slice() else {
            panic!("expected 2 tasks");
        };
        assert_eq!(a.state, OrchTaskState::Ready);
        assert_eq!(b.state, OrchTaskState::Pending);

        // Completing A promotes B; B is still not completed.
        transition_task(&store, &a.id, OrchTaskState::Dispatched, now).unwrap();
        let done = transition_task(&store, &a.id, OrchTaskState::Completed, now).unwrap();
        assert_eq!(
            done.promoted
                .iter()
                .map(|task| task.id.as_str())
                .collect::<Vec<_>>(),
            vec![b.id.as_str()]
        );

        // New batch references existing task ids from the previous batch.
        let second = create_orch_tasks(
            &store,
            &run_id,
            &[
                plan_task("c", &[b.id.as_str()]),
                plan_task("d", &[a.id.as_str()]),
            ],
            SafeU64::new(7_100),
        )
        .unwrap();
        let [c, d] = second.as_slice() else {
            panic!("expected 2 tasks");
        };
        assert_eq!(c.state, OrchTaskState::Pending, "B is only ready");
        assert_eq!(d.state, OrchTaskState::Ready, "A is completed");
        assert_eq!(c.deps, vec![b.id.clone()]);
        assert_eq!(d.deps, vec![a.id.clone()]);

        // Completing B promotes C from the later batch.
        transition_task(&store, &b.id, OrchTaskState::Dispatched, now).unwrap();
        let b_done = transition_task(&store, &b.id, OrchTaskState::Completed, now).unwrap();
        assert_eq!(
            b_done
                .promoted
                .iter()
                .map(|task| task.id.as_str())
                .collect::<Vec<_>>(),
            vec![c.id.as_str()]
        );
    }

    #[test]
    fn identical_updates_are_idempotent() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_idem");
        let task = make_task(&run_id, "task_idem", OrchTaskState::Ready);
        store.insert_orch_task(&task).unwrap();
        let first = transition_task(
            &store,
            &task.id,
            OrchTaskState::Dispatched,
            SafeU64::new(2_000),
        )
        .unwrap();
        let second = transition_task(
            &store,
            &task.id,
            OrchTaskState::Dispatched,
            SafeU64::new(2_001),
        )
        .unwrap();
        assert_eq!(first, second);
        assert_eq!(first.task.updated_ms, SafeU64::new(2_000));
        assert_eq!(
            store.get_orch_task(&task.id).unwrap().unwrap().updated_ms,
            SafeU64::new(2_000)
        );

        let dispatch = make_dispatch(
            &run_id,
            "disp_idem",
            OrchDispatchState::Pending,
            OrchWorkerState::Starting,
        );
        store.insert_orch_dispatch(&dispatch).unwrap();
        let first = transition_dispatch(
            &store,
            &dispatch.id,
            OrchDispatchState::Dispatched,
            SafeU64::new(3_000),
        )
        .unwrap();
        let second = transition_dispatch(
            &store,
            &dispatch.id,
            OrchDispatchState::Dispatched,
            SafeU64::new(3_001),
        )
        .unwrap();
        assert_eq!(first, second);
        assert_eq!(first.updated_ms, SafeU64::new(3_000));

        let first = transition_worker(&store, &dispatch.id, OrchWorkerState::Ready).unwrap();
        let second = transition_worker(&store, &dispatch.id, OrchWorkerState::Ready).unwrap();
        assert_eq!(first, second);
        assert_eq!(first.state, OrchWorkerState::Ready);

        // Terminal no-op keeps the record unchanged.
        let completed = make_task(&run_id, "task_done", OrchTaskState::Completed);
        store.insert_orch_task(&completed).unwrap();
        let same = transition_task(
            &store,
            &completed.id,
            OrchTaskState::Completed,
            SafeU64::new(4_000),
        )
        .unwrap();
        assert_eq!(same.task, completed);

        // Two concurrent identical updates: both succeed, one writes.
        let concurrent = make_task(&run_id, "task_concurrent", OrchTaskState::Ready);
        store.insert_orch_task(&concurrent).unwrap();
        let (left, right) = std::thread::scope(|scope| {
            let left = scope.spawn(|| {
                transition_task(
                    &store,
                    &concurrent.id,
                    OrchTaskState::Dispatched,
                    SafeU64::new(8_000),
                )
            });
            let right = scope.spawn(|| {
                transition_task(
                    &store,
                    &concurrent.id,
                    OrchTaskState::Dispatched,
                    SafeU64::new(8_001),
                )
            });
            (left.join().unwrap(), right.join().unwrap())
        });
        let left = left.expect("first concurrent update");
        let right = right.expect("second concurrent update");
        assert_eq!(left.task.state, OrchTaskState::Dispatched);
        assert_eq!(right.task.state, OrchTaskState::Dispatched);
        let stored = store.get_orch_task(&concurrent.id).unwrap().unwrap();
        assert_eq!(stored.state, OrchTaskState::Dispatched);
        assert!(
            stored.updated_ms == SafeU64::new(8_000) || stored.updated_ms == SafeU64::new(8_001)
        );
    }

    #[test]
    fn transition_missing_rows_return_not_found() {
        let (store, _dir) = open_store();
        let error = transition_task(
            &store,
            &OrchTaskId::from("task_missing"),
            OrchTaskState::Ready,
            SafeU64::new(1),
        )
        .unwrap_err();
        assert_eq!(*error.code, ErrorCode::NotFound);
        let error = transition_dispatch(
            &store,
            &OrchDispatchId::from("disp_missing"),
            OrchDispatchState::Dispatched,
            SafeU64::new(1),
        )
        .unwrap_err();
        assert_eq!(*error.code, ErrorCode::NotFound);
        let error = transition_worker(
            &store,
            &OrchDispatchId::from("disp_missing"),
            OrchWorkerState::Ready,
        )
        .unwrap_err();
        assert_eq!(*error.code, ErrorCode::NotFound);
    }

    #[test]
    fn dependency_graph_validation_keeps_the_company_earlier_rule() {
        let existing: HashSet<String> = ["task_existing".to_string()].into_iter().collect();
        let keys = ["a".to_string(), "b".to_string()];
        let ok = [Vec::new(), vec!["a".to_string()]];
        assert!(
            validate_dependency_graph(&keys, &ok, &HashSet::new(), DependencyOrder::EarlierOnly)
                .is_ok()
        );
        let forward = [vec!["b".to_string()], Vec::new()];
        let error = validate_dependency_graph(
            &keys,
            &forward,
            &HashSet::new(),
            DependencyOrder::EarlierOnly,
        )
        .unwrap_err();
        assert!(error.contains("later or self"));
        assert!(
            validate_dependency_graph(&keys, &forward, &existing, DependencyOrder::AnyAcyclic)
                .is_ok()
        );
        let cycle = [vec!["b".to_string()], vec!["a".to_string()]];
        let error =
            validate_dependency_graph(&keys, &cycle, &existing, DependencyOrder::AnyAcyclic)
                .unwrap_err();
        assert!(error.contains("cycle"));
        let external = [vec!["task_existing".to_string()]];
        let external_keys = ["a".to_string()];
        assert!(
            validate_dependency_graph(
                &external_keys,
                &external,
                &existing,
                DependencyOrder::AnyAcyclic
            )
            .is_ok()
        );
        assert!(
            validate_dependency_graph(
                &external_keys,
                &external,
                &existing,
                DependencyOrder::EarlierOnly
            )
            .unwrap_err()
            .contains("unknown key")
        );
    }
}

#[cfg(test)]
mod ph05_tests {
    use std::cell::Cell;

    use serde_json::json;
    use tempfile::TempDir;
    use tempfile::tempdir;
    use windagent_protocol::v3::{OrchIsolation, OrchRun, SessionId};

    use super::*;
    use crate::orchestration::mailbox::{ack_batch, receive_batch, run_mailbox};
    use crate::scheduler::store::SchedulerStore;

    const TASK_METHOD: &str = "orch_done";
    const RETRY_METHOD: &str = "orch/worker.retry";

    fn open_store() -> (SchedulerStore, TempDir) {
        let dir = tempdir().unwrap();
        let store = SchedulerStore::open(&dir.path().join("scheduler.sqlite")).unwrap();
        (store, dir)
    }

    fn insert_run(store: &SchedulerStore, id: &str) -> OrchRunId {
        let run_id = OrchRunId::from(id);
        store
            .insert_orch_run(&OrchRun {
                id: run_id.clone(),
                objective: "test run".to_string(),
                coordinator_session_id: SessionId::from("sess-coord"),
                created_ms: SafeU64::new(1_000),
                updated_ms: SafeU64::new(1_000),
            })
            .unwrap();
        run_id
    }

    fn seed_task(
        store: &SchedulerStore,
        run_id: &OrchRunId,
        id: &str,
        state: OrchTaskState,
        attempt: u64,
    ) -> OrchTask {
        let task = OrchTask {
            id: OrchTaskId::from(id),
            run_id: run_id.clone(),
            kind: Default::default(),
            parent_id: None,
            title: format!("Task {id}"),
            spec: "spec".to_string(),
            deps: Vec::new(),
            state,
            result: None,
            note: None,
            attempt: SafeU64::new(attempt),
            created_ms: SafeU64::new(2_000),
            updated_ms: SafeU64::new(2_000),
        };
        store.insert_orch_task(&task).unwrap();
        task
    }

    fn seed_dispatch(
        store: &SchedulerStore,
        run_id: &OrchRunId,
        task_id: &OrchTaskId,
        id: &str,
        worktree_id: Option<&str>,
        created_ms: u64,
    ) -> OrchDispatch {
        let dispatch = OrchDispatch {
            id: OrchDispatchId::from(id),
            run_id: run_id.clone(),
            task_id: task_id.clone(),
            retry_of: None,
            state: OrchDispatchState::Dispatched,
            worker: OrchWorker {
                agent: "internal".to_string(),
                model_ref: None,
                effort: Some("high".to_string()),
                kind: None,
                isolation: if worktree_id.is_some() {
                    OrchIsolation::Worktree
                } else {
                    OrchIsolation::Shared
                },
                worktree_id: worktree_id.map(str::to_string),
                session_id: None,
                state: OrchWorkerState::Ready,
                last_error: None,
            },
            depth: SafeU64::new(0),
            outcome: None,
            summary: None,
            files_modified: Vec::new(),
            changeset_id: None,
            created_ms: SafeU64::new(created_ms),
            updated_ms: SafeU64::new(created_ms),
        };
        store.insert_orch_dispatch(&dispatch).unwrap();
        dispatch
    }

    fn plan_task(key: &str, deps: &[&str]) -> NewOrchTask {
        NewOrchTask {
            key: key.to_string(),
            title: format!("Task {key}"),
            spec: format!("Spec {key}"),
            deps: deps.iter().map(|dep| (*dep).to_string()).collect(),
            parent_key: None,
        }
    }

    fn completion(
        request_id: &str,
        dispatch_id: &OrchDispatchId,
        outcome: OrchOutcome,
        summary: Option<&str>,
    ) -> CompleteDispatchRequest {
        CompleteDispatchRequest {
            method: TASK_METHOD.to_string(),
            request_id: request_id.to_string(),
            dispatch_id: dispatch_id.clone(),
            outcome,
            summary: summary.map(str::to_string),
            files_modified: Vec::new(),
            changeset_id: None,
        }
    }

    fn retry_request(
        request_id: &str,
        dispatch_id: &OrchDispatchId,
        worktree_id: Option<&str>,
    ) -> RetryDispatchRequest {
        RetryDispatchRequest {
            method: RETRY_METHOD.to_string(),
            request_id: request_id.to_string(),
            dispatch_id: dispatch_id.clone(),
            worktree_id: worktree_id.map(str::to_string),
            isolation: None,
        }
    }

    fn activate(store: &SchedulerStore, dispatch: &OrchDispatch, now: u64) -> OrchDispatch {
        transition_dispatch(
            store,
            &dispatch.id,
            OrchDispatchState::Dispatched,
            SafeU64::new(now),
        )
        .unwrap();
        transition_worker(store, &dispatch.id, OrchWorkerState::Ready).unwrap();
        store.get_orch_dispatch(&dispatch.id).unwrap().unwrap()
    }

    fn messages_of(
        store: &SchedulerStore,
        run_id: &OrchRunId,
        kind: OrchMessageKind,
    ) -> Vec<OrchMessage> {
        store
            .list_orch_messages(run_id, false)
            .unwrap()
            .into_iter()
            .filter(|message| message.kind == kind)
            .collect()
    }

    fn escalations(store: &SchedulerStore, run_id: &OrchRunId) -> Vec<OrchMessage> {
        messages_of(store, run_id, OrchMessageKind::Escalation)
    }

    fn stucks(store: &SchedulerStore, run_id: &OrchRunId) -> Vec<OrchMessage> {
        messages_of(store, run_id, OrchMessageKind::Stuck)
    }

    fn run_in_tx<T>(
        store: &SchedulerStore,
        action: impl FnOnce(&Transaction<'_>) -> Result<T, LifecycleError>,
    ) -> Result<T, LifecycleError> {
        store.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let outcome = action(&tx);
            if outcome.is_ok() {
                tx.commit()?;
            }
            Ok(outcome)
        })?
    }

    #[test]
    fn stale_dispatch_completion_after_retry_is_rejected_without_changes() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_stale");
        let task = seed_task(&store, &run_id, "task_stale", OrchTaskState::Dispatched, 1);
        let first = seed_dispatch(
            &store,
            &run_id,
            &task.id,
            "disp_stale_1",
            Some("wt-1"),
            1_000,
        );

        // Retry while the dispatch is still dispatched is a lifecycle conflict.
        let early = retry_dispatch(
            &store,
            &retry_request("early-retry", &first.id, None),
            SafeU64::new(1_050),
        )
        .unwrap_err();
        assert_eq!(*early.code, ErrorCode::LifecycleConflict);
        assert_eq!(store.list_orch_dispatches(&run_id).unwrap().len(), 1);

        // Under-threshold failure: dispatch failed, task ready, worker failed.
        let failed = complete_dispatch(
            &store,
            &completion("fail-1", &first.id, OrchOutcome::Failed, Some("boom")),
            3,
            SafeU64::new(2_000),
        )
        .unwrap();
        assert!(!failed.replayed);
        assert_eq!(failed.result.dispatch.state, OrchDispatchState::Failed);
        assert_eq!(failed.result.dispatch.outcome, Some(OrchOutcome::Failed));
        assert_eq!(failed.result.task.state, OrchTaskState::Ready);
        assert_eq!(failed.result.task.attempt, SafeU64::new(1));
        assert_eq!(failed.result.dispatch.worker.state, OrchWorkerState::Failed);
        assert!(failed.result.escalation.is_none());
        assert!(failed.result.promoted.is_empty());

        // Retry reuses the worktree, records retry_of, bumps attempt, queues pending.
        let retried = retry_dispatch(
            &store,
            &retry_request("retry-1", &first.id, None),
            SafeU64::new(3_000),
        )
        .unwrap();
        assert!(!retried.replayed);
        let second = &retried.result.dispatch;
        assert_ne!(second.id, first.id);
        assert_eq!(second.retry_of, Some(first.id.clone()));
        assert_eq!(second.state, OrchDispatchState::Pending);
        assert_eq!(second.worker.state, OrchWorkerState::Starting);
        assert_eq!(second.worker.worktree_id, Some("wt-1".to_string()));
        assert_eq!(second.worker.agent, "internal");
        assert_eq!(second.worker.effort, Some("high".to_string()));
        assert_eq!(second.created_ms, SafeU64::new(3_000));
        assert_eq!(retried.result.task.state, OrchTaskState::Dispatched);
        assert_eq!(retried.result.task.attempt, SafeU64::new(2));

        // The old (retried) dispatch reports done again -> stale_dispatch.
        let stale = complete_dispatch(
            &store,
            &completion("late-1", &first.id, OrchOutcome::Succeeded, Some("late")),
            3,
            SafeU64::new(4_000),
        )
        .unwrap_err();
        assert_eq!(*stale.code, ErrorCode::StaleDispatch);
        assert_eq!(
            store.get_orch_dispatch(&first.id).unwrap().unwrap().state,
            OrchDispatchState::Failed
        );
        let task_after = store.get_orch_task(&task.id).unwrap().unwrap();
        assert_eq!(task_after.state, OrchTaskState::Dispatched);
        assert_eq!(task_after.attempt, SafeU64::new(2));
        assert_eq!(
            store.get_orch_dispatch(&second.id).unwrap().unwrap().state,
            OrchDispatchState::Pending
        );
        assert!(
            store
                .get_orch_receipt(&run_id, TASK_METHOD, "late-1")
                .unwrap()
                .is_none(),
            "stale completion must not write a receipt"
        );

        // A worktree override on retry replaces the reused worktree.
        let other_task = seed_task(
            &store,
            &run_id,
            "task_override",
            OrchTaskState::Dispatched,
            1,
        );
        let failing = seed_dispatch(
            &store,
            &run_id,
            &other_task.id,
            "disp_override_1",
            Some("wt-old"),
            5_000,
        );
        complete_dispatch(
            &store,
            &completion("fail-override", &failing.id, OrchOutcome::Failed, None),
            3,
            SafeU64::new(5_100),
        )
        .unwrap();
        let overridden = retry_dispatch(
            &store,
            &retry_request("retry-override", &failing.id, Some("wt-new")),
            SafeU64::new(5_200),
        )
        .unwrap();
        assert_eq!(
            overridden.result.dispatch.worker.worktree_id,
            Some("wt-new".to_string())
        );
    }

    #[test]
    fn circuit_breaker_trips_after_three_failures_and_emits_one_escalation() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_cb");
        let task = seed_task(&store, &run_id, "task_cb", OrchTaskState::Dispatched, 1);
        let d1 = seed_dispatch(&store, &run_id, &task.id, "disp_cb_1", None, 1_000);
        let first = complete_dispatch(
            &store,
            &completion("cb-f1", &d1.id, OrchOutcome::Failed, Some("e1")),
            3,
            SafeU64::new(1_100),
        )
        .unwrap();
        assert_eq!(first.result.dispatch.state, OrchDispatchState::Failed);
        assert_eq!(first.result.task.state, OrchTaskState::Ready);
        assert!(first.result.escalation.is_none());
        assert!(escalations(&store, &run_id).is_empty());

        let r2 = retry_dispatch(
            &store,
            &retry_request("cb-r2", &d1.id, None),
            SafeU64::new(1_200),
        )
        .unwrap();
        let d2 = activate(&store, &r2.result.dispatch, 1_250);
        let second = complete_dispatch(
            &store,
            &completion("cb-f2", &d2.id, OrchOutcome::Failed, Some("e2")),
            3,
            SafeU64::new(1_300),
        )
        .unwrap();
        assert_eq!(second.result.dispatch.state, OrchDispatchState::Failed);
        assert_eq!(second.result.task.state, OrchTaskState::Ready);
        assert!(second.result.escalation.is_none());
        assert!(escalations(&store, &run_id).is_empty());

        let r3 = retry_dispatch(
            &store,
            &retry_request("cb-r3", &d2.id, None),
            SafeU64::new(1_400),
        )
        .unwrap();
        let d3 = activate(&store, &r3.result.dispatch, 1_450);
        let third = complete_dispatch(
            &store,
            &completion("cb-f3", &d3.id, OrchOutcome::Failed, Some("last boom")),
            3,
            SafeU64::new(1_500),
        )
        .unwrap();
        assert_eq!(
            third.result.dispatch.state,
            OrchDispatchState::CircuitBroken,
            "the threshold failure goes straight to circuit_broken"
        );
        assert_eq!(third.result.dispatch.outcome, Some(OrchOutcome::Failed));
        assert_eq!(third.result.dispatch.summary.as_deref(), Some("last boom"));
        assert_eq!(third.result.task.state, OrchTaskState::Failed);
        assert_eq!(third.result.task.attempt, SafeU64::new(3));
        assert_eq!(third.result.dispatch.worker.state, OrchWorkerState::Failed);

        let escalation = third.result.escalation.clone().expect("escalation message");
        assert_eq!(escalation.kind, OrchMessageKind::Escalation);
        assert_eq!(escalation.from, "system");
        assert_eq!(escalation.to, format!("run:{}", run_id.as_str()));
        assert_eq!(escalation.dispatch_id, Some(d3.id.clone()));
        assert_eq!(escalation.run_id, run_id);
        assert!(escalation.body.contains('3'), "{}", escalation.body);
        assert!(escalation.body.contains("last boom"), "{}", escalation.body);
        assert_eq!(escalation.delivered_ms, None);
        assert_eq!(escalation.acknowledged_ms, None);
        assert_eq!(escalation.created_ms, SafeU64::new(1_500));
        let stored = escalations(&store, &run_id);
        assert_eq!(stored, vec![escalation]);

        // Retry on circuit_broken is rejected and creates nothing.
        let retry_err = retry_dispatch(
            &store,
            &retry_request("cb-r4", &d3.id, None),
            SafeU64::new(1_600),
        )
        .unwrap_err();
        assert_eq!(*retry_err.code, ErrorCode::LifecycleConflict);
        assert_eq!(store.list_orch_dispatches(&run_id).unwrap().len(), 3);

        // Same request_id replays the stored result despite the terminal state.
        let replay = complete_dispatch(
            &store,
            &completion("cb-f3", &d3.id, OrchOutcome::Failed, Some("last boom")),
            3,
            SafeU64::new(1_700),
        )
        .unwrap();
        assert!(replay.replayed);
        assert_eq!(replay.result, third.result);
        assert_eq!(escalations(&store, &run_id).len(), 1);

        // Same request_id with a different payload conflicts and changes nothing.
        let conflict = complete_dispatch(
            &store,
            &completion("cb-f3", &d3.id, OrchOutcome::Failed, Some("other")),
            3,
            SafeU64::new(1_800),
        )
        .unwrap_err();
        assert_eq!(*conflict.code, ErrorCode::RequestConflict);
        assert_eq!(
            store.get_orch_dispatch(&d3.id).unwrap().unwrap().state,
            OrchDispatchState::CircuitBroken
        );
        assert_eq!(escalations(&store, &run_id).len(), 1);

        // A fresh request id on the finished dispatch is stale_dispatch.
        let stale = complete_dispatch(
            &store,
            &completion("cb-other", &d3.id, OrchOutcome::Failed, Some("last boom")),
            3,
            SafeU64::new(1_900),
        )
        .unwrap_err();
        assert_eq!(*stale.code, ErrorCode::StaleDispatch);
    }

    #[test]
    fn circuit_breaker_threshold_is_respected() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_cb2");
        let task = seed_task(&store, &run_id, "task_cb2", OrchTaskState::Dispatched, 1);
        let d1 = seed_dispatch(&store, &run_id, &task.id, "disp_cb2_1", None, 1_000);
        let first = complete_dispatch(
            &store,
            &completion("cb2-f1", &d1.id, OrchOutcome::Failed, Some("e1")),
            2,
            SafeU64::new(1_100),
        )
        .unwrap();
        assert_eq!(first.result.dispatch.state, OrchDispatchState::Failed);
        assert!(first.result.escalation.is_none());

        let r2 = retry_dispatch(
            &store,
            &retry_request("cb2-r2", &d1.id, None),
            SafeU64::new(1_200),
        )
        .unwrap();
        let d2 = activate(&store, &r2.result.dispatch, 1_250);
        let second = complete_dispatch(
            &store,
            &completion("cb2-f2", &d2.id, OrchOutcome::Failed, Some("e2")),
            2,
            SafeU64::new(1_300),
        )
        .unwrap();
        assert_eq!(
            second.result.dispatch.state,
            OrchDispatchState::CircuitBroken
        );
        assert_eq!(second.result.task.state, OrchTaskState::Failed);
        assert_eq!(escalations(&store, &run_id).len(), 1);

        // Threshold 1 trips on the first failure.
        let one_run = insert_run(&store, "run_cb1");
        let one_task = seed_task(&store, &one_run, "task_cb1", OrchTaskState::Dispatched, 1);
        let one_dispatch = seed_dispatch(&store, &one_run, &one_task.id, "disp_cb1_1", None, 2_000);
        let hit = complete_dispatch(
            &store,
            &completion(
                "cb1-f1",
                &one_dispatch.id,
                OrchOutcome::Failed,
                Some("boom"),
            ),
            1,
            SafeU64::new(2_100),
        )
        .unwrap();
        assert_eq!(hit.result.dispatch.state, OrchDispatchState::CircuitBroken);
        assert_eq!(hit.result.task.state, OrchTaskState::Failed);
        assert_eq!(escalations(&store, &one_run).len(), 1);
    }

    #[test]
    fn successful_completion_sets_fields_and_promotes_dependents() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_success");
        let created = create_orch_tasks(
            &store,
            &run_id,
            &[plan_task("a", &[]), plan_task("b", &["a"])],
            SafeU64::new(1_000),
        )
        .unwrap();
        let [a, b] = created.as_slice() else {
            panic!("expected 2 tasks");
        };
        transition_task(
            &store,
            &a.id,
            OrchTaskState::Dispatched,
            SafeU64::new(1_100),
        )
        .unwrap();
        let dispatch = seed_dispatch(&store, &run_id, &a.id, "disp_success_1", None, 1_100);
        let mut request = completion(
            "ok-1",
            &dispatch.id,
            OrchOutcome::Succeeded,
            Some("all done"),
        );
        request.files_modified = vec!["src/lib.rs".to_string()];
        request.changeset_id = Some(ChangeSetId::from("cs-1"));
        let done = complete_dispatch(&store, &request, 3, SafeU64::new(1_200)).unwrap();
        assert!(!done.replayed);
        assert_eq!(done.result.dispatch.state, OrchDispatchState::Completed);
        assert_eq!(done.result.dispatch.outcome, Some(OrchOutcome::Succeeded));
        assert_eq!(done.result.dispatch.summary.as_deref(), Some("all done"));
        assert_eq!(done.result.dispatch.files_modified, vec!["src/lib.rs"]);
        assert_eq!(
            done.result.dispatch.changeset_id,
            Some(ChangeSetId::from("cs-1"))
        );
        assert_eq!(
            done.result.dispatch.worker.state,
            OrchWorkerState::Succeeded
        );
        assert_eq!(done.result.task.state, OrchTaskState::Completed);
        assert_eq!(
            done.result
                .promoted
                .iter()
                .map(|task| task.id.as_str())
                .collect::<Vec<_>>(),
            vec![b.id.as_str()]
        );
        assert_eq!(
            store.get_orch_task(&b.id).unwrap().unwrap().state,
            OrchTaskState::Ready
        );
        assert!(done.result.escalation.is_none());
        assert!(done.result.stuck.is_none());

        // Same request id replays; a new one on the ended dispatch is stale.
        let replay = complete_dispatch(&store, &request, 3, SafeU64::new(1_300)).unwrap();
        assert!(replay.replayed);
        assert_eq!(replay.result, done.result);
        let stale = complete_dispatch(
            &store,
            &completion(
                "ok-2",
                &dispatch.id,
                OrchOutcome::Succeeded,
                Some("all done"),
            ),
            3,
            SafeU64::new(1_400),
        )
        .unwrap_err();
        assert_eq!(*stale.code, ErrorCode::StaleDispatch);
    }

    #[test]
    fn blocked_only_run_emits_exactly_one_stuck_message_and_rearms_after_progress() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_stuck");
        let created = create_orch_tasks(
            &store,
            &run_id,
            &[plan_task("a", &[]), plan_task("b", &["a"])],
            SafeU64::new(3_000),
        )
        .unwrap();
        let [a, _b] = created.as_slice() else {
            panic!("expected 2 tasks");
        };
        // A ready keeps the Run runnable.
        assert!(
            detect_stuck(&store, &run_id, SafeU64::new(3_100))
                .unwrap()
                .is_none()
        );
        assert!(stucks(&store, &run_id).is_empty());

        // Block A: only blocked A and pending B remain.
        transition_task(&store, &a.id, OrchTaskState::Blocked, SafeU64::new(3_200)).unwrap();
        let first = detect_stuck(&store, &run_id, SafeU64::new(3_300))
            .unwrap()
            .expect("stuck reported");
        assert_eq!(first.kind, OrchMessageKind::Stuck);
        assert_eq!(first.from, "system");
        assert_eq!(first.to, format!("run:{}", run_id.as_str()));
        assert_eq!(first.dispatch_id, None);
        assert!(first.body.contains(a.id.as_str()), "{}", first.body);
        assert_eq!(first.created_ms, SafeU64::new(3_300));
        assert_eq!(first.delivered_ms, None);
        assert_eq!(first.acknowledged_ms, None);

        // Calling again while still stuck creates nothing more.
        assert!(
            detect_stuck(&store, &run_id, SafeU64::new(3_400))
                .unwrap()
                .is_none()
        );
        assert!(
            detect_stuck(&store, &run_id, SafeU64::new(3_500))
                .unwrap()
                .is_none()
        );
        assert_eq!(stucks(&store, &run_id).len(), 1);

        // Runnable again clears the marker; stuck again emits a fresh message.
        transition_task(&store, &a.id, OrchTaskState::Ready, SafeU64::new(3_600)).unwrap();
        assert!(
            detect_stuck(&store, &run_id, SafeU64::new(3_700))
                .unwrap()
                .is_none()
        );
        transition_task(&store, &a.id, OrchTaskState::Blocked, SafeU64::new(3_800)).unwrap();
        let second = detect_stuck(&store, &run_id, SafeU64::new(3_900))
            .unwrap()
            .expect("second stuck episode");
        assert_ne!(second.id, first.id);
        assert_eq!(stucks(&store, &run_id).len(), 2);
        assert!(
            detect_stuck(&store, &run_id, SafeU64::new(4_000))
                .unwrap()
                .is_none()
        );
        assert_eq!(stucks(&store, &run_id).len(), 2);

        let error =
            detect_stuck(&store, &OrchRunId::from("run_missing"), SafeU64::new(4_100)).unwrap_err();
        assert_eq!(*error.code, ErrorCode::NotFound);
    }

    #[test]
    fn completion_that_leaves_only_blocked_tasks_emits_stuck_once() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_stuck_complete");
        let created = create_orch_tasks(
            &store,
            &run_id,
            &[plan_task("a", &[]), plan_task("b", &[])],
            SafeU64::new(5_000),
        )
        .unwrap();
        let [a, b] = created.as_slice() else {
            panic!("expected 2 tasks");
        };
        transition_task(&store, &b.id, OrchTaskState::Blocked, SafeU64::new(5_100)).unwrap();
        transition_task(
            &store,
            &a.id,
            OrchTaskState::Dispatched,
            SafeU64::new(5_200),
        )
        .unwrap();
        let dispatch = seed_dispatch(&store, &run_id, &a.id, "disp_stuck_complete", None, 5_200);
        let done = complete_dispatch(
            &store,
            &completion(
                "stuck-complete",
                &dispatch.id,
                OrchOutcome::Succeeded,
                Some("ok"),
            ),
            3,
            SafeU64::new(5_300),
        )
        .unwrap();
        assert_eq!(done.result.task.state, OrchTaskState::Completed);
        let stuck = done
            .result
            .stuck
            .clone()
            .expect("stuck emitted in completion tx");
        assert_eq!(stuck.kind, OrchMessageKind::Stuck);
        assert_eq!(stucks(&store, &run_id).len(), 1);
        assert!(
            detect_stuck(&store, &run_id, SafeU64::new(5_400))
                .unwrap()
                .is_none()
        );
        assert_eq!(stucks(&store, &run_id).len(), 1);
    }

    #[test]
    fn retry_receipts_are_idempotent_and_conflict_on_different_payload() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_retry_receipt");
        let task = seed_task(&store, &run_id, "task_rr", OrchTaskState::Dispatched, 1);
        let d1 = seed_dispatch(&store, &run_id, &task.id, "disp_rr_1", Some("wt-1"), 1_000);
        complete_dispatch(
            &store,
            &completion("rr-f1", &d1.id, OrchOutcome::Failed, Some("boom")),
            3,
            SafeU64::new(1_100),
        )
        .unwrap();
        let request = retry_request("rr-retry", &d1.id, Some("wt-x"));
        let first = retry_dispatch(&store, &request, SafeU64::new(1_200)).unwrap();
        assert!(!first.replayed);
        let replay = retry_dispatch(&store, &request, SafeU64::new(1_300)).unwrap();
        assert!(replay.replayed);
        assert_eq!(replay.result, first.result);
        assert_eq!(
            store.list_orch_dispatches(&run_id).unwrap().len(),
            2,
            "replay creates no new dispatch"
        );
        assert_eq!(
            store.get_orch_task(&task.id).unwrap().unwrap().attempt,
            SafeU64::new(2),
            "attempt is bumped only once"
        );
        let receipts = store.list_orch_receipts(&run_id).unwrap();
        let retry_receipts: Vec<_> = receipts
            .iter()
            .filter(|receipt| receipt.method == RETRY_METHOD)
            .collect();
        assert_eq!(retry_receipts.len(), 1);
        assert_eq!(retry_receipts[0].payload_hash.len(), 64);

        let conflict = retry_dispatch(
            &store,
            &retry_request("rr-retry", &d1.id, Some("wt-y")),
            SafeU64::new(1_400),
        )
        .unwrap_err();
        assert_eq!(*conflict.code, ErrorCode::RequestConflict);
        assert_eq!(store.list_orch_dispatches(&run_id).unwrap().len(), 2);

        // Retrying the new (pending) dispatch is a lifecycle conflict.
        let not_failed = retry_dispatch(
            &store,
            &retry_request("rr-retry-2", &first.result.dispatch.id, None),
            SafeU64::new(1_500),
        )
        .unwrap_err();
        assert_eq!(*not_failed.code, ErrorCode::LifecycleConflict);
    }

    #[test]
    fn with_receipt_helper_replays_stored_result_and_rejects_conflicts() {
        assert_eq!(
            receipt_payload_hash(&json!({ "b": 2, "a": 1, "request_id": "x" })),
            receipt_payload_hash(&json!({ "request_id": "y", "a": 1, "b": 2 }))
        );
        assert_eq!(receipt_payload_hash(&json!({ "a": 1 })).len(), 64);
        assert_ne!(
            receipt_payload_hash(&json!({ "a": 1 })),
            receipt_payload_hash(&json!({ "a": 2 }))
        );

        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_helper");
        let calls = Cell::new(0_u32);
        let first = run_in_tx(&store, |tx| {
            with_receipt(
                tx,
                "orch/test",
                "req-1",
                &run_id,
                &json!({ "value": 1 }),
                SafeU64::new(100),
                |_tx| {
                    calls.set(calls.get() + 1);
                    Ok(42_u32)
                },
            )
        })
        .unwrap();
        assert_eq!(
            first,
            ReceiptOutcome {
                result: 42,
                replayed: false
            }
        );
        assert_eq!(calls.get(), 1);
        let second = run_in_tx(&store, |tx| {
            with_receipt(
                tx,
                "orch/test",
                "req-1",
                &run_id,
                &json!({ "value": 1, "request_id": "ignored" }),
                SafeU64::new(200),
                |_tx| {
                    calls.set(calls.get() + 1);
                    Ok(99_u32)
                },
            )
        })
        .unwrap();
        assert_eq!(
            second,
            ReceiptOutcome {
                result: 42,
                replayed: true
            }
        );
        assert_eq!(calls.get(), 1, "replay must not run the closure");

        let conflict = run_in_tx(&store, |tx| {
            with_receipt(
                tx,
                "orch/test",
                "req-1",
                &run_id,
                &json!({ "value": 2 }),
                SafeU64::new(300),
                |_tx| Ok(7_u32),
            )
        })
        .unwrap_err();
        assert_eq!(*conflict.code, ErrorCode::RequestConflict);
        let stored = store
            .get_orch_receipt(&run_id, "orch/test", "req-1")
            .unwrap()
            .unwrap();
        assert_eq!(stored.created_ms, SafeU64::new(100));
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn stuck_marker_column_migrates_pre_ph05_orch_runs() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("scheduler.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE orch_runs (
                    id TEXT PRIMARY KEY,
                    objective TEXT NOT NULL,
                    coordinator_session_id TEXT NOT NULL,
                    created_ms INTEGER NOT NULL,
                    updated_ms INTEGER NOT NULL
                );
                INSERT INTO orch_runs VALUES ('run_old', 'old', 'sess', 1, 1);",
            )
            .unwrap();
        }
        let store = SchedulerStore::open(&path).unwrap();
        let columns: Vec<String> = store
            .with_conn(|conn| {
                let mut stmt = conn.prepare("PRAGMA table_info(orch_runs)")?;
                let names = stmt
                    .query_map([], |row| row.get::<_, String>(1))?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(names)
            })
            .unwrap();
        assert!(columns.iter().any(|column| column == "stuck_reported"));
        assert_eq!(
            store
                .get_orch_run(&OrchRunId::from("run_old"))
                .unwrap()
                .unwrap()
                .objective,
            "old"
        );
    }

    #[test]
    fn escalation_tripped_by_completion_is_delivered_through_run_mailbox() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_mail_escalation");
        let task = seed_task(
            &store,
            &run_id,
            "task_mail_escalation",
            OrchTaskState::Dispatched,
            1,
        );
        let dispatch = seed_dispatch(
            &store,
            &run_id,
            &task.id,
            "disp_mail_escalation",
            None,
            1_000,
        );
        let done = complete_dispatch(
            &store,
            &completion(
                "mail-cb-f1",
                &dispatch.id,
                OrchOutcome::Failed,
                Some("boom"),
            ),
            1,
            SafeU64::new(1_100),
        )
        .unwrap();
        let escalation = done.result.escalation.clone().expect("escalation inserted");
        assert_eq!(escalation.kind, OrchMessageKind::Escalation);
        assert_eq!(escalation.dispatch_id, Some(dispatch.id.clone()));
        assert_eq!(escalation.from, "system");

        let mailbox = run_mailbox(&run_id);
        let batch = receive_batch(&store, &mailbox, None, SafeU64::new(1_200))
            .unwrap()
            .expect("escalation batch");
        assert_eq!(batch.messages.len(), 1);
        assert_eq!(batch.messages[0].id, escalation.id);
        assert_eq!(batch.messages[0].kind, OrchMessageKind::Escalation);
        assert_eq!(batch.messages[0].to, mailbox);
        assert_eq!(batch.messages[0].from, "system");
        // Receiving again returns the same open batch (no duplicate message).
        let again = receive_batch(&store, &mailbox, None, SafeU64::new(1_250))
            .unwrap()
            .expect("same open batch");
        assert_eq!(again.batch_id, batch.batch_id);
        assert_eq!(again.messages.len(), 1);
        assert_eq!(escalations(&store, &run_id).len(), 1);
        // Acknowledging drains the mailbox.
        ack_batch(&store, &mailbox, &batch.batch_id, SafeU64::new(1_300)).unwrap();
        assert!(
            receive_batch(&store, &mailbox, None, SafeU64::new(1_400))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn stuck_message_is_delivered_through_run_mailbox() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_mail_stuck");
        let created = create_orch_tasks(
            &store,
            &run_id,
            &[plan_task("a", &[]), plan_task("b", &["a"])],
            SafeU64::new(3_000),
        )
        .unwrap();
        let [a, _b] = created.as_slice() else {
            panic!("expected 2 tasks");
        };
        transition_task(&store, &a.id, OrchTaskState::Blocked, SafeU64::new(3_100)).unwrap();
        let stuck = detect_stuck(&store, &run_id, SafeU64::new(3_200))
            .unwrap()
            .expect("stuck inserted");
        assert_eq!(stuck.kind, OrchMessageKind::Stuck);
        assert_eq!(stuck.dispatch_id, None);
        assert_eq!(stuck.from, "system");

        let mailbox = run_mailbox(&run_id);
        let batch = receive_batch(&store, &mailbox, None, SafeU64::new(3_300))
            .unwrap()
            .expect("stuck batch");
        assert_eq!(batch.messages.len(), 1);
        assert_eq!(batch.messages[0].id, stuck.id);
        assert_eq!(batch.messages[0].kind, OrchMessageKind::Stuck);
        assert_eq!(batch.messages[0].to, mailbox);
        assert_eq!(batch.messages[0].from, "system");
        // Still stuck: no second message, and no extra pending mail.
        ack_batch(&store, &mailbox, &batch.batch_id, SafeU64::new(3_350)).unwrap();
        assert!(
            detect_stuck(&store, &run_id, SafeU64::new(3_400))
                .unwrap()
                .is_none()
        );
        assert!(
            receive_batch(&store, &mailbox, None, SafeU64::new(3_500))
                .unwrap()
                .is_none()
        );
        assert_eq!(stucks(&store, &run_id).len(), 1);
    }
    #[test]
    fn receipts_are_scoped_by_run_for_the_same_tool_call_id() {
        let (store, _dir) = open_store();
        let r1 = insert_run(&store, "run_a");
        let r2 = insert_run(&store, "run_b");
        let t1 = seed_task(&store, &r1, "task_a", OrchTaskState::Dispatched, 1);
        let t2 = seed_task(&store, &r2, "task_b", OrchTaskState::Dispatched, 1);
        let d1 = seed_dispatch(&store, &r1, &t1.id, "disp_a", None, 3_000);
        let d2 = seed_dispatch(&store, &r2, &t2.id, "disp_b", None, 3_000);
        // Two Runs report done with the same provider tool_call_id.
        let first = complete_dispatch(
            &store,
            &completion("call-0", &d1.id, OrchOutcome::Succeeded, Some("a")),
            3,
            SafeU64::new(4_000),
        )
        .unwrap();
        assert!(!first.replayed);
        let second = complete_dispatch(
            &store,
            &completion("call-0", &d2.id, OrchOutcome::Succeeded, Some("b")),
            3,
            SafeU64::new(4_100),
        )
        .unwrap();
        assert!(
            !second.replayed,
            "same tool_call_id in another Run must be a fresh receipt"
        );
        assert_eq!(second.result.task.state, OrchTaskState::Completed);
        // Replay within the same Run still returns the stored result.
        let replay = complete_dispatch(
            &store,
            &completion("call-0", &d1.id, OrchOutcome::Succeeded, Some("a")),
            3,
            SafeU64::new(4_200),
        )
        .unwrap();
        assert!(replay.replayed);
        assert_eq!(replay.result.dispatch.id, d1.id);
        // Different payload for the same key in the same Run conflicts.
        let conflict = complete_dispatch(
            &store,
            &completion("call-0", &d1.id, OrchOutcome::Failed, Some("x")),
            3,
            SafeU64::new(4_300),
        )
        .unwrap_err();
        assert_eq!(*conflict.code, ErrorCode::RequestConflict);
    }

    #[test]
    fn same_ms_retry_keeps_new_dispatch_as_current_by_rowid() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_same_ms");
        let task = seed_task(
            &store,
            &run_id,
            "task_same_ms",
            OrchTaskState::Dispatched,
            1,
        );
        // Old id sorts AFTER any UUID id, so the old (created_ms, id) ordering
        // would pick it as "current" when the retry shares created_ms.
        let old = seed_dispatch(&store, &run_id, &task.id, "disp_zzzz-old", None, 5_000);
        let failed = complete_dispatch(
            &store,
            &completion("fail-old", &old.id, OrchOutcome::Failed, Some("boom")),
            3,
            SafeU64::new(5_000),
        )
        .unwrap();
        assert_eq!(failed.result.dispatch.state, OrchDispatchState::Failed);
        let retried = retry_dispatch(
            &store,
            &retry_request("retry-same-ms", &old.id, None),
            SafeU64::new(5_000),
        )
        .unwrap();
        let new = &retried.result.dispatch;
        assert_eq!(new.created_ms, SafeU64::new(5_000));
        assert!(new.id.as_str() < old.id.as_str());
        let active = activate(&store, new, 5_050);
        let done = complete_dispatch(
            &store,
            &completion("done-new", &active.id, OrchOutcome::Succeeded, Some("ok")),
            3,
            SafeU64::new(5_100),
        )
        .unwrap();
        assert_eq!(done.result.dispatch.state, OrchDispatchState::Completed);
        assert_eq!(done.result.task.state, OrchTaskState::Completed);
    }

    #[test]
    fn stuck_marker_rearms_when_a_new_ready_task_completes() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_rearm");
        let created = create_orch_tasks(
            &store,
            &run_id,
            &[plan_task("a", &[]), plan_task("b", &["a"])],
            SafeU64::new(1_000),
        )
        .unwrap();
        let a = &created[0];
        transition_task(&store, &a.id, OrchTaskState::Blocked, SafeU64::new(2_000)).unwrap();
        let first = detect_stuck(&store, &run_id, SafeU64::new(2_100))
            .unwrap()
            .expect("first stuck episode");
        // Coordinator adds a new runnable task C; it runs and completes.
        let added = create_orch_tasks(&store, &run_id, &[plan_task("c", &[])], SafeU64::new(3_000))
            .unwrap();
        assert_eq!(added[0].state, OrchTaskState::Ready);
        transition_task(
            &store,
            &added[0].id,
            OrchTaskState::Dispatched,
            SafeU64::new(3_100),
        )
        .unwrap();
        let d = seed_dispatch(&store, &run_id, &added[0].id, "disp_c", None, 3_100);
        let done = complete_dispatch(
            &store,
            &completion("done-c", &d.id, OrchOutcome::Succeeded, Some("ok")),
            3,
            SafeU64::new(3_200),
        )
        .unwrap();
        let second = done
            .result
            .stuck
            .expect("stuck re-emitted after the Run had runnable work again");
        assert_ne!(second.id, first.id);
        assert_eq!(stucks(&store, &run_id).len(), 2);
        // Unblocking A through transition_task re-arms the marker again.
        transition_task(&store, &a.id, OrchTaskState::Ready, SafeU64::new(3_300)).unwrap();
        transition_task(&store, &a.id, OrchTaskState::Blocked, SafeU64::new(3_400)).unwrap();
        assert!(
            detect_stuck(&store, &run_id, SafeU64::new(3_500))
                .unwrap()
                .is_some()
        );
        assert_eq!(stucks(&store, &run_id).len(), 3);
    }
}

#[cfg(test)]
mod abandon_tests {
    use tempfile::tempdir;
    use windagent_protocol::v3::{OrchIsolation, OrchRun, SessionId};

    use super::*;
    use crate::orchestration::commands::{self, WorkerSpec};
    use crate::orchestration::mailbox::{receive_batch, run_mailbox};
    use crate::orchestration::store::{new_orch_run_id, new_orch_task_id};
    use crate::scheduler::store::SchedulerStore;

    fn open_store() -> (SchedulerStore, tempfile::TempDir) {
        let dir = tempdir().unwrap();
        let store = SchedulerStore::open(&dir.path().join("scheduler.sqlite")).unwrap();
        (store, dir)
    }

    fn setup(store: &SchedulerStore, title: &str) -> (OrchRun, OrchTask, OrchDispatch) {
        let run = OrchRun {
            id: new_orch_run_id(),
            objective: "abandon test".to_string(),
            coordinator_session_id: SessionId::from("sess_coord"),
            created_ms: SafeU64::new(1_000),
            updated_ms: SafeU64::new(1_000),
        };
        store.insert_orch_run(&run).unwrap();
        let task = OrchTask {
            id: new_orch_task_id(),
            run_id: run.id.clone(),
            kind: Default::default(),
            parent_id: None,
            title: title.to_string(),
            spec: "spec".to_string(),
            deps: Vec::new(),
            state: OrchTaskState::Ready,
            result: None,
            note: None,
            attempt: SafeU64::new(0),
            created_ms: SafeU64::new(100),
            updated_ms: SafeU64::new(100),
        };
        store.insert_orch_task(&task).unwrap();
        let dispatch = commands::start_dispatch(
            store,
            &task.id,
            WorkerSpec {
                agent: "internal".to_string(),
                model_ref: None,
                effort: None,
                kind: None,
                isolation: OrchIsolation::Shared,
                worktree_id: None,
            },
            1,
            None,
            SafeU64::new(2_000),
        )
        .unwrap();
        (run, task, dispatch)
    }

    fn make_unknown(store: &SchedulerStore, dispatch_id: &OrchDispatchId, state: OrchWorkerState) {
        transition_dispatch(
            store,
            dispatch_id,
            OrchDispatchState::Dispatched,
            SafeU64::new(2_500),
        )
        .unwrap();
        transition_worker(store, dispatch_id, OrchWorkerState::Ready).unwrap();
        if state == OrchWorkerState::StopUnknown {
            transition_worker(store, dispatch_id, OrchWorkerState::Stopping).unwrap();
            transition_worker(store, dispatch_id, OrchWorkerState::StopUnknown).unwrap();
        } else {
            transition_worker(store, dispatch_id, OrchWorkerState::StartUnknown).unwrap();
        }
    }

    fn request(dispatch_id: &OrchDispatchId, request_id: &str) -> AbandonDispatchRequest {
        AbandonDispatchRequest {
            method: "orch/worker.abandon".to_string(),
            request_id: request_id.to_string(),
            dispatch_id: dispatch_id.clone(),
        }
    }

    #[test]
    fn abandon_start_unknown_fences_worker_fails_dispatch_and_sends_status() {
        let (store, _dir) = open_store();
        let (run, task, dispatch) = setup(&store, "Task A");
        make_unknown(&store, &dispatch.id, OrchWorkerState::StartUnknown);
        let outcome =
            abandon_dispatch(&store, &request(&dispatch.id, "r1"), 3, SafeU64::new(3_000)).unwrap();
        assert!(!outcome.replayed);
        assert_eq!(outcome.result.dispatch.state, OrchDispatchState::Failed);
        assert_eq!(outcome.result.dispatch.outcome, Some(OrchOutcome::Failed));
        assert_eq!(
            outcome.result.dispatch.worker.state,
            OrchWorkerState::Abandoned
        );
        assert_eq!(outcome.result.task.state, OrchTaskState::Ready);
        assert!(outcome.result.escalation.is_none());
        assert_eq!(outcome.result.status.kind, OrchMessageKind::Status);
        assert_eq!(outcome.result.status.r#from, "system");
        assert_eq!(
            outcome.result.status.dispatch_id.as_ref(),
            Some(&dispatch.id)
        );
        assert_eq!(outcome.result.status.subject, "worker abandoned");
        assert!(outcome.result.status.body.contains("start_unknown"));
        assert!(
            outcome
                .result
                .status
                .body
                .contains("orch_retry is now allowed")
        );
        let batch = receive_batch(&store, &run_mailbox(&run.id), None, SafeU64::new(3_100))
            .unwrap()
            .expect("status batch");
        assert_eq!(batch.messages.len(), 1);
        assert_eq!(batch.messages[0].kind, OrchMessageKind::Status);
        // Worker/task/dispatch durable rows agree.
        assert_eq!(
            store.get_orch_task(&task.id).unwrap().unwrap().state,
            OrchTaskState::Ready
        );
        assert_eq!(
            store
                .get_orch_dispatch(&dispatch.id)
                .unwrap()
                .unwrap()
                .worker
                .state,
            OrchWorkerState::Abandoned
        );
    }

    #[test]
    fn abandon_stop_unknown_and_receipt_replay_and_conflict() {
        let (store, _dir) = open_store();
        let (_run, _task, dispatch) = setup(&store, "Task B");
        make_unknown(&store, &dispatch.id, OrchWorkerState::StopUnknown);
        let first =
            abandon_dispatch(&store, &request(&dispatch.id, "r1"), 3, SafeU64::new(3_000)).unwrap();
        assert_eq!(first.result.dispatch.state, OrchDispatchState::Failed);
        assert!(first.result.status.body.contains("stop_unknown"));
        // Same request_id + same payload replays without a second mail.
        let replay =
            abandon_dispatch(&store, &request(&dispatch.id, "r1"), 3, SafeU64::new(3_100)).unwrap();
        assert!(replay.replayed);
        assert_eq!(replay.result, first.result);
        let messages = store
            .list_orch_messages(&first.result.dispatch.run_id, false)
            .unwrap();
        assert_eq!(messages.len(), 1, "{messages:?}");
        // Same request_id + different payload conflicts.
        let (_run2, _task2, other) = setup(&store, "Other");
        make_unknown(&store, &other.id, OrchWorkerState::StartUnknown);
        let conflict = abandon_dispatch(&store, &request(&other.id, "r1"), 3, SafeU64::new(3_200));
        // Different run -> its own receipt namespace, so use the same run:
        assert!(conflict.is_ok());
        let same_run_task = OrchTask {
            id: new_orch_task_id(),
            run_id: first.result.dispatch.run_id.clone(),
            kind: Default::default(),
            parent_id: None,
            title: "Task C".to_string(),
            spec: "spec".to_string(),
            deps: Vec::new(),
            state: OrchTaskState::Ready,
            result: None,
            note: None,
            attempt: SafeU64::new(0),
            created_ms: SafeU64::new(100),
            updated_ms: SafeU64::new(100),
        };
        store.insert_orch_task(&same_run_task).unwrap();
        let third = commands::start_dispatch(
            &store,
            &same_run_task.id,
            WorkerSpec {
                agent: "internal".to_string(),
                model_ref: None,
                effort: None,
                kind: None,
                isolation: OrchIsolation::Shared,
                worktree_id: None,
            },
            1,
            None,
            SafeU64::new(3_300),
        )
        .unwrap();
        make_unknown(&store, &third.id, OrchWorkerState::StartUnknown);
        let error = abandon_dispatch(&store, &request(&third.id, "r1"), 3, SafeU64::new(3_400))
            .unwrap_err();
        assert_eq!(error.code(), &ErrorCode::RequestConflict);
    }

    #[test]
    fn abandon_trips_breaker_at_threshold() {
        let (store, _dir) = open_store();
        let (run, _task, dispatch) = setup(&store, "Task breaker");
        make_unknown(&store, &dispatch.id, OrchWorkerState::StartUnknown);
        let outcome =
            abandon_dispatch(&store, &request(&dispatch.id, "r1"), 1, SafeU64::new(3_000)).unwrap();
        assert_eq!(
            outcome.result.dispatch.state,
            OrchDispatchState::CircuitBroken
        );
        assert_eq!(outcome.result.task.state, OrchTaskState::Failed);
        let escalation = outcome.result.escalation.expect("escalation");
        assert_eq!(escalation.kind, OrchMessageKind::Escalation);
        assert_eq!(escalation.r#from, "system");
        let batch = receive_batch(&store, &run_mailbox(&run.id), None, SafeU64::new(3_100))
            .unwrap()
            .expect("batch");
        let kinds: Vec<_> = batch.messages.iter().map(|m| m.kind).collect();
        assert!(kinds.contains(&OrchMessageKind::Escalation), "{kinds:?}");
        assert!(kinds.contains(&OrchMessageKind::Status), "{kinds:?}");
    }

    #[test]
    fn abandon_rejects_pending_terminal_and_live_workers_without_changes() {
        let (store, _dir) = open_store();
        let (_run, _task, pending) = setup(&store, "Pending");
        let error = abandon_dispatch(&store, &request(&pending.id, "r1"), 3, SafeU64::new(3_000))
            .unwrap_err();
        assert_eq!(error.code(), &ErrorCode::LifecycleConflict);
        assert_eq!(
            store.get_orch_dispatch(&pending.id).unwrap().unwrap().state,
            OrchDispatchState::Pending
        );

        let (_run2, _task2, live) = setup(&store, "Live");
        transition_dispatch(
            &store,
            &live.id,
            OrchDispatchState::Dispatched,
            SafeU64::new(2_500),
        )
        .unwrap();
        transition_worker(&store, &live.id, OrchWorkerState::Ready).unwrap();
        let error =
            abandon_dispatch(&store, &request(&live.id, "r1"), 3, SafeU64::new(3_000)).unwrap_err();
        assert_eq!(error.code(), &ErrorCode::LifecycleConflict);
        assert_eq!(
            store
                .get_orch_dispatch(&live.id)
                .unwrap()
                .unwrap()
                .worker
                .state,
            OrchWorkerState::Ready
        );

        let (_run3, _task3, done) = setup(&store, "Done");
        make_unknown(&store, &done.id, OrchWorkerState::StartUnknown);
        abandon_dispatch(&store, &request(&done.id, "r1"), 3, SafeU64::new(3_000)).unwrap();
        let error =
            abandon_dispatch(&store, &request(&done.id, "r2"), 3, SafeU64::new(3_100)).unwrap_err();
        assert_eq!(error.code(), &ErrorCode::StaleDispatch);
        let messages = store.list_orch_messages(&done.run_id, false).unwrap();
        assert_eq!(messages.len(), 1, "no extra mail for rejected abandon");
    }
}
