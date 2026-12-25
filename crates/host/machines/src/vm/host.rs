//! What the machine service asks of the host, and the commands of agents that
//! run in a machine.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

use futures_util::StreamExt as _;
use futures_util::future::BoxFuture;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use windagent_agent_api::vm_exec::{OutputPreview, VmExec, VmExecOutcome, VmExecRequest};
use windagent_host_base::models::gateway::{LoopbackLease, LoopbackRun};
use windagent_host_sessions::sessions::{SessionActor, Sessions};
use windagent_types::{ErrorCode, ModelRef, SessionId, TurnId, VersionToken};
use windagent_vm_api::{
    AttachedMachine, ChangeOrigin, CommandEvent, CommandRun, FolderChange, FolderWrite,
    GatewayAccess, OwnMachines, Screens, SessionFolder, SharedMachines, Terminals,
    VmDisplayLeaseHolder, VmHost, VmSettings, VmSyncEntry,
};

use crate::vm::Machines;
use crate::vm::folder::Folder;
use crate::vm::session::VmSessionManager;

const EVENTS: usize = 1024;

/// A session whose commands run in a machine of its own.
struct Owner {
    actor: Weak<SessionActor>,
    /// The model of a session that is still being made.
    model: ModelRef,
    /// Per-session VM overrides to reapply if the service restarts before first boot.
    wanted: Option<VmSettings>,
}

/// Answers the service with the sessions of the host.
pub struct VmHostSide {
    sessions: OnceLock<Weak<Sessions>>,
    owners: Mutex<HashMap<SessionId, Owner>>,
    /// Doors of the model gateway, by the session whose guest uses it.
    doors: tokio::sync::Mutex<HashMap<SessionId, LoopbackLease>>,
    shared: Arc<VmSessionManager>,
    output: broadcast::Sender<(String, String, String)>,
    synced: broadcast::Sender<(String, VmSyncEntry)>,
}

impl VmHostSide {
    #[must_use]
    pub fn new(shared: Arc<VmSessionManager>) -> Arc<Self> {
        Arc::new(Self {
            sessions: OnceLock::new(),
            owners: Mutex::default(),
            doors: tokio::sync::Mutex::default(),
            shared,
            output: broadcast::Sender::new(EVENTS),
            synced: broadcast::Sender::new(EVENTS),
        })
    }

    /// Nothing is answered before this.
    pub fn attach(&self, sessions: &Arc<Sessions>) {
        let _ = self.sessions.set(Arc::downgrade(sessions));
    }

    /// What commands print: session, command, text.
    #[must_use]
    pub fn subscribe_exec_output(&self) -> broadcast::Receiver<(String, String, String)> {
        self.output.subscribe()
    }

    #[must_use]
    pub fn subscribe_sync(&self) -> broadcast::Receiver<(String, VmSyncEntry)> {
        self.synced.subscribe()
    }

    /// Tells a service that just started what it has to know.
    pub async fn introduce(
        &self,
        own: &dyn OwnMachines,
        shared: &dyn SharedMachines,
        screens: &dyn Screens,
        terminals: &dyn Terminals,
    ) -> Result<(), String> {
        let Some(sessions) = self.sessions() else {
            return Ok(());
        };
        let settings = sessions.settings_snapshot();
        shared.configure(settings.agent_vm).await?;
        // Close terminals and displays no host holds anymore; running workers
        // and guest sessions stay alive across host restarts.
        if let Err(error) = terminals.close_all().await {
            if error.code == ErrorCode::ServiceUnavailable {
                return Err(error.message.into_string());
            }
            eprintln!(
                "windagent-runtime-host: đóng terminal cũ khi nối dịch vụ VM lỗi: {}",
                error.message
            );
        }
        if let Err(error) = screens.close_all().await {
            if error.code == ErrorCode::ServiceUnavailable {
                return Err(error.message.into_string());
            }
            eprintln!(
                "windagent-runtime-host: đóng màn hình cũ khi nối dịch vụ VM lỗi: {}",
                error.message
            );
        }
        let (owners, dropped) = {
            let mut owners = self.owners();
            let mut live = Vec::new();
            let mut dropped = Vec::new();
            owners.retain(|id, owner| match owner.actor.upgrade() {
                Some(actor) => {
                    live.push((actor, owner.wanted.clone()));
                    true
                }
                None => {
                    dropped.push(id.clone());
                    false
                }
            });
            (live, dropped)
        };
        for id in dropped {
            self.release_door(&id).await;
        }
        for (actor, wanted) in owners {
            let id = actor.session.id().clone();
            let folder = session_folder(&actor);
            let again = own.attach_again(folder.clone(), settings.vm.clone()).await;
            match again {
                Ok(Some(_)) => {}
                Ok(None) => {
                    // An unbooted session has no vm.json on disk yet; re-attach
                    // it with its original overrides so commands keep working.
                    if let Err(error) = own.attach(folder, settings.vm.clone(), wanted).await {
                        eprintln!(
                            "windagent-runtime-host: gắn lại máy ảo chưa boot của phiên {id} lỗi: {}",
                            error.message
                        );
                        self.release_door(&id).await;
                    }
                }
                Err(error) => {
                    eprintln!(
                        "windagent-runtime-host: gắn lại máy ảo của phiên {id} lỗi: {}",
                        error.message
                    );
                    self.release_door(&id).await;
                }
            }
        }
        Ok(())
    }

