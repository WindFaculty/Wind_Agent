//! `notification.*`: what happened while the user looked elsewhere. The
//! notifications are kept in a file of the profile, so they outlive a restart.

use std::io;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use windagent_api_v4::ns::approval::Approval;
use windagent_api_v4::ns::notification::{
    self as v4, NotificationEvent, NotificationLevel, NotificationList, NotificationListParams,
    NotificationListResult, NotificationRead, NotificationReadParams, NotificationReadResult,
    NotificationTarget, NotificationTopic,
};
use windagent_api_v4::ns::turn::TurnState;
use windagent_api_v4::value::Cursor;
use windagent_events::AnyEvent;
use windagent_gateway_api::ApiCallLogEntry;
use windagent_gateway_api::UsageRecorded;
use windagent_notification::{
    Change, Error, Level, ListQuery, NewNotification, Notification, NotificationStore, Settings,
    Target,
};
use windagent_orchestration_api::{
    OrchChange, OrchDispatch, OrchDispatchState, OrchTaskState, OrchUpdateNotification,
};
use windagent_rpc::Router;
use windagent_run_api::RunsChangedNotification;
use windagent_session_api::{SessionUpdate, SessionUpdateNotification};
use windagent_types::{OrchRunId, RunState, SessionId};

use super::{Bridge, Result, approval, convert, error, session};
use crate::orchestration::outcome;

/// Longer texts are cut: the row is a pointer, not the thing itself.
const MAX_TEXT: usize = 300;

/// Changes are stored and published while this is held, so a list agrees with
/// its watermark.
pub struct Notifications(Mutex<NotificationStore>);

impl Notifications {
    pub fn open(profile: &Path) -> io::Result<Self> {
        std::fs::create_dir_all(profile)?;
        let store = NotificationStore::open(profile.join("notifications.sqlite"))
            .map_err(io::Error::other)?;
        Ok(Self(Mutex::new(store)))
    }

    fn lock(&self) -> MutexGuard<'_, NotificationStore> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Unread notifications right now, for the overview.
pub(super) fn unread_count(bridge: &Bridge) -> u32 {
    bridge.notifications.lock().unread_count().unwrap_or(0)
}

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<NotificationList, _, _>(
        |bridge, params| async move { list(&bridge, params).await },
    );
    router.handle::<NotificationRead, _, _>(
        |bridge, params| async move { read(&bridge, params).await },
    );
}

/// After the session and approval projections: it reads what they made.
pub async fn project(bridge: &Bridge, event: &AnyEvent) {
    if let Some(notification) = event.get::<SessionUpdateNotification>() {
        if let SessionUpdate::TurnCompleted { turn_id, .. } = &notification.update {
            turn_ended(bridge, &notification.session_id, turn_id.as_str()).await;
        }
    } else if let Some(update) = event.get::<OrchUpdateNotification>() {
        match &update.change {
            OrchChange::DispatchUpserted { dispatch } => worker_changed(bridge, dispatch),
            OrchChange::TaskUpserted { task } if finished(task.state) => {
                plan_advanced(bridge, &update.run_id);
            }
            _ => {}
        }
    } else if let Some(recorded) = event.get::<UsageRecorded>() {
        if recorded.is_final {
            provider_ended(bridge, &recorded.call_id);
        }
    } else if let Some(change) = event.get::<RunsChangedNotification>() {
        run_changed(bridge, change);
    }
}

/// What the user wants to be told, from the `notification` settings section
/// (stored in v3 `tray.notify_*`).
fn notification_settings(bridge: &Bridge) -> Settings {
    let tray = bridge.state.settings_snapshot().tray.unwrap_or_default();
    Settings {
        needs_decision: tray.notify_needs_approval,
        failed: tray.notify_failed,
        done: tray.notify_done,
    }
}

const PROVIDER: &str = "provider:";

