//! One loaded chat session: the single writer of its event log and the bridge
//! between the agent runtime and the notifications (DES-G3-005).

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use futures_util::future::BoxFuture;
use tokio::task::JoinHandle;
use windagent_agent::session::UNTITLED;
use windagent_agent::session::{Session, SessionLoadParams, SessionParams};
use windagent_agent_api::sink::{NoopWorkspaceSink, UpdateSink};
use windagent_session_api::log::SessionKind;
use windagent_session_api::{ContentBlock, SessionMode, SessionUpdate, SessionUpdateNotification};
use windagent_session_store::index::SessionRow;
use windagent_session_store::read_log;
use windagent_text::clip_chars;
use windagent_types::{ErrorCode, SessionId, TurnId, WorkspaceId};
use windagent_workspace::Workspace;

use super::WorkspaceActor;
use crate::sessions::Sessions;
use windagent_host_base::models::{context_window_of, protocol_of};
use windagent_host_base::session_config::{SessionConfig, SessionPermission};

/// `WINDAGENT_TEMPERATURE` (P5.4): mẫu nhiệt sampling cho phiên tạo qua
/// đường này; unset/không hợp lệ = `None` (mặc định của provider, hành vi
/// hiện tại của phiên tương tác).
const TEMPERATURE_ENV: &str = "WINDAGENT_TEMPERATURE";

fn parse_temperature(raw: &str) -> Option<f32> {
    let value: f32 = raw.trim().parse().ok()?;
    (value.is_finite() && (0.0..=2.0).contains(&value)).then_some(value)
}

fn temperature_from_env() -> Option<f32> {
    let raw = std::env::var(TEMPERATURE_ENV).ok()?;
    match parse_temperature(&raw) {
        Some(value) => Some(value),
        None => {
            eprintln!(
                "windagent-runtime-host: ignoring invalid {TEMPERATURE_ENV}={raw:?} (expected 0..=2)"
            );
            None
        }
    }
}

/// Nhiệt độ của phiên sắp tạo: giá trị env, trừ con sub-agent mode Plan
/// (reviewer/`spawn_agent(mode:"plan")`) bị ép 0.0 — chỉ khi env opt-in có
/// mặt, để phiên tương tác giữ nguyên hành vi cũ khi env unset.
fn temperature_for(kind: SessionKind, mode: Option<SessionMode>) -> Option<f32> {
    let env_temp = temperature_from_env()?;
    if kind == SessionKind::Subagent && mode == Some(SessionMode::Plan) {
        Some(0.0)
    } else {
        Some(env_temp)
    }
}

/// Longest title taken from a message.
const MAX_FIRST_TITLE: usize = 60;

/// Protocol sink for one session. Writes nothing to disk itself: the agent
/// session owns the log, this only forwards notifications and wakes the
/// projection.
pub struct HostUpdateSink {
    pub state: Arc<Sessions>,
}

impl UpdateSink for HostUpdateSink {
    fn send<'a>(&'a self, notification: SessionUpdateNotification) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let SessionUpdate::ModelCallStarted { call_id, .. } = &notification.update
                && let Ok(mut calls) = self.state.usage_calls.lock()
            {
                calls.insert(call_id.clone(), notification.session_id.clone());
            }
            self.state.events.emit(notification.clone()).await;
            if let Some(actor) = self.state.session(&notification.session_id) {
                actor.notify_index();
            }
        })
    }
}

/// One loaded session: single writer of its log, owns the running turn task.
pub struct SessionActor {
    pub state: Arc<Sessions>,
    pub session: Arc<Session>,
    /// The folder itself, for host work the session's own view does not offer.
    pub workspace: Arc<Workspace>,
    pub workspace_id: WorkspaceId,
    prompt_ids: Mutex<HashMap<String, TurnId>>,
    /// Kết quả đã trả cho từng `client_request_id` của `session/steer` (G6 V6-B).
    steer_ids: Mutex<HashMap<String, bool>>,
    /// Cấu hình riêng của phiên, giữ qua lần khởi động lại host.
    config: Mutex<SessionConfig>,
    index_notify: Arc<tokio::sync::Notify>,
    indexer: Mutex<Option<JoinHandle<()>>>,
    last_indexed: Arc<AtomicU64>,
}

