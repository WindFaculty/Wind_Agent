use std::{
    collections::HashSet,
    ffi::OsStr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tauri::{
    AppHandle, Emitter, Manager, Window, WindowEvent,
    async_runtime::{self, JoinHandle},
    menu::{Menu, MenuItem},
    tray::{TrayIcon, TrayIconBuilder},
};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use windagent_protocol::v3::{
    APPROVALS_CHANGED, BACKGROUND_SET_ENABLED, BackgroundSetEnabledParams,
    BackgroundSetEnabledResult, HostSettings, MANAGER_SUMMARY, ManagerSummaryResult, ORCH_UPDATE,
    OrchChange, OrchGateState, OrchMessageKind, OrchUpdateNotification, RUNS_CHANGED, RunState,
    RunsChangedNotification, SCHEDULE_LIST, SETTINGS_GET, ScheduleListResult, SettingsGetResult,
    TraySettings,
};

use crate::{profile::ProfilePaths, rpc_v3::RpcV3Host};

const AUTOSTART_ARG: &str = "--autostart";
const OPEN: &str = "tray-open";
const PAUSE: &str = "tray-pause";
const QUIT: &str = "tray-quit";
const DESTINATION: &str = "destination";
const OPEN_MANAGER_EVENT: &str = "windagent://open-manager";

pub enum Event {
    SettingsChanged,
    RunChanged(RunsChangedNotification),
    ApprovalsChanged,
    OrchUpdate(Box<OrchUpdateNotification>),
    SetBackground(bool),
    Quit,
}

pub struct Shell {
    events: UnboundedSender<Event>,
    close_to_tray: AtomicBool,
    background_enabled: AtomicBool,
    confirming_quit: AtomicBool,
    quitting: AtomicBool,
    toggle: MenuItem<tauri::Wry>,
    icon: TrayIcon<tauri::Wry>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Default)]
pub struct SecondLaunch(AtomicBool);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ManagerDestination {
    Manager,
    Approvals,
    Attention,
}

#[derive(Debug, PartialEq, Eq)]
struct Notification {
    title: String,
    body: String,
    destination: ManagerDestination,
}

#[derive(Debug, PartialEq, Eq)]
enum WindowClose {
    Hide,
    Minimize,
    Allow,
}

fn close_action(close_to_tray: bool, quitting: bool) -> WindowClose {
    match (close_to_tray, quitting) {
        (_, true) => WindowClose::Allow,
        (true, false) => WindowClose::Hide,
        (false, false) => WindowClose::Minimize,
    }
}

fn autostart_requested(args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> bool {
    args.into_iter()
        .take_while(|arg| arg.as_ref() != "--")
        .any(|arg| arg.as_ref() == AUTOSTART_ARG)
}

fn show_on_start(autostart_launch: bool, autostart_enabled: bool, second_launch: bool) -> bool {
    second_launch || !(autostart_launch && autostart_enabled)
}

#[cfg(windows)]
fn autostart_command(
    enabled: bool,
    executable: impl FnOnce() -> std::io::Result<std::path::PathBuf>,
) -> std::io::Result<Option<String>> {
    if !enabled {
        return Ok(None);
    }
    let exe = executable()?;
    let exe = exe
        .to_str()
        .ok_or_else(|| std::io::Error::other("Invalid executable path"))?;
    Ok(Some(format!("\"{exe}\" {AUTOSTART_ARG}")))
}

#[cfg(windows)]
fn sync_autostart(identifier: &str, enabled: bool) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    use windows_registry::CURRENT_USER;

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    if let Some(command) = autostart_command(enabled, std::env::current_exe)? {
        let key = CURRENT_USER.create(RUN).map_err(Error::from)?;
        if key.get_string(identifier).as_deref().ok() != Some(command.as_str()) {
            key.set_string(identifier, command).map_err(Error::from)?;
        }
        return Ok(());
    }

    match CURRENT_USER
        .options()
        .write()
        .open(RUN)
        .and_then(|key| key.remove_value(identifier))
        .map_err(Error::from)
    {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn background_request(enabled: bool) -> (&'static str, Value) {
    (
        BACKGROUND_SET_ENABLED,
        json!(BackgroundSetEnabledParams { enabled }),
    )
}

fn background_label(enabled: bool) -> &'static str {
    if enabled {
        "Tạm dừng lịch"
    } else {
        "Tiếp tục lịch"
    }
}

fn count(summary: &ManagerSummaryResult, state: RunState) -> u64 {
    summary.counts_by_state.get(&state).map_or(0, |n| n.get())
}

fn tooltip(running: u64, approvals: u64) -> String {
    format!("WindAgent · {running} đang chạy · {approvals} cần duyệt")
}

fn quit_confirmation(running: Option<u64>) -> Option<String> {
    match running {
        Some(0) => None,
        Some(n) => Some(format!(
            "Thoát hẳn sẽ dừng {n} lượt đang chạy. Bạn muốn thoát?"
        )),
        None => Some("Chưa xác định được số lượt đang chạy. Bạn muốn thoát hẳn?".into()),
    }
}

fn notification_status(state: RunState, settings: &TraySettings) -> Option<&'static str> {
    match state {
        RunState::NeedsApproval if settings.notify_needs_approval => Some("Cần duyệt"),
        RunState::Failed if settings.notify_failed => Some("Lỗi"),
        RunState::Done if settings.notify_done => Some("Đã xong"),
        _ => None,
    }
}