    async fn release_door(&self, session: &SessionId) {
        let door = self.doors.lock().await.remove(session);
        if let Some(door) = door {
            door.release().await;
        }
    }

    #[doc(hidden)]
    pub async fn has_door(&self, session: &SessionId) -> bool {
        self.doors.lock().await.contains_key(session)
    }

    fn owners(&self) -> MutexGuard<'_, HashMap<SessionId, Owner>> {
        self.owners.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn own(&self, actor: &Arc<SessionActor>, model: ModelRef, wanted: Option<VmSettings>) {
        let owner = Owner {
            actor: Arc::downgrade(actor),
            model,
            wanted,
        };
        self.owners().insert(actor.session.id().clone(), owner);
    }

    fn owns(&self, session: &SessionId) -> bool {
        self.owners().contains_key(session)
    }

    fn sessions(&self) -> Option<Arc<Sessions>> {
        self.sessions.get()?.upgrade()
    }

    fn actor(&self, session: &SessionId) -> Result<Arc<SessionActor>, String> {
        let owner = self.owners().get(session).and_then(|o| o.actor.upgrade());
        owner
            .or_else(|| self.sessions()?.session(session))
            .ok_or_else(|| format!("phiên {session} không còn mở trên host"))
    }

    fn folder(&self, session: &SessionId) -> Result<Folder, String> {
        Ok(Folder(Arc::clone(&self.actor(session)?.workspace)))
    }
}

impl VmHost for VmHostSide {
    /// The token of a guest goes through the host's gateway like any local call,
    /// so what the guest spends counts for its session.
    fn open_gateway(&self, session: SessionId) -> BoxFuture<'_, Result<GatewayAccess, String>> {
        Box::pin(async move {
            let sessions = self.sessions().ok_or("host đang tắt")?;
            let actor = self.actor(&session)?;
            let model = match actor.session.model_ref() {
                Ok(model) => model,
                Err(_) => {
                    let owners = self.owners();
                    let owner = owners.get(&session);
                    owner.map_or_else(ModelRef::auto, |owner| owner.model.clone())
                }
            };
            let run = LoopbackRun {
                turn_id: TurnId::from(format!("vm-gateway-{session}")),
                session_id: session.clone(),
                model,
                cancel: sessions.shutdown.clone(),
            };
            let door = sessions.loopback.acquire(run).await;
            let door = door.map_err(|error| error.to_string())?;
            let access = GatewayAccess {
                port: door.port(),
                token: door.token().to_string(),
            };
            let before = self.doors.lock().await.insert(session, door);
            if let Some(before) = before {
                before.release().await;
            }
            Ok(access)
        })
    }

    fn close_gateway(
        &self,
        session: SessionId,
        token: String,
    ) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let door = {
                let mut doors = self.doors.lock().await;
                match doors.get(&session) {
                    Some(door) if door.token() == token => doors.remove(&session),
                    _ => None,
                }
            };
            if let Some(door) = door {
                door.release().await;
            }
            Ok(())
        })
    }

    fn revision(&self, session: SessionId) -> BoxFuture<'_, Result<u64, String>> {
        let revision = self.actor(&session).map(|actor| actor.workspace.revision());
        Box::pin(async { revision })
    }

    fn check(
        &self,
        session: SessionId,
        path: String,
        write: FolderWrite,
    ) -> BoxFuture<'_, Result<Option<VersionToken>, String>> {
        Box::pin(async move {
            let folder = self.folder(&session)?;
            tokio::task::spawn_blocking(move || folder.check(path, write))
                .await
                .map_err(|error| error.to_string())?
        })
    }

    fn commit(
        &self,
        origin: ChangeOrigin,
        changes: Vec<FolderChange>,
    ) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let folder = self.folder(&origin.session_id)?;
            folder.commit(origin, changes).await
        })
    }

    fn screen_ready(
        &self,
        session: SessionId,
        display: String,
        socket: String,
        holder: VmDisplayLeaseHolder,
    ) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            if let Some(proxy) = self.shared.get(&session).await {
                proxy.screen_ready(display, socket, holder).await;
            }
            Ok(())
        })
    }

    fn machine_stopped(&self, session: SessionId) {
        if let Ok(actor) = self.actor(&session) {
            actor.session.set_gui_input_blocked(None);
        }
    }

    fn exec_output(&self, session: SessionId, exec_id: String, text: String) {
        let _ = self.output.send((session.0, exec_id, text));
    }

    fn synced(&self, session: SessionId, entry: VmSyncEntry) {
        let _ = self.synced.send((session.0, entry));
    }
}

