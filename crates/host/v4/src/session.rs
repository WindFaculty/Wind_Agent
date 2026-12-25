//! `session.*`, `plan.*`, `spec.*` and the topics `session` and `sessions`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::sync::Mutex;
use windagent_api_v4::ns::session::{
    Execution, Permission, PlanExecute, PlanExecuteParams, PlanExecuteResult, PlanKind, Session,
    SessionCompact, SessionConfigSet, SessionConfigSetParams, SessionCreate, SessionCreateParams,
    SessionCreateResult, SessionDelete, SessionEvent, SessionGet, SessionGetParams,
    SessionGetResult, SessionIdParams, SessionList, SessionListParams, SessionListResult,
    SessionMode, SessionModeSet, SessionModeSetParams, SessionRename, SessionRenameParams,
    SessionResume, SessionResumeParams, SessionResumeResult, SessionTopic, SessionsEvent,
    SessionsTopic, Spec, SpecGet, SpecGetParams, SpecTaskUpdate, SpecTaskUpdateParams,
};
use windagent_api_v4::ns::turn::Turn;
use windagent_api_v4::value::{Cursor, Empty, JobAccepted, ModelRef, TurnId};
use windagent_events::AnyEvent;
use windagent_rpc::Router;
use windagent_session_api::SessionUpdateNotification;
use windagent_session_store::index::SessionRow;

use super::history::History;
use super::{Bridge, Result, convert, error};
use windagent_host_core::conversation;
use windagent_host_sessions::sessions::SessionActor;
use windagent_session_store::{SessionConfig, SessionPermission};

/// Sessions whose history stays in memory. Running ones are never dropped.
const MAX_OPEN: usize = 64;
const DEFAULT_PAGE: usize = 50;
const MAX_PAGE: usize = 200;

/// Histories of the sessions in use. Events of a session are published while
/// the lock is held, so a snapshot and its watermark always agree.
#[derive(Default)]
pub struct Sessions(Mutex<Open>);

#[derive(Default)]
struct Open {
    histories: HashMap<String, Used>,
    /// Newest update that was published before the history was dropped.
    published: HashMap<String, u64>,
    clock: u64,
}

struct Used {
    history: History,
    at: u64,
}

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<SessionCreate, _, _>(
        |bridge, params| async move { create(&bridge, params).await },
    );
    router.handle::<SessionList, _, _>(|bridge, params| async move { list(&bridge, params).await });
    router.handle::<SessionGet, _, _>(|bridge, params| async move { get(&bridge, params).await });
    router.handle::<SessionResume, _, _>(
        |bridge, params| async move { resume(&bridge, params).await },
    );
    router.handle::<SessionCompact, _, _>(|bridge, params| async move {
        compact(&bridge, params).await
    });
    router.handle::<SessionDelete, _, _>(
        |bridge, params| async move { delete(&bridge, params).await },
    );
    router.handle::<SessionRename, _, _>(
        |bridge, params| async move { rename(&bridge, params).await },
    );
    router.handle::<SessionModeSet, _, _>(|bridge, params| async move {
        set_mode(&bridge, params).await
    });
    router.handle::<SessionConfigSet, _, _>(|bridge, params| async move {
        configure(&bridge, params).await
    });
    router.handle::<PlanExecute, _, _>(
        |bridge, params| async move { execute(&bridge, params).await },
    );
    router.handle::<SpecGet, _, _>(|bridge, params| async move { spec(&bridge, &params).await });
    router.handle::<SpecTaskUpdate, _, _>(|bridge, params| async move {
        update_task(&bridge, params).await
    });
}