fn notification_payload(
    run: &RunsChangedNotification,
    schedules: &ScheduleListResult,
    settings: &TraySettings,
    pending: Option<u64>,
) -> Option<Notification> {
    let status = notification_status(run.state, settings)?;
    let title = schedules
        .schedules
        .iter()
        .find(|schedule| schedule.id.as_ref() == Some(&run.schedule_id))
        .map_or_else(|| "WindAgent".to_owned(), |schedule| schedule.name.clone());
    let (body, destination) = if run.state == RunState::NeedsApproval {
        let body = match pending.filter(|n| *n > 0) {
            Some(n) => format!("{status} · {n} mục chờ duyệt"),
            None => status.to_owned(),
        };
        (body, ManagerDestination::Approvals)
    } else {
        (status.to_owned(), ManagerDestination::Manager)
    };
    Some(Notification {
        title,
        body,
        destination,
    })
}

fn notification_destination(action: &str, extra: Option<&Value>) -> Option<ManagerDestination> {
    if action != "tap" {
        return None;
    }
    serde_json::from_value(extra?.clone()).ok()
}

/// Maps an `orch/update` notification to a desktop alert for new "Cần bạn"
/// items. The payload is fixed and safe: it never includes message bodies,
/// approval details, gate questions or run objectives. Gate alerts are
/// de-duplicated by gate id until the gate leaves `pending`.
fn attention_notification(
    update: &OrchUpdateNotification,
    settings: &TraySettings,
    seen_gates: &mut HashSet<String>,
) -> Option<Notification> {
    if !settings.notify_needs_approval {
        return None;
    }
    let body = match &update.change {
        OrchChange::MessageAdded { message } => match message.kind {
            OrchMessageKind::Question if message.r#from.starts_with("agent:") => {
                "Câu hỏi mới từ worker"
            }
            OrchMessageKind::Approval if message.r#from == "system" => {
                "Yêu cầu duyệt quyền của worker"
            }
            OrchMessageKind::Stuck if message.r#from == "system" => "Run đang kẹt",
            _ => return None,
        },
        OrchChange::GateUpserted { gate } => {
            if gate.state == OrchGateState::Pending {
                if !seen_gates.insert(gate.id.as_str().to_string()) {
                    return None;
                }
                "Quyết định đang chờ bạn"
            } else {
                seen_gates.remove(gate.id.as_str());
                return None;
            }
        }
        _ => return None,
    };
    Some(Notification {
        title: "Cần bạn".to_owned(),
        body: body.to_owned(),
        destination: ManagerDestination::Attention,
    })
}

pub fn on_second_launch(app: &AppHandle) {
    app.state::<SecondLaunch>().0.store(true, Ordering::Relaxed);
    open_window(app, None);
}

fn restore_window(show: impl FnOnce(), unminimize: impl FnOnce(), focus: impl FnOnce()) {
    show();
    unminimize();
    focus();
}