impl SessionActor {
    pub async fn create(
        state: Arc<Sessions>,
        workspace: Arc<WorkspaceActor>,
        model_ref: windagent_types::ModelRef,
        title: Option<String>,
        mode: Option<SessionMode>,
    ) -> Result<Arc<Self>, ErrorCode> {
        let log_dir = workspace.session_log_dir()?;
        Self::create_in(
            state,
            Arc::clone(&workspace.workspace),
            model_ref,
            title,
            SessionKind::Main,
            None,
            log_dir,
            None,
            mode,
            None,
        )
        .await
    }

    /// Like [`Self::create`], installing the company context before MCP
    /// session wiring so employee connector scopes resolve from the first
    /// server connection (Phase 8, shared-isolation company runs).
    pub async fn create_with_context(
        state: Arc<Sessions>,
        workspace: Arc<WorkspaceActor>,
        model_ref: windagent_types::ModelRef,
        title: Option<String>,
        mode: Option<SessionMode>,
        company_context: windagent_agent::session::CompanyContext,
    ) -> Result<Arc<Self>, ErrorCode> {
        let log_dir = workspace.session_log_dir()?;
        Self::create_in(
            state,
            Arc::clone(&workspace.workspace),
            model_ref,
            title,
            SessionKind::Main,
            None,
            log_dir,
            None,
            mode,
            Some(company_context),
        )
        .await
    }

    /// Creates a session for the shared-isolation company path, installing
    /// `company_context` before MCP wiring when present.
    pub async fn create_with_optional_context(
        state: Arc<Sessions>,
        workspace: Arc<WorkspaceActor>,
        model_ref: windagent_types::ModelRef,
        title: Option<String>,
        mode: Option<SessionMode>,
        company_context: Option<windagent_agent::session::CompanyContext>,
    ) -> Result<Arc<Self>, ErrorCode> {
        match company_context {
            Some(company_context) => {
                Self::create_with_context(state, workspace, model_ref, title, mode, company_context)
                    .await
            }
            None => Self::create(state, workspace, model_ref, title, mode).await,
        }
    }

    /// Creates a sub-agent child session: own log, own notification stream and
    /// index rows, with `parent_session_id` set (DES-G3-033).
    #[allow(clippy::too_many_arguments)]
    pub async fn create_child(
        state: Arc<Sessions>,
        workspace: Arc<Workspace>,
        model_ref: windagent_types::ModelRef,
        title: Option<String>,
        parent_session_id: SessionId,
        log_dir: Option<PathBuf>,
        record_workspace_id: Option<windagent_types::WorkspaceId>,
        mode: Option<SessionMode>,
        company_context: Option<windagent_agent::session::CompanyContext>,
    ) -> Result<Arc<Self>, ErrorCode> {
        Self::create_in(
            state,
            workspace,
            model_ref,
            title,
            SessionKind::Subagent,
            Some(parent_session_id),
            log_dir,
            record_workspace_id,
            mode,
            company_context,
        )
        .await
    }

    /// Creates a background-run session directly on an execution workspace
    /// (a run worktree) while recording it under the main workspace, so the
    /// log stays loadable after the worktree is removed (DES-G5-306).
    #[allow(clippy::too_many_arguments)]
    pub async fn create_background(
        state: Arc<Sessions>,
        workspace: Arc<Workspace>,
        model_ref: windagent_types::ModelRef,
        title: Option<String>,
        mode: Option<SessionMode>,
        log_dir: Option<PathBuf>,
        record_workspace_id: Option<windagent_types::WorkspaceId>,
    ) -> Result<Arc<Self>, ErrorCode> {
        Self::create_in(
            state,
            workspace,
            model_ref,
            title,
            SessionKind::Main,
            None,
            log_dir,
            record_workspace_id,
            mode,
            None,
        )
        .await
    }