/// A provider call ended: a failure with a provider-wide cause raises one
/// warning per cause until a later call to the same provider succeeds.
fn provider_ended(bridge: &Bridge, call_id: &windagent_types::CallId) {
    let Some(entry) = bridge
        .state
        .recent_api_calls_snapshot()
        .into_iter()
        .find(|entry| &entry.call_id == call_id)
    else {
        return;
    };
    let provider_id = entry.provider_id.as_str();
    if entry.ok {
        resolve_provider(bridge, provider_id);
        return;
    }
    let Some((cause, title)) = provider_cause(&entry) else {
        return;
    };
    let body = match cause {
        "auth" => format!(
            "Khóa API của provider {provider_id} thiếu hoặc bị từ chối. Kiểm tra hoặc nhập lại khóa; các provider khác vẫn dùng bình thường."
        ),
        "quota" => format!(
            "Provider {provider_id} đang giới hạn tốc độ hoặc hết hạn mức. Host sẽ tự thử lại khi provider khỏe lại."
        ),
        _ => format!(
            "Provider {provider_id} vừa trả lỗi. Host vẫn dùng các provider khác cho tới khi provider này khỏe lại."
        ),
    };
    add(
        bridge,
        NewNotification {
            key: Some(format!("{PROVIDER}{provider_id}:{cause}")),
            body: Some(body),
            workspace_id: None,
            target: Some(Target::Provider {
                provider_id: provider_id.to_string(),
            }),
            ..NewNotification::new(Level::Warning, title)
        },
    );
}

/// Groups provider-wide failures by cause; request errors and local faults are
/// not provider health problems and stay silent.
fn provider_cause(entry: &ApiCallLogEntry) -> Option<(&'static str, &'static str)> {
    let code = entry
        .error_code
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
        .to_ascii_lowercase();
    match code.as_str() {
        "provider_auth" | "auth" => Some(("auth", "Provider từ chối khóa API")),
        "provider_rate_limited" | "rate_limited" | "account_quota" | "quota_exceeded" => {
            Some(("quota", "Provider đã hết hạn mức"))
        }
        "provider_overloaded" | "provider_error" | "overloaded" | "server" | "network" => {
            Some(("down", "Provider đang gặp sự cố"))
        }
        _ => None,
    }
}

fn resolve_provider(bridge: &Bridge, provider_id: &str) {
    let store = bridge.notifications.lock();
    let prefix = format!("{PROVIDER}{provider_id}:");
    match store.unresolved_keys(&prefix) {
        Ok(keys) => {
            for key in keys {
                resolve(bridge, &store, &key);
            }
        }
        Err(error) => report(&error),
    }
}

/// A failed turn of a session the user opened. Workers, helpers and background
/// runs are reported as what they are.
async fn turn_ended(bridge: &Bridge, session_id: &SessionId, turn_id: &str) {
    let Some(actor) = bridge.state.session(session_id) else {
        return;
    };
    let own = actor.session.parent_session_id().ok().flatten().is_none();
    if !own || actor.session.is_background() {
        return;
    }
    let Some((title, turn)) = session::ended(bridge, session_id.as_str(), turn_id).await else {
        return;
    };
    if turn.state != TurnState::Failed {
        return;
    }
    add(
        bridge,
        NewNotification {
            key: Some(format!("turn:{turn_id}")),
            body: turn.error.map(|error| error.message),
            workspace_id: Some(actor.workspace_id.0.clone()),
            target: Some(Target::Session {
                session_id: session_id.0.clone(),
            }),
            ..NewNotification::new(Level::Error, named("Lượt chạy bị lỗi", title.as_deref()))
        },
    );
}

fn worker_changed(bridge: &Bridge, dispatch: &OrchDispatch) {
    if !matches!(
        dispatch.state,
        OrchDispatchState::Failed | OrchDispatchState::CircuitBroken
    ) {
        return;
    }
    let store = &bridge.state.work;
    let task = store.get_orch_task(&dispatch.task_id).ok().flatten();
    let ending = outcome::WorkerEnding::from_dispatch(dispatch);
    let level = if ending.is_error() {
        Level::Error
    } else {
        Level::Warning
    };
    let title = format!("Worker {}", ending.notification_word());
    add(
        bridge,
        NewNotification {
            key: Some(format!("worker:{}", dispatch.id.as_str())),
            body: dispatch.summary.clone(),
            workspace_id: workspace_of(bridge, &dispatch.run_id),
            target: Some(Target::Worker {
                orchestration_run_id: dispatch.run_id.0.clone(),
                worker_id: dispatch.id.0.clone(),
            }),
            ..NewNotification::new(
                level,
                named(&title, task.as_ref().map(|task| task.title.as_str())),
            )
        },
    );
}

fn finished(state: OrchTaskState) -> bool {
    matches!(state, OrchTaskState::Completed | OrchTaskState::Failed)
}

