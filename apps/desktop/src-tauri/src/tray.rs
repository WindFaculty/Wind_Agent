//! The tray icon, Windows notifications and what closing the window means.
//!
//! What it shows comes from the host of the window: the shell shares that
//! connection through [`ApiBridge`] and has no host of its own.

use std::{
    ffi::OsStr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use serde::de::DeserializeOwned;
use serde_json::Value;
use tauri::{
    AppHandle, Emitter, Manager, Window, WindowEvent,
    async_runtime::{self, JoinHandle},
    menu::{Menu, MenuItem},
    tray::{TrayIcon, TrayIconBuilder},
};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use windagent_api_v4::{
    frame::EventFrame,
    method::TopicFamily,
    ns::{
        notification::{Notification, NotificationEvent, NotificationTopic},
        overview::{Overview, OverviewEvent, OverviewGet, OverviewGetParams, OverviewTopic},
        run::{
            RunList, RunListParams, RunState, ScheduleBackgroundSet, ScheduleBackgroundSetParams,
        },
        setting::{Setting, SettingEvent, SettingGet, SettingTopic},
    },
    value::Empty,
};

use crate::{
    api_bridge::{ApiBridge, ShellEvent},
    profile::ProfilePaths,
};

const AUTOSTART_ARG: &str = "--autostart";
const OPEN: &str = "tray-open";
const PAUSE: &str = "tray-pause";
const QUIT: &str = "tray-quit";
const NOTIFICATION: &str = "notification";
/// Tells the WebView which notification was clicked; the payload is the whole
/// `Notification` of API v4.
const OPEN_NOTIFICATION_EVENT: &str = "windagent://open-notification";
/// A login start shows the window when the settings could not be read by then.
const HIDDEN_START_LIMIT: Duration = Duration::from_secs(30);

pub enum Event {
    Host(ShellEvent),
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

fn background_label(enabled: bool) -> &'static str {
    if enabled {
        "Tạm dừng lịch"
    } else {
        "Tiếp tục lịch"
    }
}

/// Conversations and workers at work right now.
fn working(overview: &Overview) -> u64 {
    let workers: u64 = overview
        .orchestrations
        .iter()
        .map(|run| u64::from(run.workers_running))
        .sum();
    workers + overview.running_sessions.len() as u64
}

fn tooltip(overview: &Overview) -> String {
    format!(
        "Wind Agent · {} đang chạy · {} cần duyệt",
        working(overview),
        overview.pending_approvals
    )
}

fn quit_confirmation(running: Option<u64>) -> Option<String> {
    match running {
        Some(0) => None,
        Some(n) => Some(format!(
            "Thoát hẳn sẽ dừng {n} việc đang chạy. Bạn muốn thoát?"
        )),
        None => Some("Chưa xác định được số việc đang chạy. Bạn muốn thoát hẳn?".into()),
    }
}

/// The clicked notification, from the data attached to the Windows one.
fn clicked_notification(action: &str, extra: Option<&Value>) -> Option<Notification> {
    if action != "tap" {
        return None;
    }
    serde_json::from_value(extra?.clone()).ok()
}

/// The host adds a notification only when the settings ask for it, so every new
/// one is shown, unless the user is looking at the window already.
fn to_show(event: NotificationEvent, window_focused: bool) -> Option<Notification> {
    match event {
        NotificationEvent::Added(new) if !(window_focused || new.read || new.resolved) => Some(new),
        _ => None,
    }
}

/// The event in `frame` when it belongs to topic `T`.
fn event_of<T: TopicFamily>(frame: &EventFrame) -> Option<T::Event>
where
    T::Event: DeserializeOwned,
{
    if frame.topic != T::SPEC.name {
        return None;
    }
    serde_json::from_value(frame.payload.clone()).ok()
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

fn open_window(app: &AppHandle, clicked: Option<Notification>) {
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
            if let Some(clicked) = clicked {
                let _ = window.emit_to("main", OPEN_NOTIFICATION_EVENT, clicked);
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
    let open = MenuItem::with_id(app, OPEN, "Mở Wind Agent", true, None::<&str>)?;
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
        .tooltip("Wind Agent")
        .on_menu_event(|app, event| {
            let shell = app.state::<Shell>();
            match event.id().as_ref() {
                OPEN => open_window(app, None),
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
            .and_then(|item| item.extra().get(NOTIFICATION));
        if let Some(clicked) = clicked_notification(action.action_id(), extra) {
            open_window(&handle, Some(clicked));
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
    pub fn on_host(&self, event: ShellEvent) {
        self.send(Event::Host(event));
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

fn set_background_label(app: &AppHandle, enabled: bool) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let shell = handle.state::<Shell>();
        shell.background_enabled.store(enabled, Ordering::Relaxed);
        let _ = shell.toggle.set_text(background_label(enabled));
        let _ = shell.toggle.set_enabled(true);
    });
}

/// Applies the settings the shell itself follows.
fn apply_settings(app: &AppHandle, setting: &Setting) {
    app.state::<Shell>()
        .close_to_tray
        .store(setting.tray.close_to_tray, Ordering::Relaxed);
    set_background_label(app, setting.background.enabled);

    // A temporary profile is selected by an environment override the login session cannot inherit.
    #[cfg(windows)]
    if app.state::<ProfilePaths>().profile_root.is_none()
        && sync_autostart(&app.config().identifier, setting.tray.autostart).is_err()
    {
        tracing::warn!(event = "tray_autostart_sync_failed");
    }
}

fn show_overview(app: &AppHandle, overview: &Overview) {
    let text = tooltip(overview);
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let _ = handle.state::<Shell>().icon.set_tooltip(Some(text));
    });
}

/// Everything that quitting would stop; `None` when the host cannot tell.
async fn count_work(bridge: &ApiBridge, connection: Option<u64>) -> Option<u64> {
    let connection = connection?;
    let overview = bridge
        .request::<OverviewGet>(connection, &OverviewGetParams {})
        .await
        .ok()?
        .overview;
    let runs = bridge
        .request::<RunList>(
            connection,
            &RunListParams {
                workspace_id: None,
                schedule_id: None,
                state: Some(RunState::Running),
                cursor: None,
                limit: None,
            },
        )
        .await
        .ok()?;
    Some(working(&overview) + runs.items.len() as u64)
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
            .title("Wind Agent")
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

fn show_notification(app: &AppHandle, new: &Notification) {
    let mut toast = app
        .notification()
        .builder()
        .title(&new.title)
        .extra(NOTIFICATION, new);
    if let Some(body) = &new.body {
        toast = toast.body(body);
    }
    if toast.show().is_err() {
        tracing::warn!(event = "tray_notification_failed");
    }
}

fn window_focused(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .is_some_and(|window| window.is_focused().unwrap_or(false))
}

/// What the shell knows of the host of the window.
#[derive(Default)]
struct Worker {
    connection: Option<u64>,
    /// A login start whose window is still hidden, waiting for the settings.
    hidden_start: bool,
}

impl Worker {
    /// The host answers now: listen, then read what the events build on.
    async fn attach(&mut self, app: &AppHandle, bridge: &ApiBridge, connection: u64) {
        self.connection = Some(connection);
        let topics = [
            OverviewTopic::SPEC.name,
            NotificationTopic::SPEC.name,
            SettingTopic::SPEC.name,
        ];
        let attached: Result<(), String> = async {
            bridge.subscribe(connection, &topics).await?;
            let settings = bridge
                .request::<SettingGet>(connection, &Empty {})
                .await?
                .setting;
            self.settings(app, &settings);
            let overview = bridge
                .request::<OverviewGet>(connection, &OverviewGetParams {})
                .await?
                .overview;
            show_overview(app, &overview);
            Ok(())
        }
        .await;
        if attached.is_err() {
            tracing::warn!(event = "tray_attach_failed");
        }
    }

    fn settings(&mut self, app: &AppHandle, setting: &Setting) {
        apply_settings(app, setting);
        let second_launch = app.state::<SecondLaunch>().0.load(Ordering::Relaxed);
        if std::mem::take(&mut self.hidden_start)
            && show_on_start(true, setting.tray.autostart, second_launch)
        {
            open_window(app, None);
        }
    }

    async fn on_host(&mut self, app: &AppHandle, bridge: &ApiBridge, event: ShellEvent) {
        match event {
            ShellEvent::Ready(connection) => self.attach(app, bridge, connection).await,
            ShellEvent::Topic(connection, frame) if self.connection == Some(connection) => {
                if let Some(OverviewEvent::Updated(overview)) = event_of::<OverviewTopic>(&frame) {
                    show_overview(app, &overview);
                } else if let Some(event) = event_of::<NotificationTopic>(&frame) {
                    if let Some(new) = to_show(event, window_focused(app)) {
                        show_notification(app, &new);
                    }
                } else if let Some(SettingEvent::Updated(setting)) =
                    event_of::<SettingTopic>(&frame)
                {
                    self.settings(app, &setting);
                }
            }
            ShellEvent::Ended(connection) if self.connection == Some(connection) => {
                self.connection = None;
            }
            ShellEvent::Topic(..) | ShellEvent::Ended(_) => {}
        }
    }
}

pub fn start(app: &AppHandle, bridge: Arc<ApiBridge>, mut receiver: UnboundedReceiver<Event>) {
    let hidden_start = autostart_requested(std::env::args_os().skip(1));
    if !hidden_start {
        open_window(app, None);
    }
    let handle = app.clone();
    let worker = async_runtime::spawn(async move {
        let app = &handle;
        let mut worker = Worker {
            connection: None,
            hidden_start,
        };
        let give_up = tokio::time::sleep(HIDDEN_START_LIMIT);
        tokio::pin!(give_up);
        loop {
            let event = tokio::select! {
                event = receiver.recv() => event,
                () = &mut give_up, if worker.hidden_start => {
                    worker.hidden_start = false;
                    open_window(app, None);
                    continue;
                }
            };
            match event {
                None => break,
                Some(Event::Host(event)) => worker.on_host(app, &bridge, event).await,
                Some(Event::SetBackground(enabled)) => {
                    // The switch follows the settings event that comes back.
                    let set = match worker.connection {
                        Some(connection) => bridge
                            .request::<ScheduleBackgroundSet>(
                                connection,
                                &ScheduleBackgroundSetParams { enabled },
                            )
                            .await
                            .is_ok(),
                        None => false,
                    };
                    if set {
                        set_background_label(app, enabled);
                    } else {
                        tracing::warn!(event = "tray_background_switch_failed");
                    }
                }
                Some(Event::Quit) => {
                    request_quit(app, count_work(&bridge, worker.connection).await);
                }
            }
        }
    });
    *app.state::<Shell>().worker.lock().unwrap() = Some(worker);
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use serde_json::json;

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
        assert!(quit_confirmation(Some(3)).unwrap().contains("3 việc"));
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
    fn the_schedule_switch_names_what_a_click_does() {
        assert_eq!(background_label(false), "Tiếp tục lịch");
        assert_eq!(background_label(true), "Tạm dừng lịch");
    }

    #[test]
    fn tray_tooltip_counts_conversations_and_workers() {
        let overview: Overview = serde_json::from_value(json!({
            "running_sessions": ["s1"],
            "pending_approvals": 3,
            "unread_notifications": 9,
            "orchestrations": [{
                "orchestration_run_id": "o1", "session_id": "s2", "workspace_id": "w",
                "title": "t", "workers_running": 2, "workers_waiting": 1, "workers_queued": 4
            }],
            "machines": [],
            "providers_enabled": 1,
            "providers_healthy": 1,
            "tokens_today": 0,
            "cost_today_usd": "0"
        }))
        .unwrap();
        assert_eq!(tooltip(&overview), "Wind Agent · 3 đang chạy · 3 cần duyệt");
    }

    fn frame(topic: &str, kind: &str) -> EventFrame {
        serde_json::from_value(json!({
            "topic": topic, "epoch": "e", "seq": 1, "type": kind,
            "data": {
                "notification_id": "n1", "level": "action_needed", "title": "Cần duyệt",
                "target": { "type": "approval", "approval_id": "a1" },
                "created_ms": 5, "read": false, "resolved": false
            }
        }))
        .unwrap()
    }

    #[test]
    fn new_notifications_are_shown_unless_the_window_has_the_focus() {
        let event = |topic, kind| event_of::<NotificationTopic>(&frame(topic, kind));
        let added = || event("notification", "notification.added").unwrap();
        assert_eq!(to_show(added(), false).unwrap().title, "Cần duyệt");
        assert!(to_show(added(), true).is_none());
        let updated = event("notification", "notification.updated").unwrap();
        assert!(to_show(updated, false).is_none());
        assert!(event("overview", "notification.added").is_none());
    }

    #[test]
    fn a_click_hands_the_whole_notification_to_the_window() {
        let Some(NotificationEvent::Added(new)) =
            event_of::<NotificationTopic>(&frame("notification", "notification.added"))
        else {
            panic!("not a new notification");
        };
        let extra = json!(new);
        assert_eq!(clicked_notification("tap", Some(&extra)), Some(new));
        assert_eq!(clicked_notification("dismiss", Some(&extra)), None);
        assert_eq!(clicked_notification("tap", Some(&json!("x"))), None);
        assert_eq!(clicked_notification("tap", None), None);
    }
}