pub async fn project(bridge: &Bridge, event: &AnyEvent) {
    if let Some(SessionUpdateNotification {
        session_id,
        seq,
        update,
    }) = event.get()
    {
        let actor = bridge.state.session(session_id);
        let mut open = bridge.sessions.0.lock().await;
        // A closed session can still have updates on the way here. They belong
        // in a history that is open; without one, the log is read when asked.
        if actor.is_none() && !open.histories.contains_key(session_id.as_str()) {
            return;
        }
        let spoken = bridge
            .assistant
            .spoken
            .recognise(session_id.as_str(), update);
        let seq = seq.get();
        let history = match &actor {
            Some(actor) => open.history(bridge, actor).await.ok(),
            None => open
                .histories
                .get_mut(session_id.as_str())
                .map(|used| &mut used.history),
        };
        let Some(history) = history else {
            return;
        };
        if seq <= history.last_seq {
            return;
        }
        let mut events = Vec::new();
        history.spoken.extend(spoken);
        history.apply(seq, convert::now_ms(), update.clone(), &mut events);
        publish(bridge, session_id.as_str(), &events);
        if let Some(actor) = &actor
            && matches!(
                update,
                windagent_session_api::SessionUpdate::TurnStarted { .. }
            )
        {
            refresh(bridge, history, actor);
        }
    } else if let Some(update) = event.get::<windagent_orchestration_api::OrchUpdateNotification>()
    {
        // The first plan of a session gives it an orchestration run.
        let run_id = update.run_id.clone();
        let run = bridge
            .state
            .work
            .with_conn(|conn| windagent_orchestration::store::fetch_orch_run(conn, &run_id));
        if let Ok(Some(run)) = run
            && let Some(actor) = bridge.state.session(&run.coordinator_session_id)
        {
            let mut open = bridge.sessions.0.lock().await;
            if let Ok(history) = open.history(bridge, &actor).await
                && history.session.orchestration_run_id.is_none()
            {
                refresh(bridge, history, &actor);
            }
        }
    }
}

/// Marks an answer that a voice call reads aloud.
pub(super) async fn read_aloud(bridge: &Bridge, session_id: &str, item_id: &str) {
    bridge.assistant.spoken.mark(session_id, item_id);
    let Some(actor) = bridge.state.session(&session_id.into()) else {
        return;
    };
    let mut open = bridge.sessions.0.lock().await;
    let Ok(history) = open.history(bridge, &actor).await else {
        return;
    };
    let mut events = Vec::new();
    history.read_aloud(item_id, &mut events);
    publish(bridge, session_id, &events);
}

impl Open {
    /// The history of a session, read from its log when it is not open yet.
    async fn history(
        &mut self,
        bridge: &Bridge,
        actor: &Arc<SessionActor>,
    ) -> Result<&mut History> {
        self.clock += 1;
        let clock = self.clock;
        let id = actor.session.id().as_str().to_owned();
        if !self.histories.contains_key(&id) {
            let history = read(bridge, actor).await?;
            if self
                .published
                .remove(&id)
                .is_some_and(|published| published != history.last_seq)
            {
                bridge.hub.invalidate::<SessionTopic>(Some(&id));
            }
            self.make_room();
            self.histories.insert(id.clone(), Used { history, at: 0 });
        }
        let used = self.histories.get_mut(&id).expect("inserted above");
        used.at = clock;
        Ok(&mut used.history)
    }

    fn make_room(&mut self) {
        while self.histories.len() >= MAX_OPEN {
            let idle = self
                .histories
                .iter()
                .filter(|(_, used)| used.history.session.active_turn_id.is_none())
                .min_by_key(|(_, used)| used.at)
                .map(|(id, _)| id.clone());
            let Some(id) = idle else { return };
            if let Some(used) = self.histories.remove(&id) {
                self.published.insert(id, used.history.last_seq);
            }
        }
    }
}

async fn read(bridge: &Bridge, actor: &Arc<SessionActor>) -> Result<History> {
    actor.session.flush().await.map_err(domain_error)?;
    let session = Arc::clone(&actor.session);
    let replay = tokio::task::spawn_blocking(move || session.replay())
        .await
        .map_err(error::internal)?
        .map_err(domain_error)?;
    let mut session = describe(bridge, actor);
    session.created_ms = convert::time(replay.created_ms);
    session.updated_ms = session.created_ms;
    let mut history = History::new(session);
    history.spoken = bridge
        .assistant
        .spoken
        .of_session(actor.session.id().as_str());
    let mut events = Vec::new();
    for (item, at) in replay.updates {
        history.apply(item.seq.get(), at, item.update, &mut events);
        events.clear();
    }
    history.abandon_compaction(&mut events);
    refresh_quietly(bridge, &mut history, actor);
    Ok(history)
}

