//! `wind-desktop-app` — Tauri v2 shell for the WindAgent desktop alpha.
//!
//! Every command is a thin wrapper over [`wind_desktop_app::AppCore`]: the
//! renderer gets typed JSON views, never a database handle, a scheduler or a
//! provider key.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::Mutex;

use tauri::State;
use wind_desktop::{PrivacyMode, TaskControl};
use wind_desktop_app::{AppCore, AppError, ProviderSettings};

struct AppState {
    core: Mutex<AppCore>,
}

impl AppState {
    fn with<T>(&self, f: impl FnOnce(&mut AppCore) -> Result<T, AppError>) -> Result<T, String> {
        let mut guard = self
            .core
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f(&mut guard).map_err(|error| error.to_string())
    }
}

fn parse_channel() -> String {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--channel" {
            if let Some(value) = args.next() {
                return value;
            }
        }
    }
    "stable".to_string()
}

#[tauri::command]
fn app_status(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        Ok(serde_json::json!({
            "channel": core.channel().as_str(),
            "badge": core.badge(),
            "version": wind_desktop_app::APP_VERSION,
            "build_digest": core.build_digest(),
            "pipe": core.pipe_name(),
            "data_dir": core.app_data_dir().display().to_string(),
            "workspace_root": core.settings().workspace_root,
            "budget_usd": core.settings().budget_usd,
            "model": core.settings().model,
            "recording_profile": core.settings().recording_profile,
            "config_revision": core.config_revision(),
        }))
    })
}

