//! Mission / task / run commands (pre-V1 surface, still real; exercised by
//! `tests/system/p01_desktop_mission.rs` and `p04_desktop_alpha.rs`).

use tauri::State;
use wind_desktop::TaskControl;

use super::AppState;

#[tauri::command]
pub fn list_tasks(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let tasks = core.list_tasks()?;
        Ok(serde_json::to_value(tasks).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn get_task(state: State<AppState>, task_id: String) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let task = core.get_task(&task_id)?;
        Ok(serde_json::to_value(task).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn complete_task(state: State<AppState>, task_id: String) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let task = core.complete_task(&task_id)?;
        Ok(serde_json::to_value(task).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn accept_mission(
    state: State<AppState>,
    goal: String,
    constraints: Option<Vec<String>>,
    acceptance_criteria: Option<Vec<String>>,
    verify_command: Option<String>,
    verify_args: Option<Vec<String>>,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let args: Vec<String> = verify_args.unwrap_or_default();
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let verify = verify_command
            .as_deref()
            .filter(|command| !command.trim().is_empty())
            .map(|command| (command, arg_refs.as_slice()));
        let acceptance = core.accept_mission_with_requirements(
            &goal,
            constraints.as_deref().unwrap_or_default(),
            acceptance_criteria.as_deref().unwrap_or_default(),
            verify,
        )?;
        Ok(serde_json::to_value(acceptance).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn poll_operation(
    state: State<AppState>,
    operation_id: String,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let view = core.poll_operation(&operation_id)?;
        Ok(serde_json::to_value(view).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn cancel_operation(
    state: State<AppState>,
    operation_id: String,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let view = core.cancel_operation(&operation_id)?;
        Ok(serde_json::to_value(view).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn cancel_execution(
    state: State<AppState>,
    operation_id: String,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let view = core.cancel_operation(&operation_id)?;
        Ok(serde_json::to_value(view).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn operation_for_task(
    state: State<AppState>,
    task_id: String,
) -> Result<Option<String>, String> {
    state.with(|core| Ok(core.operation_for_task(&task_id)))
}

#[tauri::command]
pub fn open_run(state: State<AppState>, task_id: String) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let poll = core.open_run(&task_id)?;
        Ok(serde_json::to_value(poll).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn poll_run(state: State<AppState>, task_id: String) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let poll = core.poll_run(&task_id)?;
        Ok(serde_json::to_value(poll).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn run_snapshot(state: State<AppState>, task_id: String) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let poll = core.open_run(&task_id)?;
        Ok(serde_json::to_value(poll).unwrap_or(serde_json::Value::Null))
    })
}

/// The renderer-facing shape of one control outcome, shared by `apply_control`
/// and the task-less `emergency_stop`.
pub(crate) fn control_json(outcome: wind_desktop::ControlOutcome) -> serde_json::Value {
    match outcome {
        wind_desktop::ControlOutcome::Task(task) => serde_json::json!({
            "kind": "task",
            "state": task.state,
            "session_state": task.session_state,
        }),
        wind_desktop::ControlOutcome::EmergencyStop {
            already_stopped,
            revoked_approvals,
        } => serde_json::json!({
            "kind": "emergency_stop",
            "already_stopped": already_stopped,
            "revoked_approvals": revoked_approvals,
        }),
    }
}

#[tauri::command]
pub fn apply_control(
    state: State<AppState>,
    task_id: String,
    control: String,
) -> Result<serde_json::Value, String> {
    let control = match control.as_str() {
        "pause" => TaskControl::Pause,
        "resume" => TaskControl::Resume,
        "cancel" => TaskControl::Cancel,
        "emergency_stop" => TaskControl::EmergencyStop,
        other => return Err(format!("unknown control: {other}")),
    };
    state.with(|core| Ok(control_json(core.apply_control(&task_id, control)?)))
}

/// Stop everything without naming a task: the run may not be open in this app
/// instance, and an operator stop must never depend on which run is selected.
#[tauri::command]
pub fn emergency_stop(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| Ok(control_json(core.emergency_stop()?)))
}