/// What the host knows about a session besides its log.
fn describe(bridge: &Bridge, actor: &SessionActor) -> Session {
    let session = &actor.session;
    let none = || convert::time(0);
    Session {
        session_id: session.id().as_str().into(),
        workspace_id: actor.workspace_id.as_str().into(),
        title: session.title().ok().and_then(title),
        mode: session.mode().map_or(SessionMode::Normal, convert::mode),
        model_ref: session
            .model_ref()
            .map_or_else(|_| auto(), convert::model_ref),
        execution: execution(bridge, session.id(), session.log_path()),
        permission: permission(actor.effective_permission()),
        max_workers: actor.config().max_workers,
        orchestration_run_id: orchestration_run(bridge, session.id()),
        active_turn_id: None,
        last_turn_state: None,
        parent_session_id: session
            .parent_session_id()
            .ok()
            .flatten()
            .map(|id| id.0.into()),
        created_ms: none(),
        updated_ms: none(),
    }
}

/// Takes over what changed outside the log. `true` when something did.
fn refresh_quietly(bridge: &Bridge, history: &mut History, actor: &SessionActor) -> bool {
    let old = &history.session;
    let session = Session {
        active_turn_id: old.active_turn_id.clone(),
        last_turn_state: old.last_turn_state,
        created_ms: old.created_ms,
        updated_ms: old.updated_ms,
        ..describe(bridge, actor)
    };
    let changed = session != *old;
    history.session = session;
    changed
}

fn refresh(bridge: &Bridge, history: &mut History, actor: &SessionActor) {
    if refresh_quietly(bridge, history, actor) {
        let event = SessionEvent::SessionUpdated(history.session.clone());
        publish(bridge, actor.session.id().as_str(), &[event]);
    }
}

fn publish(bridge: &Bridge, id: &str, events: &[SessionEvent]) {
    for event in events {
        bridge.hub.publish::<SessionTopic>(Some(id), event);
        if let SessionEvent::SessionUpdated(session) = event {
            bridge
                .hub
                .publish::<SessionsTopic>(None, &SessionsEvent::Updated(session.clone()));
        }
    }
}

fn auto() -> ModelRef {
    ModelRef {
        provider_id: "auto".into(),
        model_id: "auto".into(),
    }
}

/// The interface words a session without a name itself.
fn title(title: String) -> Option<String> {
    (!title.is_empty() && title != windagent_agent::session::UNTITLED).then_some(title)
}

fn permission(permission: SessionPermission) -> Permission {
    match permission {
        SessionPermission::Auto => Permission::Auto,
        SessionPermission::Ask => Permission::AskRisky,
        SessionPermission::ReadOnly => Permission::ReadOnly,
    }
}

/// The part of a request that the host keeps per session. `in_shared_vm`: the
/// agent runs inside the machine, where the host cannot refuse its tools.
fn config(
    permission: Option<Permission>,
    max_workers: Option<u32>,
    in_shared_vm: impl FnOnce() -> bool,
) -> Result<SessionConfig> {
    if max_workers == Some(0) {
        return Err(error::invalid(
            "max_workers",
            "Số worker phải từ 1 trở lên.",
        ));
    }
    if permission == Some(Permission::ReadOnly) && in_shared_vm() {
        return Err(error::unsupported(
            "permission",
            "Phiên chạy trong máy ảo dùng chung chưa có mức chỉ đọc.",
        ));
    }
    Ok(SessionConfig {
        permission: permission.map(|permission| match permission {
            Permission::Auto => SessionPermission::Auto,
            Permission::AskRisky => SessionPermission::Ask,
            Permission::ReadOnly => SessionPermission::ReadOnly,
        }),
        max_workers,
    })
}