    /// Like [`Self::create_background`], installing the company context
    /// before MCP session wiring so connector-scoped credentials resolve for
    /// the employee from the very first server connection (Phase 8).
    #[allow(clippy::too_many_arguments)]
    pub async fn create_background_with_context(
        state: Arc<Sessions>,
        workspace: Arc<Workspace>,
        model_ref: windagent_types::ModelRef,
        title: Option<String>,
        mode: Option<SessionMode>,
        log_dir: Option<PathBuf>,
        record_workspace_id: Option<windagent_types::WorkspaceId>,
        company_context: windagent_agent::session::CompanyContext,
    ) -> Result<Arc<Self>, ErrorCode> {
        Self::create_in(
            state,
            workspace,
            model_ref,
            title,
            SessionKind::Main,
            None,
            log_dir,
            record_workspace_id,
            mode,
            Some(company_context),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn create_in(
        state: Arc<Sessions>,
        workspace: Arc<Workspace>,
        model_ref: windagent_types::ModelRef,
        title: Option<String>,
        kind: SessionKind,
        parent_session_id: Option<SessionId>,
        log_dir: Option<PathBuf>,
        record_workspace_id: Option<windagent_types::WorkspaceId>,
        mode: Option<SessionMode>,
        company_context: Option<windagent_agent::session::CompanyContext>,
    ) -> Result<Arc<Self>, ErrorCode> {
        let settings = state.settings_snapshot();
        let sink = Arc::new(HostUpdateSink {
            state: Arc::clone(&state),
        });
        let session = Session::create(SessionParams {
            services: crate::sessions::services(),
            workspace: workspace.clone(),
            model_ref: model_ref.clone(),
            title,
            kind,
            parent_session_id,
            sink,
            workspace_sink: Arc::new(NoopWorkspaceSink),
            log_path: None,
            log_dir,
            record_workspace_id,
            context_window: Some(context_window_of(&state, &model_ref)),
            max_steps: Some(settings.max_steps.get() as usize),
            summary_model: settings.summary_model.clone(),
            mode,
            context: settings.context.clone(),
        })
        .await
        .map_err(|error| error.code())?;
        if let Some(protocol) = protocol_of(&state, &model_ref) {
            session
                .set_protocol(protocol)
                .map_err(|error| error.code())?;
        }
        if let Some(temperature) = temperature_for(kind, mode) {
            session.set_temperature(Some(temperature));
        }
        wire(&state, &session, &workspace, &settings, company_context).await?;
        if kind == SessionKind::Main {
            offer_checkpoints(&state, &session, &workspace);
        }
        let actor = Arc::new(Self {
            state,
            session,
            workspace_id: workspace.id().clone(),
            workspace,
            prompt_ids: Mutex::new(HashMap::new()),
            steer_ids: Mutex::new(HashMap::new()),
            config: Mutex::new(SessionConfig::default()),
            index_notify: Arc::new(tokio::sync::Notify::new()),
            indexer: Mutex::new(None),
            last_indexed: Arc::new(AtomicU64::new(0)),
        });
        actor.index_now().await;
        actor.start_indexer();
        Ok(actor)
    }

    pub async fn load(
        state: Arc<Sessions>,
        workspace: Arc<WorkspaceActor>,
        row: SessionRow,
    ) -> Result<Arc<Self>, ErrorCode> {
        Self::load_with_options(state, workspace, row, false).await
    }

    /// Như [`Self::load`], nhưng cho phép giữ nguyên lượt đang `Running` cho
    /// phiên máy ảo dùng chung sắp gắn lại qua `VmSessionProxy` (G7 P5).
    pub async fn load_with_options(
        state: Arc<Sessions>,
        workspace: Arc<WorkspaceActor>,
        row: SessionRow,
        preserve_running_turns: bool,
    ) -> Result<Arc<Self>, ErrorCode> {
        Self::load_with_recorded_workspace(state, workspace, row, preserve_running_turns, None)
            .await
    }

    /// Như [`Self::load_with_options`], nhưng `recorded_workspace` là id mà
    /// `session_created` trong log phải mang (`None` = id của `workspace`).
    /// Dùng khi chạy tiếp phiên con worktree (log ghi workspace chính, phiên
    /// chạy trong checkout worktree).
    pub async fn load_with_recorded_workspace(
        state: Arc<Sessions>,
        workspace: Arc<WorkspaceActor>,
        row: SessionRow,
        preserve_running_turns: bool,
        recorded_workspace: Option<windagent_types::WorkspaceId>,
    ) -> Result<Arc<Self>, ErrorCode> {
        let settings = state.settings_snapshot();
        let sink = Arc::new(HostUpdateSink {
            state: Arc::clone(&state),
        });
        let session = Session::load_with_recorded_workspace(
            SessionLoadParams {
                services: crate::sessions::services(),
                log_path: PathBuf::from(&row.log_path),
                workspace: workspace.workspace.clone(),
                sink,
                workspace_sink: Arc::new(NoopWorkspaceSink),
            },
            preserve_running_turns,
            recorded_workspace,
        )
        .await
        .map_err(|error| error.code())?;
        if let Ok(model) = session.model_ref() {
            if let Some(protocol) = protocol_of(&state, &model) {
                session
                    .set_protocol(protocol)
                    .map_err(|error| error.code())?;
            }
            session.set_context_window(context_window_of(&state, &model));
            let _ = session.set_context_settings(settings.context.clone());
            let _ = session.set_summary_model(settings.summary_model.clone());
        }
        session.set_max_steps(settings.max_steps.get() as usize);
        let _ = session.restore_reviews();
        wire(&state, &session, &workspace.workspace, &settings, None).await?;
        if session.kind().is_ok_and(|kind| kind == SessionKind::Main) {
            offer_checkpoints(&state, &session, &workspace.workspace);
        }
        let actor = Arc::new(Self {
            state,
            session,
            workspace_id: workspace.workspace.id().clone(),
            workspace: Arc::clone(&workspace.workspace),
            prompt_ids: Mutex::new(HashMap::new()),
            steer_ids: Mutex::new(HashMap::new()),
            config: Mutex::new(SessionConfig::default()),
            index_notify: Arc::new(tokio::sync::Notify::new()),
            indexer: Mutex::new(None),
            last_indexed: Arc::new(AtomicU64::new(0)),
        });
        let config = actor
            .state
            .work
            .with_conn(|conn| {
                Ok(windagent_host_base::session_config::load(
                    conn,
                    actor.session.id(),
                )?)
            })
            .map_err(|_| ErrorCode::Internal)?;
        actor.apply_config(config);
        actor.index_now().await;
        Ok(actor)
    }

    /// A session that nobody has named takes the start of its first message.
    pub async fn name_after(&self, message: &[ContentBlock]) -> Result<(), ErrorCode> {
        let unnamed = self
            .session
            .title()
            .is_ok_and(|title| title.is_empty() || title == UNTITLED);
        let words: Vec<&str> = message
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text } => Some(text.split_whitespace()),
                _ => None,
            })
            .flatten()
            .collect();
        if !unnamed || words.is_empty() {
            return Ok(());
        }
        self.session
            .rename(&clip_chars(&words.join(" "), MAX_FIRST_TITLE))
            .await
            .map_err(|error| error.code())
    }

    /// Saves the given fields, then applies them; the others stay. A running
    /// turn meets the new permission at its next tool call.
    pub fn configure(&self, change: SessionConfig) -> Result<(), ErrorCode> {
        let config = self.config().with(change);
        self.state
            .work
            .with_conn(|conn| {
                Ok(windagent_host_base::session_config::save(
                    conn,
                    self.session.id(),
                    config,
                )?)
            })
            .map_err(|_| ErrorCode::Internal)?;
        self.apply_config(config);
        // More workers may be allowed to start now.
        if let Some(hooks) = self.state.hooks() {
            hooks.session_configured();
        }
        Ok(())
    }

    fn apply_config(&self, config: SessionConfig) {
        if let Ok(mut slot) = self.config.lock() {
            *slot = config;
        }
        if let Some(permission) = config.permission {
            self.session
                .set_read_only(permission == SessionPermission::ReadOnly);
            windagent_host_base::safety::install_with_mode(
                &self.session,
                self.state.models(),
                Some(permission.host_mode()),
            );
        }
    }

    #[must_use]
    pub fn config(&self) -> SessionConfig {
        self.config.lock().map(|config| *config).unwrap_or_default()
    }

    #[must_use]
    pub fn effective_permission(&self) -> SessionPermission {
        self.config().permission.unwrap_or_else(|| {
            self.state
                .settings_snapshot()
                .host_permission_mode
                .unwrap_or_default()
                .into()
        })
    }

    pub fn notify_index(&self) {
        self.index_notify.notify_one();
    }

    pub fn start_indexer(self: &Arc<Self>) {
        let Ok(mut slot) = self.indexer.lock() else {
            return;
        };
        if slot.is_some() {
            return;
        }
        let actor = Arc::clone(self);
        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = actor.index_notify.notified() => {}
                    () = tokio::time::sleep(Duration::from_millis(300)) => {}
                    () = actor.state.shutdown.cancelled() => break,
                }
                actor.index_now().await;
            }
        });
        *slot = Some(handle);
    }

    fn stop_indexer(&self) {
        if let Ok(mut slot) = self.indexer.lock()
            && let Some(handle) = slot.take()
        {
            handle.abort();
        }
    }

    /// Flushes the batch writer and projects new events into the index.
    /// Returns `false` when the projection could not run (log flush failed or
    /// the index is not ready yet), so shutdown can decide whether the index
    /// is durably caught up.
    pub async fn index_now(&self) -> bool {
        if self.session.flush().await.is_err() {
            return false;
        }
        let Some(access) = self.state.index.try_access().await else {
            return false;
        };
        let path = self.session.log_path().to_path_buf();
        let last = self.last_indexed.load(Ordering::SeqCst);
        let read = tokio::task::spawn_blocking(move || read_log(&path)).await;
        let Ok(Ok(read)) = read else {
            return false;
        };
        let mut max = last;
        let mut ok = true;
        for record in read.events {
            if record.seq <= last {
                continue;
            }
            max = max.max(record.seq);
            if access
                .writer
                .submit(self.session.log_path(), record)
                .is_err()
            {
                ok = false;
                break;
            }
        }
        self.last_indexed.store(max, Ordering::SeqCst);
        if access.writer.flush().is_err() {
            ok = false;
        }
        ok
    }

    /// Requests cancellation of the running turn and waits up to 1.5 s for it
    /// to close (cooperative; the process deadline is enforced by shutdown).
    pub async fn cancel_running(&self) {
        self.stop_running(false).await;
    }

    /// Host shutdown: the running turn ends `interrupted` and stays resumable.
    pub async fn interrupt_running(&self) {
        self.stop_running(true).await;
    }

    async fn stop_running(&self, shutdown: bool) {
        let Ok(Some(turn_id)) = self.session.active_turn() else {
            return;
        };
        let _ = if shutdown {
            self.session.interrupt_for_shutdown(Some(&turn_id)).await
        } else {
            self.session.cancel(Some(&turn_id)).await
        };
        let deadline = Instant::now() + Duration::from_millis(1750);
        while Instant::now() < deadline {
            match self.session.active_turn() {
                Ok(Some(current)) if current == turn_id => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                _ => break,
            }
        }
    }

    pub async fn flush(&self) {
        let _ = self.session.flush().await;
    }

    pub async fn close(&self) {
        self.close_session(true).await;
    }

    pub async fn close_aborted(&self) {
        self.close_session(false).await;
    }

    async fn close_session(&self, run_end_hook: bool) {
        if let Some(hooks) = self.state.hooks() {
            hooks.session_closing(self.session.id());
        }
        self.stop_indexer();
        if run_end_hook {
            self.session.fire_session_end_hook().await;
        }
        self.state.browser.stop_session(self.session.id()).await;
        self.state
            .supervisor
            .stop_session(self.session.id().as_str());
        let _ = self.session.flush().await;
        let _ = self.session.close_without_hook().await;
    }

    pub fn remember_prompt(&self, client_request_id: &str, turn_id: &TurnId) {
        if let Ok(mut ids) = self.prompt_ids.lock() {
            ids.insert(client_request_id.to_string(), turn_id.clone());
        }
    }

    pub fn remembered_turn(&self, client_request_id: &str) -> Option<TurnId> {
        self.prompt_ids
            .lock()
            .ok()
            .and_then(|ids| ids.get(client_request_id).cloned())
    }

    /// Chạy `steer` đúng một lần cho mỗi `client_request_id` (G6 V6-B): giữ
    /// khóa bảng id suốt lời gọi (đồng bộ, không await) để hai yêu cầu trùng
    /// id chạy song song không cùng xếp hàng chỉ dẫn. Lần lặp lại trả kết quả
    /// đầu tiên; lỗi không được ghi nhớ.
    pub fn steer_once<E>(
        &self,
        client_request_id: &str,
        steer: impl FnOnce() -> Result<bool, E>,
    ) -> Result<bool, E> {
        let mut ids = self
            .steer_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(accepted) = ids.get(client_request_id) {
            return Ok(*accepted);
        }
        let accepted = steer()?;
        ids.insert(client_request_id.to_string(), accepted);
        Ok(accepted)
    }

    pub fn remembered_steer(&self, client_request_id: &str) -> Option<bool> {
        self.steer_ids
            .lock()
            .ok()
            .and_then(|ids| ids.get(client_request_id).copied())
    }

    pub fn remember_steer(&self, client_request_id: &str, accepted: bool) {
        if let Ok(mut ids) = self.steer_ids.lock() {
            ids.insert(client_request_id.to_string(), accepted);
        }
    }
}

