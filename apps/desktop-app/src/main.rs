//! `wind-desktop-app` — Tauri v2 shell for the WindAgent desktop.
//!
//! Every command is a thin wrapper over [`wind_desktop_app::AppCore`]: the
//! renderer gets typed JSON views, never a database handle, a scheduler or a
//! provider key.
//!
//! Command modules live under `src/commands/` (one per feature, see
//! `docs/desktop/OWNERSHIP.md`); this file owns the single registry. The V1
//! commands are stubs until their backend branches land — the renderer runs on
//! the mock transport meanwhile.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;

use std::sync::Mutex;

use commands::*;
use wind_desktop_app::AppCore;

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

fn main() {
    let channel = parse_channel();
    let core = AppCore::open(&channel, None).expect("open the WindAgent desktop core");
    tauri::Builder::default()
        .manage(AppState {
            core: Mutex::new(core),
        })
        .invoke_handler(tauri::generate_handler![
            // app
            app_status,
            settings_snapshot,
            diagnostic_export,
            integration_status,
            grants,
            decide_grant,
            // onboarding / host
            onboarding,
            set_workspace,
            set_budget,
            set_model,
            set_recording_profile,
            set_privacy_mode,
            save_credential,
            delete_credential,
            write_provider_profile,
            probe_dependencies,
            start_host,
            stop_host,
            // mission / task / run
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
            // router (pre-V1 real surface)
            router_snapshot,
            router_usage,
            router_save_provider,
            router_remove_provider,
            router_select_provider,
            router_probe,
            router_save_credential,
            router_delete_credential,
            // router (V1)
            router_dashboard_get,
            router_providers_list,
            router_provider_get,
            router_models_list,
            router_credentials_list,
            router_requests_list,
            router_request_get,
            router_health_get,
            router_provider_save,
            router_provider_remove,
            router_provider_select,
            router_provider_probe,
            router_credential_save,
            router_credential_delete,
            // agent (V1)
            agent_sessions_list,
            agent_session_create,
            agent_session_get,
            agent_session_delete,
            agent_messages_list,
            agent_message_send,
            agent_turn_cancel,
            agent_subagents_list,
            agent_subagent_get,
            agent_todos_list,
            agent_tools_list,
            agent_logs_list,
            agent_usage_get,
            agent_events_poll,
            // assets (V1)
            assets_list,
            assets_get,
            assets_import,
            assets_update,
            assets_delete,
            assets_usage_get,
            assets_versions_list,
            // film (V1)
            film_projects_list,
            film_project_create,
            film_project_get,
            film_pipeline_get,
            film_pipeline_update,
            film_stage_get,
            film_story_get,
            film_story_save,
            film_script_get,
            film_script_save,
            film_storyboard_list,
            film_characters_list,
            film_scenes_list,
            film_shots_list,
            film_shooting_get,
            film_shooting_render,
            film_edit_get,
            film_edit_submit,
            film_review_get,
            film_artifacts_list,
            film_artifact_attach,
            // recording (V1, desktop/10-film-recording)
            recording_start,
            recording_pause,
            recording_resume,
            recording_stop,
            recording_status,
            recording_export,
            // projects (V1)
            projects_outputs_list,
            projects_output_get,
            projects_open_folder,
            projects_export,
            // local decision (V1)
            decision_status_get,
            decision_records_list,
            decision_logs_list,
            decision_metrics_get,
            decision_runtime_get,
            decision_runtime_load,
            decision_runtime_unload,
            decision_benchmarks_list,
            // settings (V1)
            settings_catalog_get,
            settings_value_set,
            settings_reset_section,
            settings_storage_get,
            settings_updates_get,
            settings_about_get
        ])
        .run(tauri::generate_context!())
        .expect("error while running the WindAgent desktop shell");
}