fn execution(bridge: &Bridge, id: &windagent_types::SessionId, log_path: &Path) -> Execution {
    let own_machine = || bridge.state.vm.record(id.as_str()).is_some();
    if windagent_host_machines::vm::session::has_proxy_metadata(log_path) || own_machine() {
        Execution::Vm
    } else {
        Execution::Host
    }
}

fn orchestration_run(
    bridge: &Bridge,
    id: &windagent_types::SessionId,
) -> Option<windagent_api_v4::value::OrchestrationRunId> {
    let store = &bridge.state.work;
    store
        .with_conn(|conn| windagent_orchestration::store::find_orch_run_by_coordinator(conn, id))
        .ok()
        .flatten()
        .map(|run| run.id.0.into())
}

fn domain_error(
    error: windagent_agent_api::error::SessionError,
) -> windagent_api_v4::error::ApiError {
    error::from_code(error.code())
}

pub async fn actor(bridge: &Bridge, id: &str) -> Result<Arc<SessionActor>> {
    bridge
        .state
        .open_session(&id.into())
        .await
        .map_err(error::from_code)
}

/// The session as every client sees it now.
async fn current(bridge: &Bridge, id: &str) -> Result<Session> {
    let actor = actor(bridge, id).await?;
    bridge.settled().await;
    let mut open = bridge.sessions.0.lock().await;
    let history = open.history(bridge, &actor).await?;
    refresh(bridge, history, &actor);
    Ok(history.session.clone())
}

pub async fn turn(bridge: &Bridge, session_id: &str, turn_id: &str) -> Result<Turn> {
    let actor = actor(bridge, session_id).await?;
    bridge.settled().await;
    let mut open = bridge.sessions.0.lock().await;
    let history = open.history(bridge, &actor).await?;
    history
        .turn(turn_id)
        .cloned()
        .ok_or_else(|| error::internal(format!("turn {turn_id} is not in its session")))
}

/// Title of a session and one of its turns, right after the turn ended.
pub async fn ended(
    bridge: &Bridge,
    session_id: &str,
    turn_id: &str,
) -> Option<(Option<String>, Turn)> {
    let open = bridge.sessions.0.lock().await;
    let history = &open.histories.get(session_id)?.history;
    let turn = history.turn(turn_id)?.clone();
    Some((history.session.title.clone(), turn))
}

pub async fn cancelling(bridge: &Bridge, session_id: &str, turn_id: &str) {
    let mut open = bridge.sessions.0.lock().await;
    if let Some(used) = open.histories.get_mut(session_id) {
        let mut events = Vec::new();
        used.history.cancelling(turn_id, &mut events);
        publish(bridge, session_id, &events);
    }
}

/// The running turn of an open session and the tool behind one of its calls.
pub async fn asking(
    bridge: &Bridge,
    session_id: &str,
    call_id: &str,
) -> (Option<TurnId>, Option<String>) {
    let open = bridge.sessions.0.lock().await;
    open.histories.get(session_id).map_or((None, None), |used| {
        let tool = used.history.tool(call_id).map(str::to_owned);
        (used.history.session.active_turn_id.clone(), tool)
    })
}

pub fn page_size(limit: Option<u32>) -> usize {
    limit
        .map_or(DEFAULT_PAGE, |limit| limit as usize)
        .clamp(1, MAX_PAGE)
}

pub fn bad_cursor() -> windagent_api_v4::error::ApiError {
    error::invalid("cursor", "Vị trí trong danh sách không hợp lệ.")
}

