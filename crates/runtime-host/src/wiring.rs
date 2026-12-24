//! What sub-agents, orchestration, virtual machines and memory add to every
//! chat session.

use std::path::Path;
use std::sync::{Arc, Weak};

use futures_util::future::BoxFuture;
use windagent_agent::Session;
use windagent_agent::tool_api::session::GuiRecorder;
use windagent_agent_api::GuiStep;
use windagent_setting_api::HostSettings;
use windagent_types::{ErrorCode, SessionId, TurnId};
use windagent_workspace::Workspace;

use crate::sessions::{SessionActor, SessionHooks};
use crate::state::{HostState, spawn_turn};
use crate::vm::activity;

/// Holds the host weakly: the host owns the sessions layer that owns this.
pub(crate) struct HostWiring(pub(crate) Weak<HostState>);

impl SessionHooks for HostWiring {
    fn equip(
        &self,
        session: &Arc<Session>,
        workspace: &Arc<Workspace>,
        settings: &HostSettings,
    ) -> Result<(), ErrorCode> {
        let state = self.0.upgrade().ok_or(ErrorCode::Internal)?;
        crate::ports::code::install(session, &state, workspace, settings);
        session.set_gui_recorder(Arc::new(GuiLog(self.0.clone())));
        session
            .set_subagent_service(crate::subagents::HostSubagents::new(&state))
            .map_err(|error| error.code())?;
        if settings.effective_orchestration_enabled() {
            session
                .set_orchestration_service(
                    crate::orchestration::service::HostOrchestrationService::new(&state),
                )
                .map_err(|error| error.code())?;
        }
        Ok(())
    }

    fn runs_in_shared_vm(&self, log_path: &Path) -> bool {
        crate::vm::session::has_proxy_metadata(log_path)
    }

    fn session_loaded<'a>(
        &'a self,
        actor: &'a Arc<SessionActor>,
        in_shared_vm: bool,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let Some(state) = self.0.upgrade() else {
                return;
            };
            if in_shared_vm {
                // G7 P5: phiên máy ảo dùng chung — gắn lại proxy + bù sự kiện (không hủy lượt).
                if let Err(error) = state.vm_sessions.reattach_session(&state, actor).await {
                    eprintln!(
                        "windagent-runtime-host: gắn lại proxy máy ảo dùng chung cho phiên {} lỗi: {error}",
                        actor.session.id().as_str()
                    );
                }
            } else {
                // G6: phiên cũ có máy ảo riêng thì gắn lại backend (không boot lại VM).
                state.vm.attach_loaded_session(&state, actor).await;
            }
        })
    }

    fn session_configured(&self) {
        // More workers may be allowed to start now.
        if let Some(state) = self.0.upgrade() {
            state.on_parallel_slot_freed();
        }
    }

    fn session_closing(&self, id: &SessionId) {
        if let Some(state) = self.0.upgrade() {
            state.memory.session_busy(id);
        }
    }

    fn turn_starting(&self, id: &SessionId) {
        if let Some(state) = self.0.upgrade() {
            state.memory.session_busy(id);
        }
    }

    fn run_turn(&self, actor: &Arc<SessionActor>, turn_id: &TurnId) {
        if let Some(state) = self.0.upgrade() {
            spawn_turn(state, Arc::clone(actor), turn_id.clone());
        }
    }
}

/// Ghi thao tác màn hình của các phiên có máy ảo riêng vào nhật ký của máy đó.
struct GuiLog(Weak<HostState>);

impl GuiRecorder for GuiLog {
    fn record(&self, step: GuiStep) {
        let Some(state) = self.0.upgrade() else {
            return;
        };
        drop(tokio::task::spawn_blocking(move || {
            let vm_id = root_session(&state, &step.session_id);
            let worker = worker_name(&state, step.session_id.as_str(), None);
            activity::record_step(&state.vm_activities, vm_id.as_str(), step, worker);
        }));
    }
}

/// Phiên đứng đầu: phiên con chạy trong máy ảo của phiên cha.
fn root_session(state: &HostState, id: &SessionId) -> SessionId {
    let mut root = id.clone();
    while let Some(parent) = state
        .session(&root)
        .and_then(|actor| actor.session.parent_session_id().ok().flatten())
    {
        root = parent;
    }
    root
}

/// Ghi mọi lệnh agent chạy trên máy này vào nhật ký hoạt động của host.
pub(crate) fn record_host_commands(state: &Arc<HostState>) {
    let host = Arc::downgrade(state);
    let worker: activity::WorkerResolver = Arc::new(move |session_id, session_title| {
        host.upgrade()
            .and_then(|state| worker_name(&state, session_id, session_title))
    });
    state
        .audit
        .add_sink(activity::sink(Arc::clone(&state.vm_activities), worker));
}

/// Tên việc ghi kèm hoạt động của một lệnh host: tên task của worker điều
/// phối, nếu không có thì tên phiên.
fn worker_name(state: &HostState, session_id: &str, session_title: Option<&str>) -> Option<String> {
    let sid: SessionId = session_id.to_owned().into();
    if let Some(executor) = state.orchestration_workers.lookup_session(&sid) {
        let store = &state.work;
        if let Ok(Some(dispatch)) = store.get_orch_dispatch(&executor.dispatch_id)
            && let Ok(Some(task)) = store.get_orch_task(&dispatch.task_id)
        {
            let title = task.title.trim();
            if !title.is_empty() {
                return Some(windagent_redaction::redact_secrets(title).0);
            }
        }
    }
    let title = state
        .session(&sid)
        .and_then(|actor| actor.session.title().ok())
        .or_else(|| session_title.map(str::to_owned))?;
    let title = activity::strip_worker_prefix(title.trim());
    (!title.is_empty()).then(|| windagent_redaction::redact_secrets(title).0)
}
