//! The host side of the virtual machine service: shows it a session, its folder
//! and the model gateway without the service knowing any of them.

use std::path::Path;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;
use windagent_agent_api::vm_exec::OutputPreview;
use windagent_agent_api::vm_exec::{VmExec, VmExecOutcome, VmExecRequest};
use windagent_gateway::{LoopbackLease, LoopbackRun};
use windagent_types::{ErrorCode, ModelRef, SessionId, TurnId};
use windagent_vm_api::VmSettings;
use windagent_vm_service::ports::{
    CommandRequest, GatewayDoor, MachineCommands, OutputTail, VmFolder, VmSession,
};

use crate::sessions::{SessionActor, Sessions};
use crate::vm::Machines;
use crate::vm::folder::folder;

/// A session as the machine service sees it.
struct MachineSession {
    sessions: Arc<Sessions>,
    actor: Arc<SessionActor>,
    /// The model the guest may call through the gateway.
    model: ModelRef,
}

impl MachineSession {
    fn new(sessions: &Arc<Sessions>, actor: &Arc<SessionActor>) -> Self {
        let model = actor
            .session
            .model_ref()
            .unwrap_or_else(|_| ModelRef::auto());
        Self::with_model(sessions, actor, model)
    }

    fn with_model(sessions: &Arc<Sessions>, actor: &Arc<SessionActor>, model: ModelRef) -> Self {
        Self {
            sessions: Arc::clone(sessions),
            actor: Arc::clone(actor),
            model,
        }
    }
}

impl VmSession for MachineSession {
    fn id(&self) -> SessionId {
        self.actor.session.id().clone()
    }

    fn folder(&self) -> Arc<dyn VmFolder> {
        folder(&self.actor.workspace)
    }

    fn has_commands(&self) -> bool {
        self.actor.session.vm_exec().is_some()
    }

    fn set_commands(&self, commands: Option<Arc<dyn MachineCommands>>) {
        match commands {
            Some(commands) => self
                .actor
                .session
                .set_vm_exec(Arc::new(MachineExec(commands))),
            None => self.actor.session.clear_vm_exec(),
        }
    }

    fn set_gui_enabled(&self, enabled: bool) {
        let _ = self.actor.session.set_gui_enabled(enabled);
    }

    fn open_gateway(&self) -> BoxFuture<'_, Result<Box<dyn GatewayDoor>, String>> {
        Box::pin(async move {
            let session_id = self.id();
            let lease = self
                .sessions
                .loopback
                .acquire(LoopbackRun {
                    turn_id: TurnId::from(format!("vm-gateway-{}", session_id.as_str())),
                    session_id,
                    model: self.model.clone(),
                    cancel: self.sessions.shutdown.clone(),
                })
                .await
                .map_err(|error| error.to_string())?;
            Ok(Box::new(Door(lease)) as Box<dyn GatewayDoor>)
        })
    }

    fn when_stopped(&self) -> Box<dyn Fn() + Send + Sync> {
        let actor = Arc::downgrade(&self.actor);
        Box::new(move || {
            if let Some(actor) = actor.upgrade() {
                actor.session.set_gui_input_blocked(None);
            }
        })
    }
}

/// Sessions with a machine of their own.
impl Machines {
    /// Gives a new session a machine. It starts with the first command; what is
    /// missing on this computer is reported here.
    pub async fn attach_own_machine(
        &self,
        actor: &Arc<SessionActor>,
        wanted: Option<&VmSettings>,
        model: &ModelRef,
    ) -> Result<(), ErrorCode> {
        let session = MachineSession::with_model(&self.layer, actor, model.clone());
        let settings = self.settings_snapshot();
        self.vm
            .attach_session(&session, settings.vm.as_ref(), wanted)
            .await
    }

    /// Connects a session that was loaded again to the machine it had, if any.
    pub async fn reattach_own_machine(&self, actor: &Arc<SessionActor>) {
        let session = MachineSession::new(&self.layer, actor);
        let settings = self.settings_snapshot();
        self.vm
            .attach_loaded_session(&session, settings.vm.as_ref())
            .await;
    }

    pub(crate) async fn start_own_machine(
        &self,
        actor: &Arc<SessionActor>,
    ) -> Result<(), ErrorCode> {
        let session = MachineSession::new(&self.layer, actor);
        self.vm.start_session_machine(&session).await
    }

    pub(crate) async fn sync_turn_start(&self, actor: &Arc<SessionActor>) {
        let session = MachineSession::new(&self.layer, actor);
        self.vm.sync_turn_start(&session).await;
    }

    pub(crate) async fn sync_turn_end(&self, actor: &Arc<SessionActor>) {
        let session = MachineSession::new(&self.layer, actor);
        self.vm.sync_turn_end(&session).await;
    }
}

/// The token of a guest goes through the host's gateway like any local call, so
/// what the guest spends counts for its session.
struct Door(LoopbackLease);

impl GatewayDoor for Door {
    fn port(&self) -> u16 {
        self.0.port()
    }

    fn token(&self) -> String {
        self.0.token().to_string()
    }

    fn close(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(self.0.release())
    }
}

/// Runs the agent's commands in the machine.
struct MachineExec(Arc<dyn MachineCommands>);

impl VmExec for MachineExec {
    fn exec<'a>(
        &'a self,
        request: VmExecRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<VmExecOutcome, String>> {
        Box::pin(async move {
            let progress = request.progress.map(|sender| {
                Arc::new(move |output: OutputTail| {
                    // A slow reader misses old previews; only the newest counts.
                    let _ = sender.try_send(OutputPreview {
                        tail: output.tail,
                        total_bytes: output.total_bytes,
                    });
                }) as _
            });
            let outcome = self
                .0
                .run(
                    CommandRequest {
                        turn_id: request.turn_id,
                        command: request.command,
                        cwd_host: request.cwd_host,
                        timeout: request.timeout,
                        session_id: request.session_id,
                        tool_call_id: request.tool_call_id,
                        progress,
                    },
                    cancel,
                )
                .await?;
            Ok(VmExecOutcome {
                sync_note: outcome.sync_note,
                exit_code: outcome.exit_code,
                stdout: outcome.stdout,
                stderr: outcome.stderr,
                truncated: outcome.truncated,
                timed_out: outcome.timed_out,
                cancelled: outcome.cancelled,
                user_cancelled: outcome.user_cancelled,
                rejected: outcome.rejected,
                duration: outcome.duration,
            })
        })
    }

    fn guest_cwd(&self, cwd_host: &Path) -> String {
        self.0.guest_cwd(cwd_host)
    }
}
