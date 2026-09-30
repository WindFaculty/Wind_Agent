//! Delegation control handlers (WA04).
//!
//! Thin protocol adapters over the composition root's
//! [`crate::DelegationService`](crate::composition::DelegationService), in the
//! same shape as `integration.rs`: validate the payload, call the production
//! path, render the outcome. They never own a scheduler, a lease or a worker.
//!
//! `delegation_submit` is what makes sub-agent delegation reachable over the
//! pipe rather than from a Rust caller holding an `Arc<WindRuntime>`. It is
//! mutating and therefore idempotency-keyed, exactly like `mission_submit`: a
//! replay returns the first outcome, and a second plan for a live session is
//! refused rather than replacing the runtimes of workers that are mid-turn.

use serde_json::{json, Value};
use std::sync::Arc;

use crate::control::contract::{error, malformed};
use crate::facade::DelegatedTask;
use crate::WindRuntime;
use wind_agent::budget::BudgetAmount;
use wind_agent::WorkerRole;
use wind_kernel::{ErrorCode, RuntimeError, TaskId};
use wind_protocol::control::ControlRequest;

/// `delegation_submit`: open a plan for a session and start draining it.
///
/// `runtime` is the `Arc` the control plane already holds, not a borrow: opening
/// a delegation runtime needs an `Arc<WindRuntime>` because a sub-agent turn is
/// a real coding turn against this composition root, and the facade deliberately
/// does not hold a strong reference to its own owner.
pub(crate) fn submit(
    runtime: &Arc<WindRuntime>,
    default_workspace: &std::path::Path,
    request: &ControlRequest,
) -> Result<Value, RuntimeError> {
    let session_id = crate::control::contract::task_id(request)?;
    // The host's own workspace is the default, exactly as `mission_submit` and
    // `task_create` do: a sub-agent turn runs a real coding turn in a real
    // workspace, and the host's is the one that exists.
    let workspace_root = request
        .payload
        .get("workspace_root")
        .and_then(Value::as_str)
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| default_workspace.to_path_buf());
    let max_workers = request
        .payload
        .get("max_workers")
        .and_then(Value::as_u64)
        .unwrap_or(2)
        .clamp(1, 32) as usize;
    let tasks = request
        .payload
        .get("tasks")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            error(
                request,
                ErrorCode::InvalidCommand,
                "delegation_submit requires a `tasks` array",
            )
        })?;
    let tasks = tasks
        .iter()
        .map(|task| parse_task(task, request))
        .collect::<Result<Vec<_>, _>>()?;

    let outcome = runtime
        .agents
        .delegate(runtime, &session_id, &workspace_root, tasks, max_workers)
        .map_err(|app| map_app(request, app))?;
    Ok(json!({
        "session_id": outcome.session_id.as_str(),
        "epoch": outcome.epoch,
        "tasks": outcome.tasks.iter().map(|task| task.as_str()).collect::<Vec<_>>(),
        "dispatched": outcome
            .dispatched
            .iter()
            .map(|task| task.as_str())
            .collect::<Vec<_>>(),
        "queued": outcome.queued,
        "refused": outcome
            .refused
            .iter()
            .map(|(task, reason)| json!({"task_id": task.as_str(), "reason": reason}))
            .collect::<Vec<_>>(),
    }))
}

/// Start the sub-agent driver loop for this process.
///
/// Called once, from `RuntimeControl::new`, next to the control-execution drain
/// and for the same reason: a sub-agent turn outlives the IPC request that
/// created it, so the work cannot belong to the request. The loop is idle until a
/// `delegate` call registers a plan.
///
/// **Startup recovery has already run.** `DelegationService::open` did it inside
/// `WindRuntime::open`, and no `DelegationRuntime` can exist before that returns —
/// so every leased task was requeued before the first tick, and nothing live can
/// be fenced by it. That ordering is the whole reason recovery lives in the
/// service constructor rather than here.
///
/// A spawn failure is never swallowed: the runtime goes DEGRADED with the reason,
/// which is the difference between "delegation is unavailable" and "delegation
/// silently does nothing".
pub(crate) fn start_driver(runtime: &Arc<WindRuntime>) {
    if let Err(error) = runtime.core.delegation.start_driver_loop() {
        runtime.mark_degraded(format!(
            "the delegation driver loop could not start: {error}"
        ));
        tracing::error!(
            component = "wind-control",
            event = "delegation.driver_spawn_failed",
            error = %error,
            "delegation plans cannot be pumped in this process"
        );
    }
}

