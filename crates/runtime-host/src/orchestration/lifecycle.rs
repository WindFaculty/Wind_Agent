//! Task/Dispatch/Worker state machine and DAG validation for orchestration
//! (DOC-AUTO-005 · DES-ORCH-002, DES-ORCH-003).
//!
//! Every transition runs in one SQLite transaction on the scheduler store's
//! shared connection; completing a task also promotes its dependents inside
//! that same transaction. Illegal edges return an error carrying
//! [`ErrorCode::LifecycleConflict`]; invalid batches (unknown/self/cyclic
//! dependencies, bad keys) return [`ErrorCode::InvalidParams`] without
//! writing anything.

use std::collections::{BTreeSet, HashMap, HashSet};

use rusqlite::{Connection, params};
use windagent_protocol::v3::{
    ErrorCode, OrchDispatch, OrchDispatchId, OrchDispatchState, OrchRunId, OrchTask, OrchTaskId,
    OrchTaskState, OrchWorker, OrchWorkerState, SafeU64,
};

use super::store::{
    bare, fetch_orch_dispatch, fetch_orch_run, fetch_orch_task, fetch_orch_tasks,
    fetch_orch_worker, insert_orch_task_row, new_orch_task_id, to_i64,
};
use crate::scheduler::store::{SchedulerStore, StoreError};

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
    if batch.is_empty() {
        return Err(LifecycleError::invalid_params("task batch is empty"));
    }
    let tx = conn.unchecked_transaction()?;
    if fetch_orch_run(&tx, run_id)?.is_none() {
        return Err(LifecycleError::not_found(format!("run {run_id} not found")));
    }
    let existing = fetch_orch_tasks(&tx, run_id, None)?;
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
        insert_orch_task_row(&tx, &task)?;
        created.push(task);
    }
    tx.commit()?;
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
    let mut updated = current;
    updated.state = to;
    updated.updated_ms = now_ms;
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
    let mut updated = current;
    updated.state = to;
    tx.commit()?;
    Ok(updated)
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