impl Drop for SessionActor {
    fn drop(&mut self) {
        self.stop_indexer();
    }
}

/// Gives a new or loaded session what the host has: model access, browser,
/// language servers, hooks, MCP, the policy, and the tools of the modules above.
async fn wire(
    state: &Arc<Sessions>,
    session: &Arc<Session>,
    workspace: &Arc<Workspace>,
    settings: &windagent_setting_api::HostSettings,
    company_context: Option<windagent_agent::session::CompanyContext>,
) -> Result<(), ErrorCode> {
    session.set_command_timeout_s(settings.command_timeout_s.get());
    if let Some(budget) = state.agent_stream_retry_budget {
        session.set_stream_retry_budget(budget);
    }
    session.set_web_search_settings(settings.web_search.clone());
    session.set_skills_settings(settings.skills.clone());
    session.set_models(Arc::clone(&state.gateway) as _);
    session.set_browser_settings(settings.browser.clone());
    session.set_browser(state.browser.shared());
    session.set_web_search(Arc::clone(&state.web_search));
    session.set_lsp_service(state.lsp.clone());
    let browser_enabled = settings
        .browser
        .as_ref()
        .is_none_or(|browser| browser.enabled);
    let _ = session.set_browser_enabled(browser_enabled);
    let memory_enabled = settings.memory.as_ref().is_none_or(|memory| memory.enabled);
    session.set_memory_enabled(memory_enabled);
    if let Some(hooks) = state.hooks() {
        hooks.equip(session, workspace, settings)?;
    }
    state
        .extension
        .workspace_skills_changed(workspace.id(), workspace.display_root())
        .await;
    session.set_tool_hook_runner(Arc::new(super::hooks::SessionHookRunner::new(
        Arc::clone(&state.extension),
        workspace.id().clone(),
        workspace.display_root().to_path_buf(),
        session,
    )));
    if let Some(company_context) = company_context {
        session.set_company_context(company_context);
    }
    windagent_host_base::safety::install(session, state.models());
    apply_user_rules(session, settings);
    super::mcp::wire_session(state.extension.mcp(), session).await;
    Ok(())
}

