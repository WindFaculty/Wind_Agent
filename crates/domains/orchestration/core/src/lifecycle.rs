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
use windagent_orchestration_api::{
    OrchDispatch, OrchDispatchState, OrchIsolation, OrchMessage, OrchMessageKind, OrchOutcome,
    OrchTask, OrchTaskState, OrchWorker, OrchWorkerState,
};
use windagent_types::{ChangeSetId, OrchDispatchId, OrchRunId, OrchTaskId, SafeU64};

use super::mailbox::{SendMessage, SendOptions, send_message_tx};
use super::tokens::{self, WorkerToken};
use crate::OrchStore;
pub use crate::error::LifecycleError;
use crate::store::{
    OrchReceipt, bare, fetch_orch_dispatch, fetch_orch_dispatches, fetch_orch_dispatches_for_task,
    fetch_orch_receipt, fetch_orch_run, fetch_orch_task, fetch_orch_tasks, fetch_orch_worker,
    insert_orch_dispatch_row, insert_orch_receipt_row, insert_orch_task_row, new_orch_dispatch_id,
    new_orch_task_id, to_i64, touch_orch_run_row,
};

/// `from` used on host-generated Run messages (escalation, stuck); `system`
/// is reserved for the host and must not be accepted from tool/RPC callers.
const HOST_SENDER: &str = "system";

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
pub enum DependencyOrder {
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
pub fn validate_dependency_graph(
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
    store: &OrchStore,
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
pub fn create_orch_tasks_in_tx(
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
    store: &OrchStore,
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
    store: &OrchStore,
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
    store: &OrchStore,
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
        let now = SafeU64::new(u64::try_from(windagent_clock::now_ms().max(0)).unwrap_or(0));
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

pub fn completion_payload(request: &CompleteDispatchRequest) -> Value {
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
    store: &OrchStore,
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
            super::worker_log::finish_worker_tx(
                tx,
                &completion.dispatch.id,
                &completion.dispatch.run_id,
                &activity,
                &text,
                now_ms,
            )?;
            Ok(completion)
        },
    )?;
    tx.commit()?;
    Ok(outcome)
}

pub fn apply_complete_dispatch(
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
    crate::attention::record_terminal_dispatch_tx(tx, &updated_dispatch, now_ms)?;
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
    store: &OrchStore,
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
    store: &OrchStore,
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
    let parent = crate::store::orch_dispatch_parent(tx, &previous.id)?;
    crate::store::set_orch_dispatch_parent(tx, &next.id, parent.as_ref())?;
    let place =
        crate::store::fetch_orch_worker_meta(tx, &previous.id)?.and_then(|meta| meta.vm_name);
    if let Some(vm_name) = &place {
        crate::store::set_worker_vm(tx, &next.id, vm_name)?;
    }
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
    store: &OrchStore,
    dispatch_id: &OrchDispatchId,
    reason: &str,
    now_ms: SafeU64,
) -> Result<Option<OrchMessage>, LifecycleError> {
    store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let outcome = mark_worker_unknown_tx(&tx, dispatch_id, reason, now_ms);
        if outcome.is_ok() {
            tx.commit()?;
        }
        Ok(outcome)
    })?
}

fn mark_worker_unknown_tx(
    tx: &Transaction<'_>,
    dispatch_id: &OrchDispatchId,
    reason: &str,
    now_ms: SafeU64,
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
    crate::store::set_worker_activity(tx, dispatch_id, text)?;
    super::worker_log::append_worker_log_tx(tx, dispatch_id, &dispatch.run_id, text, now_ms)?;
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
    store: &OrchStore,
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
    let outcome = with_receipt(
        &tx,
        &request.method,
        &request.request_id,
        &dispatch.run_id,
        &payload,
        now_ms,
        |tx| apply_abandon_dispatch(tx, &request.dispatch_id, breaker_threshold, now_ms),
    )?;
    tx.commit()?;
    Ok(outcome)
}

fn apply_abandon_dispatch(
    tx: &Transaction<'_>,
    dispatch_id: &OrchDispatchId,
    breaker_threshold: u32,
    now_ms: SafeU64,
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
    crate::attention::record_terminal_dispatch_tx(tx, &updated_dispatch, now_ms)?;
    super::worker_log::finish_worker_tx(
        tx,
        &updated_dispatch.id,
        &updated_dispatch.run_id,
        "Đã bỏ worker",
        "Bạn bỏ worker không rõ kết quả",
        now_ms,
    )?;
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
    store: &OrchStore,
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
pub fn rearm_stuck_if_runnable(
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
mod tests;

#[cfg(test)]
mod completion_tests;

#[cfg(test)]
mod abandon_tests;