fn open_window(app: &AppHandle, destination: Option<ManagerDestination>) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(window) = handle.get_webview_window("main") {
            let should_maximize = handle
                .try_state::<crate::window_state::WindowStateStore>()
                .is_some_and(|store| store.take_pending_maximize());
            restore_window(
                || {
                    let _ = window.show();
                },
                || {
                    let _ = window.unminimize();
                },
                || {
                    if should_maximize {
                        let _ = window.maximize();
                    }
                    let _ = window.set_focus();
                },
            );
            if let Some(destination) = destination {
                let _ = window.emit_to("main", OPEN_MANAGER_EVENT, destination);
            }
        }
    });
}

pub fn on_window_event(window: &Window, event: &WindowEvent) {
    if window.label() != "main" {
        return;
    }
    if let WindowEvent::CloseRequested { api, .. } = event {
        let shell = window.state::<Shell>();
        match close_action(
            shell.close_to_tray.load(Ordering::Relaxed),
            shell.quitting.load(Ordering::Relaxed),
        ) {
            WindowClose::Hide => {
                api.prevent_close();
                let _ = window.hide();
            }
            WindowClose::Minimize => {
                api.prevent_close();
                let _ = window.minimize();
            }
            WindowClose::Allow => {}
        }
    }
}

pub fn setup(app: &AppHandle) -> Result<UnboundedReceiver<Event>, Box<dyn std::error::Error>> {
    let open = MenuItem::with_id(app, OPEN, "Mở WindAgent", true, None::<&str>)?;
    let toggle = MenuItem::with_id(app, PAUSE, background_label(true), false, None::<&str>)?;
    let quit = MenuItem::with_id(app, QUIT, "Thoát hẳn", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &toggle, &quit])?;
    let icon =
        app.default_window_icon()
            .ok_or(tauri::Error::InvalidIcon(std::io::Error::other(
                "Missing WindAgent icon",
            )))?;
    let icon = TrayIconBuilder::new()
        .icon(icon.clone())
        .menu(&menu)
        .show_menu_on_left_click(false)
        .tooltip("WindAgent")
        .on_menu_event(|app, event| {
            let shell = app.state::<Shell>();
            match event.id().as_ref() {
                OPEN => open_window(app, Some(ManagerDestination::Manager)),
                PAUSE => shell.send(Event::SetBackground(
                    !shell.background_enabled.load(Ordering::Relaxed),
                )),
                QUIT if !shell.confirming_quit.swap(true, Ordering::Relaxed) => {
                    shell.send(Event::Quit);
                }
                _ => {}
            }
        })
        .build(app)?;
    let handle = app.clone();
    app.notification().on_action(move |action| {
        let extra = action
            .notification()
            .and_then(|item| item.extra().get(DESTINATION));
        if let Some(destination) = notification_destination(action.action_id(), extra) {
            open_window(&handle, Some(destination));
        }
    })?;
    let (events, receiver) = mpsc::unbounded_channel();
    app.manage(Shell {
        events,
        close_to_tray: AtomicBool::new(true),
        background_enabled: AtomicBool::new(true),
        confirming_quit: AtomicBool::new(false),
        quitting: AtomicBool::new(false),
        toggle,
        icon,
        worker: Mutex::default(),
    });
    Ok(receiver)
}

impl Shell {
    pub fn settings_changed(&self) {
        self.send(Event::SettingsChanged);
    }

    pub fn on_notification(&self, message: &Value) {
        if let Some(event) = host_event(message) {
            self.send(event);
        }
    }

    fn send(&self, event: Event) {
        let _ = self.events.send(event);
    }

    pub fn quitting(&self) -> bool {
        self.quitting.load(Ordering::Relaxed)
    }

    pub async fn stop_worker(&self) {
        let worker = self.worker.lock().unwrap().take();
        if let Some(worker) = worker {
            worker.abort();
            let _ = worker.await;
        }
    }
}

fn host_event(message: &Value) -> Option<Event> {
    match message.get("method")?.as_str()? {
        RUNS_CHANGED => RunsChangedNotification::deserialize(message.get("params")?)
            .ok()
            .map(Event::RunChanged),
        APPROVALS_CHANGED => Some(Event::ApprovalsChanged),
        ORCH_UPDATE => OrchUpdateNotification::deserialize(message.get("params")?)
            .ok()
            .map(|update| Event::OrchUpdate(Box::new(update))),
        _ => None,
    }
}

