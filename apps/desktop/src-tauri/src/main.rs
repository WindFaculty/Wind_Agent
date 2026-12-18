#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod logging;
mod probe;
mod profile;
mod rpc_v3;
mod tray;
mod window_state;

use probe::RuntimeProbe;
use profile::ProfilePaths;
use rpc_v3::{RpcErrorDto, RpcV3Host, UpdateHub};
use std::{io, sync::Arc, time::Duration};
use tauri::{Emitter, Manager, RunEvent, State};
use tauri_plugin_dialog::DialogExt;
use windagent_protocol::{
    AppInfo, CancelAck, CancelTaskRequest, ErrorCode, Health, PROTOCOL_VERSION, ProbeStatus,
    Profile, StartTaskRequest, SubmitApprovalRequest, SubmitApprovalResult, TaskHandle,
    v3::{BACKGROUND_SET_ENABLED, SETTINGS_UPDATE},
};

#[tauri::command]
fn get_app_info(profile: State<'_, ProfilePaths>) -> AppInfo {
    AppInfo {
        contract_version: PROTOCOL_VERSION,
        version: env!("CARGO_PKG_VERSION"),
        build: if tauri::is_dev() { "debug" } else { "release" },
        profile: profile.profile,
        bridge: ProbeStatus::Ready,
    }
}

#[tauri::command]
async fn health_check(probe: State<'_, Arc<RuntimeProbe>>) -> Result<Health, ()> {
    Ok(probe.health().await)
}

#[tauri::command]
async fn start_task(
    req: StartTaskRequest,
    probe: State<'_, Arc<RuntimeProbe>>,
) -> Result<TaskHandle, String> {
    req.validate().map_err(|code| code.as_str().to_string())?;
    probe
        .start_task(req)
        .await
        .map_err(|code| code.as_str().to_string())
}

#[tauri::command]
async fn cancel_task(
    req: CancelTaskRequest,
    probe: State<'_, Arc<RuntimeProbe>>,
) -> Result<CancelAck, String> {
    let tid = req.task_id.trim();
    if tid.is_empty() || tid.len() > 128 || req.task_id.contains('\0') {
        return Err(ErrorCode::InvalidResponse.as_str().to_string());
    }
    probe
        .cancel_task(req)
        .await
        .map_err(|code| code.as_str().to_string())
}

#[tauri::command]
async fn submit_approval(
    req: SubmitApprovalRequest,
    probe: State<'_, Arc<RuntimeProbe>>,
) -> Result<SubmitApprovalResult, String> {
    let aid = req.approval_id.trim();
    if aid.is_empty() || aid.len() > 128 || req.approval_id.contains('\0') {
        return Err(ErrorCode::InvalidResponse.as_str().to_string());
    }
    probe
        .submit_approval(req)
        .await
        .map_err(|code| code.as_str().to_string())
}

/// Single allowlisted entry point for protocol v3 calls from the WebView.
#[tauri::command]
async fn rpc_call(
    method: String,
    params: serde_json::Value,
    window: tauri::WebviewWindow,
    host: State<'_, Arc<RpcV3Host>>,
    shell: State<'_, tray::Shell>,
) -> Result<serde_json::Value, RpcErrorDto> {
    // The WebView cannot choose the owner of the credential dialog.
    #[cfg(windows)]
    let parent_hwnd = window
        .hwnd()
        .map(|hwnd| hwnd.0 as usize as u64)
        .unwrap_or(0);
    #[cfg(not(windows))]
    let parent_hwnd = 0u64;
    let result = host.rpc_call(&method, params, parent_hwnd).await;
    if result.is_ok() && matches!(method.as_str(), SETTINGS_UPDATE | BACKGROUND_SET_ENABLED) {
        shell.settings_changed();
    }
    result
}

#[tauri::command]
fn subscribe_updates(
    channel: tauri::ipc::Channel<serde_json::Value>,
    hub: State<'_, Arc<UpdateHub>>,
) -> Result<(), String> {
    hub.subscribe(channel);
    Ok(())
}

/// Native folder picker. The blocking dialog runs off the async runtime; the
/// UI only receives the chosen path, never a dialog-plugin command.
#[tauri::command]
async fn pick_folder(app: tauri::AppHandle) -> Result<Option<String>, String> {
    let folder =
        tauri::async_runtime::spawn_blocking(move || app.dialog().file().blocking_pick_folder())
            .await
            .map_err(|error| error.to_string())?;
    Ok(folder
        .and_then(|path| path.into_path().ok())
        .map(|path| path.to_string_lossy().into_owned()))
}