fn offer_checkpoints(state: &Sessions, session: &Session, workspace: &Arc<Workspace>) {
    session.set_checkpoint_service(Arc::new(
        windagent_host_base::checkpoints::HostCheckpointService {
            state: Arc::downgrade(state.base()),
            manager: Arc::clone(&state.checkpoints),
            workspace: Arc::clone(workspace),
        },
    ));
}

/// Applies user-configured deny rules from settings onto a session while
/// preserving the MCP-specific fields already synced by the host.
pub fn apply_user_rules(
    session: &windagent_agent::session::Session,
    settings: &windagent_setting_api::HostSettings,
) {
    if let Ok(mut rules) = session.rules() {
        rules.deny_path_globs = settings.deny_path_globs.clone();
        rules.deny_command_prefixes = settings.deny_command_prefixes.clone();
        let _ = session.set_rules(rules);
    }
}

#[cfg(test)]
mod tests {
    use super::parse_temperature;

    #[test]
    fn temperature_parse_validates_range() {
        assert_eq!(parse_temperature("0"), Some(0.0));
        assert_eq!(parse_temperature("0.7"), Some(0.7));
        assert_eq!(parse_temperature(" 2 "), Some(2.0));
        assert_eq!(parse_temperature("2.5"), None);
        assert_eq!(parse_temperature("-1"), None);
        assert_eq!(parse_temperature("NaN"), None);
        assert_eq!(parse_temperature("inf"), None);
        assert_eq!(parse_temperature(""), None);
        assert_eq!(parse_temperature("hot"), None);
    }
}