fn set_background_label(app: &AppHandle, enabled: bool) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let shell = handle.state::<Shell>();
        shell.background_enabled.store(enabled, Ordering::Relaxed);
        let _ = shell.toggle.set_text(background_label(enabled));
        let _ = shell.toggle.set_enabled(true);
    });
}

async fn read_rpc<T: DeserializeOwned>(host: &RpcV3Host, method: &str, params: Value) -> Option<T> {
    host.rpc_call(method, params, 0)
        .await
        .ok()
        .and_then(|result| serde_json::from_value(result).ok())
}

async fn refresh_settings(app: &AppHandle, host: &RpcV3Host) -> Option<TraySettings> {
    let HostSettings {
        tray, background, ..
    } = read_rpc::<SettingsGetResult>(host, SETTINGS_GET, json!({}))
        .await?
        .settings;
    let tray = tray.unwrap_or_default();
    app.state::<Shell>()
        .close_to_tray
        .store(tray.close_to_tray, Ordering::Relaxed);
    set_background_label(app, background.unwrap_or_default().enabled);

    // A temporary profile is selected by an environment override the login session cannot inherit.
    #[cfg(windows)]
    if app.state::<ProfilePaths>().profile_root.is_none()
        && sync_autostart(&app.config().identifier, tray.autostart).is_err()
    {
        tracing::warn!(event = "tray_autostart_sync_failed");
    }
    Some(tray)
}

async fn refresh_counts(app: &AppHandle, host: &RpcV3Host) -> Option<ManagerSummaryResult> {
    let summary = read_rpc::<ManagerSummaryResult>(host, MANAGER_SUMMARY, json!({})).await?;
    let text = tooltip(
        count(&summary, RunState::Running),
        count(&summary, RunState::NeedsApproval),
    );
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let _ = handle.state::<Shell>().icon.set_tooltip(Some(text));
    });
    Some(summary)
}

fn request_quit(app: &AppHandle, running: Option<u64>) {
    fn exit(app: &AppHandle) {
        app.state::<Shell>().quitting.store(true, Ordering::Relaxed);
        app.exit(0);
    }

    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(message) = quit_confirmation(running) else {
            exit(&handle);
            return;
        };

        handle
            .dialog()
            .message(message)
            .title("WindAgent")
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom(
                "Thoát hẳn".into(),
                "Hủy".into(),
            ))
            .show(move |confirmed| {
                if confirmed {
                    exit(&handle);
                } else {
                    handle
                        .state::<Shell>()
                        .confirming_quit
                        .store(false, Ordering::Relaxed);
                }
            });
    });
}

async fn notify_run(
    app: &AppHandle,
    host: &RpcV3Host,
    run: &RunsChangedNotification,
    settings: &TraySettings,
    pending: Option<u64>,
) {
    if notification_status(run.state, settings).is_none() {
        return;
    }
    let schedules = read_rpc(host, SCHEDULE_LIST, json!({}))
        .await
        .unwrap_or(ScheduleListResult {
            schedules: Vec::new(),
        });
    if let Some(payload) = notification_payload(run, &schedules, settings, pending) {
        show_notification(app, &payload);
    }
}

fn show_notification(app: &AppHandle, payload: &Notification) {
    if app
        .notification()
        .builder()
        .title(payload.title.clone())
        .body(payload.body.clone())
        .extra(DESTINATION, payload.destination)
        .show()
        .is_err()
    {
        tracing::warn!(event = "tray_notification_failed");
    }
}