/// `delegation_get`: the delegation view for a session.
///
/// The live view when this process owns a runtime for the session, and the
/// DURABLE one otherwise. That second case is the point: after a restart there
/// is no in-memory scheduler left, and "what survived" is the only question a
/// client can still ask. `?durable=true` forces the durable read even while a
/// runtime is live, so a test can compare the two.
pub(crate) fn get(runtime: &WindRuntime, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let session_id = crate::control::contract::task_id(request)?;
    let durable = request
        .payload
        .get("durable")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !durable {
        if let Some(view) = runtime
            .agents
            .delegation_view(&session_id)
            .map_err(|app| map_app(request, app))?
        {
            return Ok(view.to_json());
        }
    }
    let state = runtime
        .agents
        .delegation_durable_state(&session_id)
        .map_err(|app| map_app(request, app))?;
    if state.tasks.is_empty() {
        return Err(error(
            request,
            ErrorCode::NotFound,
            &format!("session {session_id} has no durable delegation rows"),
        ));
    }
    Ok(state.to_json())
}

/// `delegation_cancel`: request cancellation of a worker tree. Signals; it does
/// not transition. A task with a live worker stays non-terminal until that
/// worker flushes its own record.
pub(crate) fn cancel(
    runtime: &WindRuntime,
    request: &ControlRequest,
) -> Result<Value, RuntimeError> {
    let session_id = crate::control::contract::task_id(request)?;
    let root: TaskId = request
        .payload
        .get("root_task_id")
        .and_then(Value::as_str)
        .and_then(|raw| TaskId::new(raw).ok())
        .ok_or_else(|| {
            malformed(
                request,
                "delegation_cancel requires a `root_task_id` that is a valid task id",
            )
        })?;
    let requested = runtime
        .agents
        .cancel_delegation(&session_id, &root)
        .map_err(|app| map_app(request, app))?;
    Ok(json!({
        "root_task_id": root.as_str(),
        "requested": requested.iter().map(|task| task.as_str()).collect::<Vec<_>>(),
        "signalled": true,
    }))
}

/// One `tasks[]` entry. Every field a child needs is named, and every refusal is
/// a typed `INVALID_COMMAND` rather than a silently defaulted task.
fn parse_task(raw: &Value, request: &ControlRequest) -> Result<DelegatedTask, RuntimeError> {
    let task_id = task_field(raw, "task_id", request)?;
    let role = raw
        .get("role")
        .and_then(Value::as_str)
        .and_then(WorkerRole::parse)
        .unwrap_or(WorkerRole::Implementer);
    let goal = raw
        .get("goal")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|goal| !goal.is_empty())
        .ok_or_else(|| {
            error(
                request,
                ErrorCode::InvalidCommand,
                format!("delegated task {task_id} needs a non-empty goal"),
            )
        })?
        .to_string();
    let parent = raw
        .get("parent")
        .and_then(Value::as_str)
        .and_then(|value| TaskId::new(value).ok());
    // A malformed amount is refused, NOT defaulted: a silent `ZERO` reservation
    // for a child comes back as "a parent that reserves nothing cannot bound a
    // spawn loop", which names the wrong problem entirely.
    let budget = match raw.get("budget") {
        Some(value) => amount(value, &task_id, "budget", request)?,
        None => BudgetAmount::new(8, 16, 600_000),
    };
    let reservation = match raw.get("reservation") {
        Some(value) => amount(value, &task_id, "reservation", request)?,
        None => BudgetAmount::ZERO,
    };
    let mut task = DelegatedTask::root(task_id.clone(), role, goal).budgeted(budget, reservation);
    if let Some(parent) = parent {
        task = task.child_of(parent);
    }
    if let Some((executable, args)) = raw.get("verify").and_then(parse_verify) {
        task = task.verified(executable, args);
    }
    Ok(task)
}

fn task_field(raw: &Value, field: &str, request: &ControlRequest) -> Result<TaskId, RuntimeError> {
    raw.get(field)
        .and_then(Value::as_str)
        .and_then(|value| TaskId::new(value).ok())
        .ok_or_else(|| {
            error(
                request,
                ErrorCode::InvalidCommand,
                format!("a delegated task needs a `{field}` that is a valid task id"),
            )
        })
}

/// A `BudgetAmount` the caller said out loud, or a typed refusal naming the
/// field and the value.
///
/// The wire shape is `BudgetAmount`'s own (`model_calls`, `tool_calls`,
/// `wall_ms`, `deny_unknown_fields`), so a typo is a rejection here rather than
/// a silent zero that surfaces much later as a budget refusal.
fn amount(
    raw: &Value,
    task_id: &TaskId,
    field: &str,
    request: &ControlRequest,
) -> Result<BudgetAmount, RuntimeError> {
    serde_json::from_value(raw.clone()).map_err(|parse| {
        error(
            request,
            ErrorCode::InvalidCommand,
            format!("delegated task {task_id} has an unreadable {field}: {parse}"),
        )
    })
}

fn parse_verify(raw: &Value) -> Option<(String, Vec<String>)> {
    let executable = raw.get("command")?.as_str()?.to_string();
    let args = raw
        .get("args")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Some((executable, args))
}

fn map_app(request: &ControlRequest, error: crate::AppError) -> RuntimeError {
    crate::control::handler::request_support::map_app(request, error)
}