async fn create(bridge: &Bridge, params: SessionCreateParams) -> Result<SessionCreateResult> {
    let execution = params.execution.map(convert::domain_execution);
    let mode = params.mode.map(convert::domain_mode);
    let config = config(params.permission, params.max_workers, || {
        let settings = bridge.state.settings_snapshot();
        conversation::planned_execution(&settings, mode, execution)
            == windagent_vm_api::SessionExecution::Vm
            && windagent_host_machines::vm::session::VmSessionManager::shared_sessions_enabled(
                &settings,
            )
    })?;
    let request = conversation::NewSession {
        workspace_id: params.workspace_id.0.into(),
        model_ref: convert::domain_model_ref(params.model_ref),
        title: params.title,
        mode,
        execution,
        host_permission_mode: None,
        vm: None,
    };
    let created = conversation::create(&bridge.state, request)
        .await
        .map_err(error::from_failure)?;
    let id = created.session_id.as_str();
    let actor = actor(bridge, id).await?;
    // Also when the host moved the session out of the machine: what the user
    // asked for goes before the mode the host picked.
    if config != SessionConfig::default() {
        actor.configure(config).map_err(error::from_code)?;
    }
    let mut open = bridge.sessions.0.lock().await;
    let history = open.history(bridge, &actor).await?;
    refresh_quietly(bridge, history, &actor);
    let session = history.session.clone();
    bridge
        .hub
        .publish::<SessionsTopic>(None, &SessionsEvent::Created(session.clone()));
    Ok(SessionCreateResult {
        session,
        fallback_reason: created.fallback_reason,
    })
}

async fn list(bridge: &Bridge, params: SessionListParams) -> Result<SessionListResult> {
    // The position is that of a session, not a number: the list moves while it is read.
    let after = params
        .cursor
        .as_ref()
        .map(|cursor| {
            let (updated, id) = cursor.as_str().split_once(':').ok_or_else(bad_cursor)?;
            let updated: i64 = updated.parse().map_err(|_| bad_cursor())?;
            Ok((updated, id.to_owned()))
        })
        .transpose()?;
    let state = &bridge.state;
    state.wait_journals().await;
    bridge.settled().await;
    let watermark = bridge.hub.watermark::<SessionsTopic>(None);
    let workspace_id = windagent_types::WorkspaceId::from(params.workspace_id.0);
    let loaded: Vec<_> = state
        .sessions
        .read()
        .map(|sessions| sessions.values().cloned().collect())
        .unwrap_or_default();
    for actor in loaded {
        if actor.workspace_id == workspace_id {
            actor.index_now().await;
        }
    }
    let query = params.query.filter(|query| !query.trim().is_empty());
    let rows = state
        .index
        .reader(move |reader| match &query {
            Some(query) => reader.sessions_matching(&workspace_id, query, 10_000),
            None => reader.sessions(&workspace_id),
        })
        .await
        .map_err(error::from_code)?;
    let limit = page_size(params.limit);
    let mut rows: Vec<_> = rows
        .into_iter()
        .filter(|row| {
            after.as_ref().is_none_or(|(updated, id)| {
                row.updated < *updated || (row.updated == *updated && row.id.as_str() > id.as_str())
            })
        })
        .take(limit + 1)
        .collect();
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next_cursor = rows
        .last()
        .filter(|_| more)
        .map(|row| Cursor::from(format!("{}:{}", row.updated, row.id)));
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(summary(bridge, row).await?);
    }
    Ok(SessionListResult {
        items,
        next_cursor,
        watermark,
    })
}