/// Tells the user once per plan that all of its tasks ended; a plan that grew
/// afterwards is another one.
fn plan_advanced(bridge: &Bridge, run_id: &OrchRunId) {
    let store = &bridge.state.work;
    let Ok(tasks) = store.list_orch_tasks(run_id, None) else {
        return;
    };
    if !tasks.iter().all(|task| finished(task.state)) {
        return;
    }
    let Ok(Some(run)) = store.get_orch_run(run_id) else {
        return;
    };
    let failed = tasks
        .iter()
        .filter(|task| task.state == OrchTaskState::Failed)
        .count();
    let (level, title) = if failed == 0 {
        (Level::Success, "Điều phối đã xong")
    } else {
        (Level::Warning, "Điều phối đã xong, có tác vụ lỗi")
    };
    let count = tasks.len();
    add(
        bridge,
        NewNotification {
            key: Some(format!("plan:{}:{count}", run_id.as_str())),
            body: Some(if failed == 0 {
                format!("{count} tác vụ hoàn thành.")
            } else {
                format!("{failed} trong {count} tác vụ bị lỗi.")
            }),
            workspace_id: workspace_of(bridge, run_id),
            target: Some(Target::Session {
                session_id: run.coordinator_session_id.0,
            }),
            ..NewNotification::new(level, named(title, Some(&run.objective)))
        },
    );
}

fn run_changed(bridge: &Bridge, change: &RunsChangedNotification) {
    let (level, title) = match change.state {
        RunState::Done => (Level::Success, "Đã chạy xong"),
        RunState::Failed => (Level::Error, "Lần chạy bị lỗi"),
        _ => return,
    };
    let store = &bridge.state.work;
    let schedule = store.schedules().get(&change.schedule_id).ok().flatten();
    let run = store.runs().get_run(&change.run_id).ok().flatten();
    add(
        bridge,
        NewNotification {
            key: Some(format!("run:{}", change.run_id.as_str())),
            workspace_id: run.map(|run| run.workspace_id.0),
            target: Some(Target::Run {
                run_id: change.run_id.0.clone(),
            }),
            ..NewNotification::new(
                level,
                named(
                    title,
                    schedule.as_ref().map(|schedule| schedule.name.as_str()),
                ),
            )
        },
    );
}

/// A machine stopped on its own or could not start. One notification per
/// machine until it runs again is enough; the key keeps repeats together.
pub fn machine_error(bridge: &Bridge, vm_id: &str, title: &str, body: &str) {
    add(
        bridge,
        NewNotification {
            key: Some(format!("machine:{vm_id}")),
            body: (!body.trim().is_empty()).then(|| body.to_owned()),
            target: Some(Target::Machine {
                vm_id: vm_id.to_owned(),
            }),
            ..NewNotification::new(Level::Error, title)
        },
    );
}

/// An approval waits for the user.
pub fn approval_requested(bridge: &Bridge, approval: &Approval) {
    let text = |id: &Option<windagent_api_v4::value::SessionId>| id.as_ref().map(|id| id.0.clone());
    add(
        bridge,
        NewNotification {
            key: Some(approval_key(approval.approval_id.as_str())),
            body: Some(approval.summary.clone()),
            workspace_id: approval.source.workspace_id.as_ref().map(|id| id.0.clone()),
            target: Some(Target::Approval {
                approval_id: approval.approval_id.0.clone(),
                session_id: text(&approval.source.session_id),
            }),
            ..NewNotification::new(Level::ActionNeeded, "Cần bạn duyệt")
        },
    );
}

pub fn approval_resolved(bridge: &Bridge, approval_id: &str) {
    resolve(
        bridge,
        &bridge.notifications.lock(),
        &approval_key(approval_id),
    );
}

const APPROVAL: &str = "approval:";

fn approval_key(id: &str) -> String {
    format!("{APPROVAL}{id}")
}

/// Ends the notifications of approvals that a restart dropped.
pub fn keep_approvals(bridge: &Bridge, waiting: impl Fn(&str) -> bool) {
    let store = bridge.notifications.lock();
    match store.unresolved_keys(APPROVAL) {
        Ok(keys) => {
            for key in keys {
                if !key.strip_prefix(APPROVAL).is_some_and(&waiting) {
                    resolve(bridge, &store, &key);
                }
            }
        }
        Err(error) => report(&error),
    }
}

fn resolve(bridge: &Bridge, store: &NotificationStore, key: &str) {
    match store.resolve_key(key) {
        Ok(Some(changed)) => publish(bridge, NotificationEvent::Updated(notification(changed))),
        Ok(None) => {}
        Err(error) => report(&error),
    }
}

fn add(bridge: &Bridge, mut new: NewNotification) {
    new.title = cut(new.title);
    new.body = new.body.filter(|body| !body.trim().is_empty()).map(cut);
    let now = u64::try_from(convert::now_ms()).unwrap_or(0);
    let store = bridge.notifications.lock();
    match store.add_once(new, &notification_settings(bridge), now) {
        Ok(Some(Change::Added(added))) => {
            publish(bridge, NotificationEvent::Added(notification(added)));
        }
        Ok(Some(Change::Updated(changed))) => {
            publish(bridge, NotificationEvent::Updated(notification(changed)));
        }
        Ok(None) => {}
        Err(error) => report(&error),
    }
}

