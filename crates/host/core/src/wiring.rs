//! What sub-agents, orchestration, virtual machines and memory add to every
//! chat session.

use std::path::Path;
use std::sync::{Arc, Weak};

use futures_util::future::BoxFuture;
use windagent_agent::session::Session;
use windagent_agent_api::GuiStep;
use windagent_agent_api::tool::session::GuiRecorder;
use windagent_setting_api::HostSettings;
use windagent_types::{ErrorCode, SessionId, TurnId};
use windagent_workspace::Workspace;

use crate::conversation::turn;
use crate::state::HostState;
use windagent_host_machines::vm::activity;
use windagent_host_sessions::sessions::{SessionActor, SessionHooks};

/// Holds the host weakly: the host owns the sessions layer that owns this.
pub struct HostWiring(pub Weak<HostState>);

impl SessionHooks for HostWiring {
    fn equip(
        &self,
        session: &Arc<Session>,
        workspace: &Arc<Workspace>,
        settings: &HostSettings,
    ) -> Result<(), ErrorCode> {
        let state = self.0.upgrade().ok_or(ErrorCode::Internal)?;
        windagent_host_sessions::ports::code::install(session, &state, workspace, settings);
        session.set_gui_recorder(Arc::new(GuiLog(self.0.clone())));
        session
            .set_subagent_service(windagent_host_sessions::subagents::HostSubagents::new(
                &state,
            ))
            .map_err(|error| error.code())?;
        if settings.effective_orchestration_enabled() {
            session
                .set_orchestration_service(
                    windagent_host_orchestration::orchestration::service::HostOrchestrationService::new(&state),
                )
                .map_err(|error| error.code())?;
        }
        Ok(())
    }

    fn runs_in_shared_vm(&self, log_path: &Path) -> bool {
        windagent_host_machines::vm::session::lives_in_shared_vm(log_path)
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
                if let Err(error) = state.vm_sessions.connected(&state, actor).await {
                    eprintln!(
                        "windagent-runtime-host: gắn lại proxy máy ảo dùng chung cho phiên {} lỗi: {error}",
                        actor.session.id().as_str()
                    );
                }
            } else {
                // G6: phiên cũ có máy ảo riêng thì gắn lại backend (không boot lại VM).
                state.reattach_own_machine(actor).await;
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
            turn::run(state, Arc::clone(actor), turn_id.clone());
        }
    }
}

/// Ghi thao tác màn hình vào nhật ký của máy ảo mà phiên chạy trong đó.
struct GuiLog(Weak<HostState>);

impl GuiRecorder for GuiLog {
    fn record(&self, step: GuiStep) {
        let Some(state) = self.0.upgrade() else {
            return;
        };
        drop(tokio::task::spawn_blocking(move || {
            let vm_id = machine_of(
                &step.session_id,
                |id| shared_vm(&state, id),
                |id| {
                    let actor = state.session(id)?;
                    actor.session.parent_session_id().ok().flatten()
                },
            );
            let worker = worker_name(&state, step.session_id.as_str(), None);
            activity::record_step(&state.vm_activities, &vm_id, step, worker);
        }));
    }
}

/// Máy mà phiên chạy trong đó: máy dùng chung của chính nó hoặc của phiên cha
/// gần nhất, không thì máy ảo riêng của phiên đứng đầu. Worker có thể ở trong
/// máy ảo trong khi phiên điều phối giao việc cho nó chạy trên máy này.
fn machine_of(
    id: &SessionId,
    shared_vm: impl Fn(&SessionId) -> Option<String>,
    parent: impl Fn(&SessionId) -> Option<SessionId>,
) -> String {
    let mut session = id.clone();
    loop {
        if let Some(name) = shared_vm(&session) {
            return name;
        }
        match parent(&session) {
            Some(next) => session = next,
            None => return session.as_str().to_owned(),
        }
    }
}

/// Tên máy dùng chung mà phiên chạy trong đó.
fn shared_vm(state: &HostState, id: &SessionId) -> Option<String> {
    let actor = state.session(id)?;
    let meta = windagent_host_machines::vm::session::read_proxy_metadata(actor.session.log_path());
    meta.ok().flatten().map(|meta| meta.vm_name)
}

struct SessionOrigins(Weak<HostState>);

impl activity::Origins for SessionOrigins {
    fn worker(&self, session_id: &str, session_title: Option<&str>) -> Option<String> {
        worker_name(&*self.0.upgrade()?, session_id, session_title)
    }

    fn shared_vm(&self, session_id: &str) -> Option<String> {
        shared_vm(&*self.0.upgrade()?, &session_id.to_owned().into())
    }
}

/// Ghi mọi lệnh agent chạy trên máy này và trong máy ảo dùng chung vào nhật ký
/// hoạt động.
pub fn record_commands(state: &Arc<HostState>) {
    let origins = Arc::new(SessionOrigins(Arc::downgrade(state)));
    state
        .audit
        .add_sink(activity::sink(Arc::clone(&state.vm_activities), origins));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gui_step_belongs_to_the_machine_its_session_runs_in() {
        // worker (in the shared machine) -> coordinator (on this computer)
        // helper -> chat (in the shared machine); lone_helper -> own (own machine)
        let shared =
            |id: &SessionId| matches!(id.as_str(), "worker" | "chat").then(|| "default".to_owned());
        let parent = |id: &SessionId| {
            Some(SessionId::from(match id.as_str() {
                "worker" => "coordinator",
                "helper" => "chat",
                "lone_helper" => "own",
                _ => return None,
            }))
        };
        let machine = |id: &str| machine_of(&SessionId::from(id), shared, parent);
        assert_eq!(machine("worker"), "default");
        assert_eq!(machine("helper"), "default");
        assert_eq!(machine("lone_helper"), "own");
    }
}