#[tauri::command]
fn onboarding(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let snapshot = core.onboarding()?;
        Ok(serde_json::to_value(snapshot).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
fn set_workspace(state: State<AppState>, path: String) -> Result<serde_json::Value, String> {
    state.with(|core| {
        core.set_workspace(&path)?;
        Ok(serde_json::to_value(core.onboarding()?).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
fn set_budget(state: State<AppState>, budget_usd: f64) -> Result<serde_json::Value, String> {
    state.with(|core| {
        core.set_budget(budget_usd)?;
        Ok(serde_json::to_value(core.onboarding()?).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
fn set_model(state: State<AppState>, model: String) -> Result<serde_json::Value, String> {
    state.with(|core| {
        core.set_model(&model)?;
        Ok(serde_json::to_value(core.onboarding()?).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
fn start_host(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let status = core.ensure_host()?;
        Ok(serde_json::to_value(status).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
fn stop_host(state: State<AppState>) -> Result<bool, String> {
    state.with(AppCore::stop_host)
}

#[tauri::command]
fn save_credential(state: State<AppState>, secret: String) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let status = core.configure_credential(&secret)?;
        Ok(serde_json::to_value(status).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
fn delete_credential(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let status = core.delete_credential()?;
        Ok(serde_json::to_value(status).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
fn set_privacy_mode(
    state: State<AppState>,
    privacy_mode: PrivacyMode,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        core.set_privacy_mode(privacy_mode)?;
        Ok(serde_json::json!({
            "privacy_mode": core.settings().privacy_mode.as_str(),
        }))
    })
}

#[tauri::command]
fn write_provider_profile(state: State<AppState>, force: Option<bool>) -> Result<String, String> {
    state.with(|core| {
        let path = core.write_provider_profile(force.unwrap_or(false))?;
        Ok(path.display().to_string())
    })
}

#[tauri::command]
fn probe_dependencies(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let report = core.probe_dependencies()?;
        Ok(serde_json::to_value(report).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
fn list_tasks(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let tasks = core.list_tasks()?;
        Ok(serde_json::to_value(tasks).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
fn get_task(state: State<AppState>, task_id: String) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let task = core.get_task(&task_id)?;
        Ok(serde_json::to_value(task).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
fn complete_task(state: State<AppState>, task_id: String) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let task = core.complete_task(&task_id)?;
        Ok(serde_json::to_value(task).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
fn accept_mission(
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
fn poll_operation(
    state: State<AppState>,
    operation_id: String,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let view = core.poll_operation(&operation_id)?;
        Ok(serde_json::to_value(view).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
fn cancel_operation(
    state: State<AppState>,
    operation_id: String,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let view = core.cancel_operation(&operation_id)?;
        Ok(serde_json::to_value(view).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
fn cancel_execution(
    state: State<AppState>,
    operation_id: String,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let view = core.cancel_operation(&operation_id)?;
        Ok(serde_json::to_value(view).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
fn operation_for_task(state: State<AppState>, task_id: String) -> Result<Option<String>, String> {
    state.with(|core| Ok(core.operation_for_task(&task_id)))
}

#[tauri::command]
fn open_run(state: State<AppState>, task_id: String) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let poll = core.open_run(&task_id)?;
        Ok(serde_json::to_value(poll).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
fn poll_run(state: State<AppState>, task_id: String) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let poll = core.poll_run(&task_id)?;
        Ok(serde_json::to_value(poll).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
fn run_snapshot(state: State<AppState>, task_id: String) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let poll = core.open_run(&task_id)?;
        Ok(serde_json::to_value(poll).unwrap_or(serde_json::Value::Null))
    })
}

/// The renderer-facing shape of one control outcome, shared by `apply_control`
/// and the task-less `emergency_stop`.
fn control_json(outcome: wind_desktop::ControlOutcome) -> serde_json::Value {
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
fn apply_control(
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
fn emergency_stop(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| Ok(control_json(core.emergency_stop()?)))
}

#[tauri::command]
fn integration_status(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let view = core.integration_status();
        Ok(serde_json::to_value(view).unwrap_or(serde_json::Value::Null))
    })
}

/// The host's approval queue. `available: false` means the queue could not be
/// read — the renderer must not present that as "nothing to approve".
#[tauri::command]
fn grants(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let view = core.grants();
        Ok(serde_json::to_value(view).unwrap_or(serde_json::Value::Null))
    })
}

/// The recording profile the renderer selects during onboarding. The core
/// rejects a value outside `RecordingProfileChoice::as_str`, so the renderer
/// never stores a profile the host cannot honour.
#[tauri::command]
fn set_recording_profile(
    state: State<AppState>,
    profile: String,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        core.set_recording_profile(&profile)?;
        Ok(serde_json::json!({
            "recording_profile": core.settings().recording_profile,
        }))
    })
}

#[tauri::command]
fn settings_snapshot(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let snapshot = core.settings_snapshot()?;
        Ok(serde_json::to_value(snapshot).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
fn diagnostic_export(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let bundle = core.diagnostic_export()?;
        Ok(serde_json::to_value(bundle).unwrap_or(serde_json::Value::Null))
    })
}

// -- Router tab -------------------------------------------------------------
//
// The Router tab is one screen, so it is fed by one read command and driven by
// four narrow writes. A renderer that issued a command per card would turn one
// paint into a dozen pipe round trips, and `AppState` serialises them anyway.

/// Everything the Router tab renders: provider cards, metrics and sessions.
#[tauri::command]
fn router_snapshot(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let snapshot = core.router_snapshot()?;
        Ok(serde_json::to_value(snapshot).unwrap_or(serde_json::Value::Null))
    })
}

/// Durable token and cost totals, optionally scoped to one session.
///
/// Split out from `router_snapshot` for the Agent tab's cost card. The snapshot
/// also builds provider cards and a session list, so reading two numbers through
/// it would cost a `task_list` round trip per paint.
///
/// `task_id` is the canonical session id and is optional: absent means every
/// session, which is the same rule the control method uses
/// (`runtime/wind-runtime/src/control/usage.rs:36-42`).
#[tauri::command]
fn router_usage(
    state: State<AppState>,
    task_id: Option<String>,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let usage = core.router_usage(task_id.as_deref());
        Ok(serde_json::to_value(usage).unwrap_or(serde_json::Value::Null))
    })
}

/// Persist one provider's settings and re-point the workspace profile at it.
#[tauri::command]
fn router_save_provider(
    state: State<AppState>,
    settings: ProviderSettings,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        core.router_save_provider(settings)?;
        let snapshot = core.router_snapshot()?;
        Ok(serde_json::to_value(snapshot).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
fn router_remove_provider(
    state: State<AppState>,
    provider: String,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        core.router_remove_provider(&provider)?;
        let snapshot = core.router_snapshot()?;
        Ok(serde_json::to_value(snapshot).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
fn router_select_provider(
    state: State<AppState>,
    provider: String,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        core.router_select_provider(&provider)?;
        let snapshot = core.router_snapshot()?;
        Ok(serde_json::to_value(snapshot).unwrap_or(serde_json::Value::Null))
    })
}

/// Time a TCP connect to a provider endpoint. Not an API round trip; the note
/// says so and the UI shows it verbatim.
#[tauri::command]
fn router_probe(state: State<AppState>, endpoint: String) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let probe = core.router_probe(&endpoint);
        Ok(serde_json::to_value(probe).unwrap_or(serde_json::Value::Null))
    })
}

/// Store a credential for one named provider, rather than the single
/// `CREDENTIAL_PROVIDER` that onboarding pins.
#[tauri::command]
fn router_save_credential(
    state: State<AppState>,
    provider: String,
    secret: String,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let status = core.save_provider_credential(&provider, &secret)?;
        Ok(serde_json::to_value(status).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
fn router_delete_credential(
    state: State<AppState>,
    provider: String,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let status = core.delete_provider_credential(&provider)?;
        Ok(serde_json::to_value(status).unwrap_or(serde_json::Value::Null))
    })
}

fn main() {
    let channel = parse_channel();
    let core = AppCore::open(&channel, None).expect("open the WindAgent desktop core");
    tauri::Builder::default()
        .manage(AppState {
            core: Mutex::new(core),
        })
        .invoke_handler(tauri::generate_handler![
            app_status,
            onboarding,
            set_workspace,
            set_budget,
            set_model,
            set_recording_profile,
            start_host,
            stop_host,
            save_credential,
            delete_credential,
            set_privacy_mode,
            write_provider_profile,
            probe_dependencies,
            list_tasks,
            get_task,
            complete_task,
            accept_mission,
            poll_operation,
            cancel_operation,
            cancel_execution,
            operation_for_task,
            open_run,
            poll_run,
            run_snapshot,
            apply_control,
            emergency_stop,
            settings_snapshot,
            integration_status,
            grants,
            diagnostic_export,
            router_snapshot,
            router_usage,
            router_save_provider,
            router_remove_provider,
            router_select_provider,
            router_probe,
            router_save_credential,
            router_delete_credential
        ])
        .run(tauri::generate_context!())
        .expect("error while running the WindAgent desktop shell");
}