/// A session of the list. One that is not open is read from the index, plus
/// its mode, which only the log has.
async fn summary(bridge: &Bridge, row: SessionRow) -> Result<Session> {
    if let Some(used) = bridge
        .sessions
        .0
        .lock()
        .await
        .histories
        .get(row.id.as_str())
    {
        return Ok(used.history.session.clone());
    }
    let id = row.id.clone();
    let turns = bridge
        .state
        .index
        .reader(move |reader| reader.turns(&id))
        .await
        .map_err(error::from_code)?;
    let last_turn_state = turns
        .last()
        .and_then(|turn| serde_json::from_value(json!(turn.state)).ok())
        .map(convert::turn_state);
    let path = row.log_path.clone();
    let mode = tokio::task::spawn_blocking(move || last_mode(Path::new(&path)))
        .await
        .map_err(error::internal)?;
    let model = row.model_ref.split_once('/');
    let own = bridge
        .state
        .session_config
        .load(&row.id)
        .map_err(error::internal)?;
    Ok(Session {
        workspace_id: row.workspace_id.0.into(),
        title: title(row.title),
        mode,
        model_ref: model.map_or_else(auto, |(provider, model)| ModelRef {
            provider_id: provider.into(),
            model_id: model.into(),
        }),
        execution: execution(bridge, &row.id, Path::new(&row.log_path)),
        permission: permission(own.permission.unwrap_or_else(|| {
            let settings = bridge.state.settings_snapshot();
            settings.host_permission_mode.unwrap_or_default().into()
        })),
        max_workers: own.max_workers,
        orchestration_run_id: orchestration_run(bridge, &row.id),
        active_turn_id: None,
        last_turn_state,
        parent_session_id: row.parent_session_id.map(|id| id.0.into()),
        created_ms: convert::time(row.created),
        updated_ms: convert::time(row.updated),
        session_id: row.id.0.into(),
    })
}

/// Mode that the last `mode_changed` record of a log set.
fn last_mode(path: &Path) -> SessionMode {
    let find = || {
        let text = std::fs::read_to_string(path).ok()?;
        text.lines()
            .rev()
            .filter(|line| line.contains("\"mode_changed\""))
            .find_map(|line| {
                let record: Value = serde_json::from_str(line).ok()?;
                (record["type"] == "mode_changed").then_some(())?;
                serde_json::from_value(record["payload"]["mode"].clone()).ok()
            })
    };
    find().map_or(SessionMode::Normal, convert::mode)
}

async fn get(bridge: &Bridge, params: SessionGetParams) -> Result<SessionGetResult> {
    let before = params
        .cursor
        .as_ref()
        .map(|cursor| cursor.as_str().parse().map_err(|_| bad_cursor()))
        .transpose()?;
    let id = params.session_id.as_str();
    let actor = actor(bridge, id).await?;
    bridge.settled().await;
    let mut open = bridge.sessions.0.lock().await;
    let history = open.history(bridge, &actor).await?;
    let page = history.page(before, page_size(params.limit));
    Ok(SessionGetResult {
        session: history.session.clone(),
        items: page.items,
        turns: page.turns,
        todos: history.todos.clone(),
        next_cursor: page.before.map(|seq| Cursor::from(seq.to_string())),
        watermark: bridge.hub.watermark::<SessionTopic>(Some(id)),
    })
}

async fn resume(bridge: &Bridge, params: SessionResumeParams) -> Result<SessionResumeResult> {
    let session_id = params.session_id.0;
    let resumed = conversation::turn::resume(
        &bridge.state,
        &session_id.as_str().into(),
        params.turn_id.0.into(),
    )
    .await
    .map_err(error::from_failure)?;
    let turn = turn(bridge, &session_id, resumed.as_str()).await?;
    Ok(SessionResumeResult { turn })
}

async fn compact(bridge: &Arc<Bridge>, params: SessionIdParams) -> Result<JobAccepted> {
    let id = params.session_id.0;
    // A session that does not exist is refused now, not by the job.
    actor(bridge, &id).await?;
    let worker = Arc::clone(bridge);
    Ok(bridge
        .jobs
        .start::<SessionCompact, _, _>("Tóm tắt phiên", |mut handle| async move {
            let session_id = windagent_types::SessionId::from(id.as_str());
            let done = {
                let compact = conversation::compact(&worker.state, &session_id);
                tokio::select! {
                    done = compact => done.map(|()| Empty {}).map_err(error::from_failure),
                    () = handle.cancelled() => Ok(Empty {}),
                }
            };
            worker.settled().await;
            let mut open = worker.sessions.0.lock().await;
            if let Some(used) = open.histories.get_mut(&id) {
                let mut events = Vec::new();
                used.history.abandon_compaction(&mut events);
                publish(&worker, &id, &events);
            }
            done
        }))
}