fn publish(bridge: &Bridge, event: NotificationEvent) {
    bridge.hub.publish::<NotificationTopic>(None, &event);
}

/// A notification that is not stored must not stop the work it is about.
fn report(error: &Error) {
    eprintln!("windagent-runtime-host: api v4: notification: {error}");
}

fn named(what: &str, name: Option<&str>) -> String {
    match name.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => format!("{what}: {name}"),
        None => what.to_owned(),
    }
}

fn cut(text: String) -> String {
    match text.char_indices().nth(MAX_TEXT) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text,
    }
}

fn workspace_of(bridge: &Bridge, run_id: &OrchRunId) -> Option<String> {
    let store = &bridge.state.work;
    let run = store.get_orch_run(run_id).ok().flatten()?;
    let coordinator = bridge.state.session(&run.coordinator_session_id)?;
    Some(coordinator.workspace_id.0.clone())
}

async fn list(bridge: &Bridge, params: NotificationListParams) -> Result<NotificationListResult> {
    // Also ends the notifications whose approvals are gone.
    approval::refresh(bridge).await?;
    bridge.settled().await;
    let store = bridge.notifications.lock();
    let watermark = bridge.hub.watermark::<NotificationTopic>(None);
    let limit = u32::try_from(session::page_size(params.limit)).ok();
    let page = store
        .list(&ListQuery {
            only_unread: params.only_unread.unwrap_or(false),
            cursor: params.cursor.map(|cursor| cursor.0),
            limit,
        })
        .map_err(|error| match error {
            Error::InvalidCursor => session::bad_cursor(),
            error => error::internal(error),
        })?;
    Ok(NotificationListResult {
        items: page.items.into_iter().map(notification).collect(),
        unread_count: page.unread_count,
        next_cursor: page.next_cursor.map(Cursor::from),
        watermark,
    })
}

async fn read(bridge: &Bridge, params: NotificationReadParams) -> Result<NotificationReadResult> {
    bridge.settled().await;
    let store = bridge.notifications.lock();
    let outcome = match params.notification_ids {
        Some(ids) => store.mark_read(&ids.into_iter().map(|id| id.0).collect::<Vec<_>>()),
        None => store.mark_all_read(),
    }
    .map_err(error::internal)?;
    for changed in outcome.changed {
        publish(bridge, NotificationEvent::Updated(notification(changed)));
    }
    Ok(NotificationReadResult {
        unread_count: outcome.unread_count,
    })
}

fn notification(from: Notification) -> v4::Notification {
    v4::Notification {
        notification_id: from.notification_id.into(),
        level: match from.level {
            Level::Info => NotificationLevel::Info,
            Level::Success => NotificationLevel::Success,
            Level::Warning => NotificationLevel::Warning,
            Level::Error => NotificationLevel::Error,
            Level::ActionNeeded => NotificationLevel::ActionNeeded,
        },
        title: from.title,
        body: from.body,
        workspace_id: from.workspace_id.map(Into::into),
        target: from.target.map(target),
        created_ms: convert::time(i64::try_from(from.created_ms).unwrap_or(i64::MAX)),
        read: from.read,
        resolved: from.resolved,
    }
}

fn target(target: Target) -> NotificationTarget {
    match target {
        Target::Approval {
            approval_id,
            session_id,
        } => NotificationTarget::Approval {
            approval_id: approval_id.into(),
            session_id: session_id.map(Into::into),
        },
        Target::Session { session_id } => NotificationTarget::Session {
            session_id: session_id.into(),
        },
        Target::Worker {
            orchestration_run_id,
            worker_id,
        } => NotificationTarget::Worker {
            orchestration_run_id: orchestration_run_id.into(),
            worker_id: worker_id.into(),
        },
        Target::Provider { provider_id } => NotificationTarget::Provider {
            provider_id: provider_id.into(),
        },
        Target::Machine { vm_id } => NotificationTarget::Machine {
            vm_id: vm_id.into(),
        },
        Target::File { workspace_id, path } => NotificationTarget::File {
            workspace_id: workspace_id.into(),
            path,
        },
        Target::Run { run_id } => NotificationTarget::Run {
            run_id: run_id.into(),
        },
        Target::Job { job_id } => NotificationTarget::Job {
            job_id: job_id.into(),
        },
    }
}