fn main() {
    let mut context = tauri::generate_context!();
    match profile::profile_root_from_env() {
        Ok(Some(root)) => {
            use tauri::utils::config::{AppDirectoriesOverride, AppDirectoryOverrides};
            // The override also relocates the WebView2 user-data folder, which
            // Tauri otherwise puts under the per-user app local data directory.
            context.config_mut().app.app_directories_override =
                Some(AppDirectoriesOverride::Directories(AppDirectoryOverrides {
                    config: Some(root.join("config")),
                    local_data: Some(root.join("data").join("webview2")),
                    log: Some(root.join("logs")),
                    ..Default::default()
                }));
        }
        Ok(None) => {}
        Err(error) => {
            eprintln!("WindAgent: {error}");
            std::process::exit(2);
        }
    }

    let app = tauri::Builder::default()
        .manage(tray::SecondLaunch::default())
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            tray::on_second_launch(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .on_window_event(|window, event| {
            window_state::on_window_event(window, event);
            tray::on_window_event(window, event);
        })
        .setup(|app| {
            let paths = ProfilePaths::initialize(app.handle())?;
            let window_state_store = window_state::WindowStateStore::new(&paths.config_dir);
            window_state_store.restore_main_window(app.handle());
            app.manage(window_state_store);
            logging::initialize(&paths.log_dir, paths.profile == Profile::Dev)?;
            tracing::info!(
                event = "app_started",
                profile = ?paths.profile,
                app_pid = std::process::id(),
                correlation_id = %uuid::Uuid::new_v4()
            );
            let executable = std::env::current_exe()?
                .parent()
                .ok_or_else(|| io::Error::other("Desktop executable has no parent directory"))?
                .join("windagent-runtime-host.exe");

            let profile_arg = match paths.profile {
                Profile::Dev => "dev",
                Profile::Production => "production",
            };
            let launch_args = match &paths.profile_root {
                Some(root) => vec![
                    "--profile".to_string(),
                    profile_arg.to_string(),
                    "--profile-root".to_string(),
                    root.to_string_lossy().into_owned(),
                ],
                None => vec![
                    "--profile".to_string(),
                    profile_arg.to_string(),
                    "--config-dir".to_string(),
                    paths.config_dir.to_string_lossy().into_owned(),
                    "--data-dir".to_string(),
                    paths.data_dir.to_string_lossy().into_owned(),
                    "--log-dir".to_string(),
                    paths.log_dir.to_string_lossy().into_owned(),
                ],
            };
            let app_handle = app.handle().clone();
            let sink: probe::EventSink = Arc::new(move |event| {
                let _ = app_handle.emit("windagent://runtime-event", &event);
            });
            let probe = Arc::new(RuntimeProbe::new_v2(
                executable.clone(),
                Duration::from_secs(2),
                launch_args.clone(),
                Some(sink),
            ));

            let update_hub = Arc::new(UpdateHub::default());
            let hub_sink = Arc::clone(&update_hub);
            let tray_events = tray::setup(app.handle())?;
            let app_handle = app.handle().clone();
            let notification_sink: rpc_v3::NotificationSink = Arc::new(move |value| {
                app_handle.state::<tray::Shell>().on_notification(&value);
                hub_sink.broadcast(value);
            });
            let v3_host = Arc::new(RpcV3Host::new(executable, launch_args, notification_sink));

            app.manage(paths);
            app.manage(Arc::clone(&probe));
            app.manage(Arc::clone(&update_hub));
            app.manage(Arc::clone(&v3_host));
            tauri::async_runtime::spawn(async move { probe.health().await });
            tray::start(app.handle(), v3_host, tray_events);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_app_info,
            health_check,
            start_task,
            cancel_task,
            submit_approval,
            rpc_call,
            subscribe_updates,
            pick_folder
        ])
        .build(context)
        .expect("WindAgent could not initialize");

    app.run(|handle, event| {
        let shell = handle.state::<tray::Shell>();
        match event {
            RunEvent::ExitRequested { api, .. } if !shell.quitting() => api.prevent_exit(),
            RunEvent::Exit if shell.quitting() => {
                if let Some(store) = handle.try_state::<window_state::WindowStateStore>() {
                    store.flush();
                }
                tauri::async_runtime::block_on(async {
                    shell.stop_worker().await;
                    // GAP-22: the v3 host gets 3 s before its Job is terminated.
                    handle.state::<Arc<RpcV3Host>>().stop().await;
                    handle.state::<Arc<RuntimeProbe>>().stop().await;
                });
            }
            _ => {}
        }
    });
}