/// The session and the folder its machine shares.
pub(super) fn session_folder(actor: &SessionActor) -> SessionFolder {
    SessionFolder {
        session_id: actor.session.id().clone(),
        root: actor.workspace.root().to_path_buf(),
        display_root: actor.workspace.display_root().to_path_buf(),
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
        self.vm.host.own(actor, model.clone(), wanted.cloned());
        let defaults = self.settings_snapshot().vm;
        let attached = self
            .vm
            .own
            .attach(session_folder(actor), defaults, wanted.cloned())
            .await;
        match attached {
            Ok(machine) => {
                self.use_machine(actor, &machine);
                Ok(())
            }
            Err(error) => {
                self.vm.host.owners().remove(actor.session.id());
                self.vm.host.release_door(actor.session.id()).await;
                Err(error.code)
            }
        }
    }

    /// Connects a session that was loaded again to the machine it had, if any.
    pub async fn reattach_own_machine(&self, actor: &Arc<SessionActor>) {
        if self.vm.record(actor.session.id().as_str()).is_none() {
            return;
        }
        self.vm.host.own(actor, ModelRef::auto(), None);
        let defaults = self.settings_snapshot().vm;
        let again = self.vm.own.attach_again(session_folder(actor), defaults);
        match again.await {
            Ok(Some(machine)) => self.use_machine(actor, &machine),
            Ok(None) | Err(_) => {
                self.vm.host.owners().remove(actor.session.id());
                self.vm.host.release_door(actor.session.id()).await;
                actor.session.clear_vm_exec();
                let _ = actor.session.set_gui_enabled(false);
            }
        }
    }

    fn use_machine(&self, actor: &Arc<SessionActor>, machine: &AttachedMachine) {
        actor.session.set_vm_exec(Arc::new(MachineExec {
            own: Arc::clone(&self.vm.own),
            session: session_folder(actor),
        }));
        let _ = actor.session.set_gui_enabled(machine.gui);
    }

    pub async fn start_own_machine(&self, actor: &Arc<SessionActor>) -> Result<(), ErrorCode> {
        if actor.session.vm_exec().is_none() {
            return Err(ErrorCode::InvalidParams);
        }
        let started = self.vm.own.start(actor.session.id().clone()).await;
        started.map_err(|error| error.code)
    }

    pub async fn sync_turn_start(&self, actor: &Arc<SessionActor>) {
        if self.vm.host.owns(actor.session.id()) {
            let started = self.vm.own.turn_started(actor.session.id().clone());
            let _ = started.await;
        }
    }

    pub async fn sync_turn_end(&self, actor: &Arc<SessionActor>) {
        if self.vm.host.owns(actor.session.id()) {
            let ended = self.vm.own.turn_ended(actor.session.id().clone());
            let _ = ended.await;
        }
    }

    /// The session is gone, and its machine goes with it.
    pub async fn forget_own_machine(&self, session: &SessionId) {
        if self.vm.host.owners().remove(session).is_none()
            && self.vm.record(session.as_str()).is_none()
        {
            self.vm.host.release_door(session).await;
            return;
        }
        if let Err(error) = self.vm.own.forget(session.clone()).await {
            eprintln!(
                "windagent-runtime-host: xóa máy ảo của phiên {session} lỗi: {}",
                error.message
            );
        }
        // Release the host loopback lease even if the service call failed.
        self.vm.host.release_door(session).await;
    }
}

/// Runs the agent's commands in the machine.
struct MachineExec {
    own: Arc<dyn OwnMachines>,
    /// The owner of the machine; sub-agents run their commands in it too.
    session: SessionFolder,
}

impl VmExec for MachineExec {
    fn exec<'a>(
        &'a self,
        request: VmExecRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<VmExecOutcome, String>> {
        Box::pin(async move {
            let run_id = uuid::Uuid::new_v4().to_string();
            let mut events = self.own.run(CommandRun {
                run_id: run_id.clone(),
                machine: self.session.session_id.clone(),
                turn_id: request.turn_id,
                command: request.command,
                cwd_host: request.cwd_host,
                timeout: request.timeout,
                session_id: request.session_id,
                tool_call_id: request.tool_call_id,
            });
            let mut told = false;
            loop {
                let event = tokio::select! {
                    event = events.next() => event,
                    () = cancel.cancelled(), if !told => {
                        told = true;
                        self.own.cancel_run(run_id.clone());
                        continue;
                    }
                };
                match event {
                    Some(Ok(CommandEvent::Output(output))) => {
                        if let Some(progress) = &request.progress {
                            // A slow reader misses old previews; only the newest counts.
                            let _ = progress.try_send(OutputPreview {
                                tail: output.tail,
                                total_bytes: output.total_bytes,
                            });
                        }
                    }
                    Some(Ok(CommandEvent::Done(outcome))) => {
                        return Ok(VmExecOutcome {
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
                        });
                    }
                    Some(Err(error)) => return Err(error),
                    None => return Err("Dịch vụ máy ảo dừng khi lệnh đang chạy.".to_string()),
                }
            }
        })
    }

    fn guest_cwd(&self, cwd_host: &Path) -> String {
        self.session.guest_cwd(cwd_host)
    }
}