pub fn start(app: &AppHandle, host: Arc<RpcV3Host>, mut receiver: UnboundedReceiver<Event>) {
    let autostart_launch = autostart_requested(std::env::args_os().skip(1));
    if !autostart_launch {
        open_window(app, None);
    }
    let handle = app.clone();
    let worker = async_runtime::spawn(async move {
        let app = &handle;
        let host = &host;
        let mut settings = refresh_settings(app, host).await.unwrap_or_default();
        let mut seen_gates: HashSet<String> = HashSet::new();
        let second_launch = app.state::<SecondLaunch>().0.load(Ordering::Relaxed);
        if autostart_launch && show_on_start(autostart_launch, settings.autostart, second_launch) {
            open_window(app, None);
        }
        refresh_counts(app, host).await;

        while let Some(event) = receiver.recv().await {
            match event {
                Event::SettingsChanged => {
                    if let Some(next) = refresh_settings(app, host).await {
                        settings = next;
                    }
                }
                Event::SetBackground(enabled) => {
                    let (method, params) = background_request(enabled);
                    if let Some(result) =
                        read_rpc::<BackgroundSetEnabledResult>(host, method, params).await
                    {
                        set_background_label(app, result.enabled);
                    } else {
                        tracing::warn!(event = "tray_background_switch_failed");
                    }
                }
                Event::RunChanged(run) => {
                    let summary = refresh_counts(app, host).await;
                    let pending = summary
                        .as_ref()
                        .map(|value| count(value, RunState::NeedsApproval));
                    notify_run(app, host, &run, &settings, pending).await;
                }
                Event::ApprovalsChanged => {
                    refresh_counts(app, host).await;
                }
                Event::OrchUpdate(update) => {
                    if let Some(payload) =
                        attention_notification(&update, &settings, &mut seen_gates)
                    {
                        show_notification(app, &payload);
                    }
                }
                Event::Quit => {
                    let summary = refresh_counts(app, host).await;
                    request_quit(
                        app,
                        summary
                            .as_ref()
                            .map(|value| count(value, RunState::Running)),
                    );
                }
            }
        }
    });
    *app.state::<Shell>().worker.lock().unwrap() = Some(worker);
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[test]
    fn tray_has_a_packaged_icon_and_the_main_window_starts_hidden() {
        let context: tauri::Context<tauri::Wry> = tauri::generate_context!();
        assert!(context.default_window_icon().is_some());
        let main = context
            .config()
            .app
            .windows
            .iter()
            .find(|window| window.label == "main")
            .unwrap();
        assert!(!main.visible);
    }

    #[test]
    fn close_hides_or_minimizes_and_only_quit_allows_shutdown() {
        for (setting, quitting, expected) in [
            (true, false, WindowClose::Hide),
            (false, false, WindowClose::Minimize),
            (true, true, WindowClose::Allow),
            (false, true, WindowClose::Allow),
        ] {
            assert_eq!(close_action(setting, quitting), expected);
        }
    }

    #[test]
    fn quit_confirms_running_count_and_handles_an_unavailable_summary() {
        assert_eq!(quit_confirmation(Some(0)), None);
        assert!(quit_confirmation(Some(3)).unwrap().contains("3 lượt"));
        assert!(quit_confirmation(None).unwrap().contains("Chưa xác định"));
    }

    #[test]
    fn single_instance_restores_and_focuses_the_existing_window() {
        let actions = RefCell::new(Vec::new());
        restore_window(
            || actions.borrow_mut().push("show"),
            || actions.borrow_mut().push("unminimize"),
            || actions.borrow_mut().push("focus"),
        );
        assert_eq!(actions.into_inner(), ["show", "unminimize", "focus"]);
        assert!(show_on_start(true, true, true));
    }

    #[test]
    fn autostart_is_opt_in_and_only_exact_login_arg_starts_hidden() {
        assert!(!TraySettings::default().autostart);
        for (args, requested) in [
            (vec![], false),
            (vec!["--autostart"], true),
            (vec!["--autostart=true"], false),
            (vec!["my--autostart"], false),
            (vec!["--", "--autostart"], false),
        ] {
            assert_eq!(autostart_requested(args), requested);
            assert!(show_on_start(requested, false, false));
            assert_eq!(show_on_start(requested, true, false), !requested);
        }
    }

    #[test]
    #[cfg(windows)]
    fn windows_login_entry_is_absent_when_off_and_quotes_the_executable_when_on() {
        assert_eq!(
            autostart_command(false, || panic!("autostart is off")).unwrap(),
            None
        );
        let exe = r"C:\Program Files\WindAgent\windagent-desktop.exe";
        let command = autostart_command(true, || Ok(exe.into())).unwrap();
        assert_eq!(
            command.as_deref(),
            Some(r#""C:\Program Files\WindAgent\windagent-desktop.exe" --autostart"#)
        );
    }

    #[test]
    fn pause_and_resume_use_only_the_narrow_background_rpc() {
        for (enabled, label) in [(false, "Tiếp tục lịch"), (true, "Tạm dừng lịch")] {
            assert_eq!(
                background_request(enabled),
                ("background/set_enabled", json!({ "enabled": enabled }))
            );
            assert_eq!(background_label(enabled), label);
        }
    }

    #[test]
    fn tray_tooltip_uses_only_running_and_pending_counts() {
        let summary: ManagerSummaryResult = serde_json::from_value(json!({
            "counts_by_state": { "running": 2, "needs_approval": 3, "queued": 4 }
        }))
        .unwrap();
        assert_eq!(
            tooltip(
                count(&summary, RunState::Running),
                count(&summary, RunState::NeedsApproval)
            ),
            "WindAgent · 2 đang chạy · 3 cần duyệt"
        );
    }

    #[test]
    fn run_and_approval_notifications_use_the_h0_envelope() {
        let mut message = json!({
            "method": "runs/changed",
            "params": { "run_id": "run-1", "schedule_id": "sched-1", "state": "failed" }
        });
        let Some(Event::RunChanged(run)) = host_event(&message) else {
            panic!("run notification did not reach the tray");
        };
        assert_eq!(run.state, RunState::Failed);
        message["params"]["error"] = json!("C:\\secret.txt");
        assert!(host_event(&message).is_none());
        assert!(matches!(
            host_event(&json!({ "method": "approvals/changed", "params": { "pending_count": 1 } })),
            Some(Event::ApprovalsChanged)
        ));
    }

    #[test]
    fn notifications_use_only_schedule_name_safe_status_and_approval_count() {
        let mut run = RunsChangedNotification {
            run_id: "private-run-id".into(),
            schedule_id: "sched-1".into(),
            state: RunState::Failed,
        };
        let schedules: ScheduleListResult = serde_json::from_value(json!({ "schedules": [{
            "id": "sched-1",
            "name": "Kiểm tra đêm",
            "enabled": true,
            "paused": false,
            "workspace_id": "private-workspace",
            "trigger": { "type": "every", "every_seconds": 60 },
            "prompt": "Read C:\\private\\repo\\file.txt with token synthetic-secret",
            "warnings": ["private-output"]
        }] }))
        .unwrap();
        let settings = TraySettings::default();
        for (state, body, destination) in [
            (RunState::Failed, "Lỗi", ManagerDestination::Manager),
            (RunState::Done, "Đã xong", ManagerDestination::Manager),
            (
                RunState::NeedsApproval,
                "Cần duyệt · 2 mục chờ duyệt",
                ManagerDestination::Approvals,
            ),
        ] {
            run.state = state;
            assert_eq!(
                notification_payload(&run, &schedules, &settings, Some(2)),
                Some(Notification {
                    title: "Kiểm tra đêm".into(),
                    body: body.into(),
                    destination
                })
            );
            assert_eq!(
                notification_destination("tap", Some(&json!(destination))),
                Some(destination)
            );
        }
        assert_eq!(
            notification_destination("dismiss", Some(&json!("manager"))),
            None
        );
        assert_eq!(
            notification_destination("tap", Some(&json!("unknown"))),
            None
        );
    }

    #[test]
    fn each_notification_setting_and_all_other_run_states_stay_quiet() {
        let settings = TraySettings {
            notify_needs_approval: false,
            notify_done: false,
            notify_failed: false,
            ..Default::default()
        };
        for state in [RunState::Failed, RunState::Done, RunState::NeedsApproval] {
            assert_eq!(notification_status(state, &settings), None);
        }
        for state in [
            RunState::Queued,
            RunState::Running,
            RunState::Cancelled,
            RunState::Interrupted,
        ] {
            assert_eq!(notification_status(state, &TraySettings::default()), None);
        }
    }

    fn orch_update(change: Value) -> OrchUpdateNotification {
        serde_json::from_value(json!({ "run_id": "run-1", "change": change }))
            .expect("valid orch update")
    }

    fn message_update(kind: &str, from: &str, body: &str) -> OrchUpdateNotification {
        orch_update(json!({
            "type": "message_added",
            "message": {
                "id": "msg-1", "run_id": "run-1", "kind": kind, "from": from,
                "to": "run:run-1", "subject": "secret subject", "body": body,
                "created_ms": 1
            }
        }))
    }

    fn gate_update(id: &str, state: &str) -> OrchUpdateNotification {
        orch_update(json!({
            "type": "gate_upserted",
            "gate": {
                "id": id, "run_id": "run-1", "task_id": "task-1",
                "question": "secret question", "options": ["a"], "state": state,
                "created_ms": 1
            }
        }))
    }

    #[test]
    fn orch_update_alerts_only_new_attention_items_with_fixed_safe_text() {
        let settings = TraySettings::default();
        let mut seen = HashSet::new();
        let question = message_update("question", "agent:codex", "token synthetic-secret in body");
        assert_eq!(
            attention_notification(&question, &settings, &mut seen),
            Some(Notification {
                title: "Cần bạn".into(),
                body: "Câu hỏi mới từ worker".into(),
                destination: ManagerDestination::Attention,
            })
        );
        assert_eq!(
            attention_notification(
                &message_update("approval", "system", "details synthetic-secret"),
                &settings,
                &mut seen
            )
            .map(|payload| payload.body),
            Some("Yêu cầu duyệt quyền của worker".to_string())
        );
        assert_eq!(
            attention_notification(
                &message_update("stuck", "system", "stuck body"),
                &settings,
                &mut seen
            )
            .map(|payload| payload.body),
            Some("Run đang kẹt".to_string())
        );
        // Other senders/kinds and non-attention changes stay quiet.
        for update in [
            message_update("question", "coordinator", "x"),
            message_update("approval", "agent:x", "x"),
            message_update("answer", "human", "x"),
            message_update("worker_done", "agent:x", "x"),
            orch_update(json!({
                "type": "run_upserted",
                "run": {
                    "id": "run-1", "objective": "secret objective",
                    "coordinator_session_id": "s", "created_ms": 1, "updated_ms": 1
                }
            })),
            orch_update(json!({ "type": "task_upserted", "task": {
                "id": "task-1", "run_id": "run-1", "title": "t", "spec": "s", "deps": [],
                "state": "ready", "attempt": 0, "created_ms": 1, "updated_ms": 1
            }})),
        ] {
            assert!(attention_notification(&update, &settings, &mut seen).is_none());
        }

        // A pending gate alerts once until it leaves pending, then re-arms.
        let pending = gate_update("gate-1", "pending");
        assert_eq!(
            attention_notification(&pending, &settings, &mut seen).map(|payload| payload.body),
            Some("Quyết định đang chờ bạn".to_string())
        );
        assert!(attention_notification(&pending, &settings, &mut seen).is_none());
        assert!(
            attention_notification(&gate_update("gate-1", "resolved"), &settings, &mut seen)
                .is_none()
        );
        assert!(attention_notification(&pending, &settings, &mut seen).is_some());

        // The notification text never includes message bodies, questions or objectives.
        let payload = attention_notification(&question, &settings, &mut HashSet::new()).unwrap();
        assert!(!payload.body.contains("synthetic-secret"));
        assert!(!payload.body.contains("secret"));
        assert!(!payload.title.contains("secret"));

        // The existing "needs approval" notification toggle also silences alerts.
        let quiet = TraySettings {
            notify_needs_approval: false,
            ..Default::default()
        };
        assert!(attention_notification(&question, &quiet, &mut HashSet::new()).is_none());
        assert!(attention_notification(&pending, &quiet, &mut HashSet::new()).is_none());
    }

    #[test]
    fn host_event_routes_orch_update_and_attention_destination() {
        let message = json!({
            "method": "orch/update",
            "params": {
                "run_id": "run-1",
                "change": {
                    "type": "gate_upserted",
                    "gate": {
                        "id": "gate-1", "run_id": "run-1", "task_id": "task-1",
                        "question": "q", "options": [], "state": "pending", "created_ms": 1
                    }
                }
            }
        });
        let Some(Event::OrchUpdate(update)) = host_event(&message) else {
            panic!("orch update did not reach the tray");
        };
        assert_eq!(update.run_id.as_str(), "run-1");
        assert!(
            host_event(&json!({
                "method": "orch/update",
                "params": { "run_id": "run-1", "change": { "type": "bogus" } }
            }))
            .is_none()
        );
        assert_eq!(
            notification_destination("tap", Some(&json!("attention"))),
            Some(ManagerDestination::Attention)
        );
    }
}