async fn delete(bridge: &Bridge, params: SessionIdParams) -> Result<Empty> {
    let id = params.session_id.0;
    let workspace_id = actor(bridge, &id).await?.workspace_id.0.clone();
    conversation::delete(&bridge.state, &id.as_str().into())
        .await
        .map_err(error::from_failure)?;
    bridge.settled().await;
    let mut open = bridge.sessions.0.lock().await;
    open.histories.remove(&id);
    open.published.remove(&id);
    bridge.assistant.spoken.forget_session(&id);
    bridge.hub.publish::<SessionsTopic>(
        None,
        &SessionsEvent::Deleted {
            session_id: id.into(),
            workspace_id: workspace_id.into(),
        },
    );
    Ok(Empty {})
}

async fn rename(bridge: &Bridge, params: SessionRenameParams) -> Result<Session> {
    conversation::rename(
        &bridge.state,
        &params.session_id.as_str().into(),
        &params.title,
    )
    .await
    .map_err(error::from_failure)?;
    current(bridge, params.session_id.as_str()).await
}

async fn set_mode(bridge: &Bridge, params: SessionModeSetParams) -> Result<Session> {
    conversation::set_mode(
        &bridge.state,
        &params.session_id.as_str().into(),
        convert::domain_mode(params.mode),
    )
    .await
    .map_err(error::from_failure)?;
    current(bridge, params.session_id.as_str()).await
}

async fn configure(bridge: &Bridge, params: SessionConfigSetParams) -> Result<Session> {
    let id = params.session_id.as_str();
    let actor = actor(bridge, id).await?;
    // Everything is checked before anything changes.
    let config = config(params.permission, params.max_workers, || {
        windagent_host_machines::vm::session::has_proxy_metadata(actor.session.log_path())
    })?;
    if let Some(model) = params.model_ref {
        conversation::set_model(&bridge.state, &id.into(), &convert::domain_model_ref(model))
            .await
            .map_err(error::from_failure)?;
    }
    if config != SessionConfig::default() {
        actor.configure(config).map_err(error::from_code)?;
    }
    current(bridge, id).await
}

async fn execute(bridge: &Bridge, params: PlanExecuteParams) -> Result<PlanExecuteResult> {
    let request = windagent_session_api::PlanExecuteParams {
        session_id: params.session_id.0.into(),
        target: windagent_session_api::PlanTarget {
            kind: match params.kind {
                PlanKind::Plan => windagent_session_api::PlanTargetKind::Plan,
                PlanKind::Spec => windagent_session_api::PlanTargetKind::Spec,
            },
            id: params.id,
        },
        task_id: params.task_id,
        place: convert::domain_place(params.place),
    };
    let started = conversation::plan::execute(&bridge.state, request)
        .await
        .map_err(error::from_failure)?;
    let id = started.session_id.as_str();
    Ok(PlanExecuteResult {
        session: current(bridge, id).await?,
        turn: turn(bridge, id, started.turn_id.as_str()).await?,
    })
}

async fn spec(bridge: &Bridge, params: &SpecGetParams) -> Result<Spec> {
    let spec = conversation::plan::spec(
        &bridge.state,
        &params.workspace_id.as_str().into(),
        &params.spec_id,
    )
    .await
    .map_err(error::from_failure)?;
    Ok(Spec {
        spec_id: spec.spec_id,
        requirements_path: spec.requirements_path,
        design_path: spec.design_path,
        tasks_path: spec.tasks_path,
        tasks: convert::spec_tasks(spec.tasks),
    })
}

async fn update_task(bridge: &Bridge, params: SpecTaskUpdateParams) -> Result<Spec> {
    conversation::plan::update_task(
        &bridge.state,
        &params.workspace_id.as_str().into(),
        &params.spec_id,
        &params.task_id,
        convert::domain_task_status(params.status),
    )
    .await
    .map_err(error::from_failure)?;
    let params = SpecGetParams {
        workspace_id: params.workspace_id,
        spec_id: params.spec_id,
    };
    spec(bridge, &params).await
}
