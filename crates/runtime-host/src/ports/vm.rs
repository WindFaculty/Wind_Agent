//! The host side of the virtual machine service: shows it a session, its folder
//! and the model gateway without the service knowing any of them.

use std::path::Path;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;
use windagent_agent_api::vm_exec::OutputPreview;
use windagent_agent_api::vm_exec::{VmExec, VmExecOutcome, VmExecRequest};
use windagent_gateway::{LoopbackLease, LoopbackRun};
use windagent_types::{ErrorCode, ModelRef, SessionId, TurnId, VersionToken};
use windagent_vm_api::VmSettings;
use windagent_vm_service::ports::{
    ChangeOrigin, CommandRequest, FolderChange, FolderWrite, GatewayDoor, MachineCommands,
    OutputTail, VmFolder, VmSession,
};
use windagent_workspace::{ChangeSet, ChangeSetDraft, Edit, ReadResult, Workspace};
use windagent_workspace_api::ChangeSource;

use crate::sessions::{SessionActor, Sessions};
use crate::vm::Machines;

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

/// A workspace as the folder a machine shares.
pub(crate) fn folder(workspace: &Arc<Workspace>) -> Arc<dyn VmFolder> {
    Arc::new(Folder(Arc::clone(workspace)))
}

struct Folder(Arc<Workspace>);

impl Folder {
    fn version_of(&self, path: &str) -> Result<VersionToken, String> {
        let resolved =
            windagent_workspace::resolve(&self.0, path, None).map_err(|e| e.to_string())?;
        match windagent_workspace::read_text(&self.0, &resolved).map_err(|e| e.to_string())? {
            ReadResult::Text(read) => Ok(read.version),
            ReadResult::Binary(_) => Err("tệp đích nhị phân".into()),
        }
    }

    /// A failed step uses the draft up, so each change gets a draft of its own.
    fn draft(&self, session: Option<SessionId>, change: FolderChange) -> Result<ChangeSet, String> {
        let draft = ChangeSetDraft::new(Arc::clone(&self.0))
            .source(ChangeSource::Agent)
            .session(session);
        let version = change.version.ok_or("thiếu phiên bản tệp");
        match change.write {
            FolderWrite::Create(text) => draft.create(&change.path, text),
            FolderWrite::Replace(text) => draft.update(&change.path, &version?, Edit::Text(text)),
            FolderWrite::Delete => draft.delete(&change.path, &version?),
        }
        .and_then(ChangeSetDraft::build)
        .map_err(|e| e.to_string())
    }
}

impl VmFolder for Folder {
    fn root(&self) -> &Path {
        self.0.root()
    }

    fn display_root(&self) -> &Path {
        self.0.display_root()
    }

    fn revision(&self) -> u64 {
        self.0.revision()
    }

    fn prepare(&self, path: &str, write: FolderWrite) -> Result<FolderChange, String> {
        let version = match write {
            FolderWrite::Create(_) => None,
            FolderWrite::Replace(_) | FolderWrite::Delete => Some(self.version_of(path)?),
        };
        let change = FolderChange {
            path: path.to_string(),
            write,
            version,
        };
        self.draft(None, change.clone())?;
        Ok(change)
    }

    fn commit<'a>(
        &'a self,
        origin: ChangeOrigin,
        changes: Vec<FolderChange>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let mut whole: Option<ChangeSet> = None;
            for change in changes {
                let one = self.draft(Some(origin.session_id.clone()), change)?;
                match whole.as_mut() {
                    Some(whole) => whole.ops.extend(one.ops),
                    None => whole = Some(one),
                }
            }
            let mut whole = whole.ok_or("không có thay đổi")?;
            if let Some(call) = origin.call {
                whole.turn_id = Some(call.turn_id);
                whole.tool_call_id = Some(call.tool_call_id);
            }
            self.0
                .commit(whole)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
    }
}

#[cfg(test)]
mod tests {
    use windagent_types::ToolCallId;
    use windagent_vm_service::ports::CallOrigin;

    use super::*;

    fn open(dir: &Path) -> Arc<Workspace> {
        let root = dir.join("ws");
        std::fs::create_dir_all(&root).expect("mkdir");
        let profile = windagent_disk::ProfileRoot::new(dir.join("profile"));
        let audit = Arc::new(windagent_audit::AuditLog::open(profile.clone()).expect("audit"));
        windagent_workspace::WorkspaceRegistry::with_audit(profile, audit)
            .open(&root)
            .expect("open workspace")
    }

    #[tokio::test]
    async fn files_from_the_guest_are_one_recorded_change_of_their_command() {
        let temp = tempfile::tempdir().expect("temp");
        let workspace = open(temp.path());
        let root = workspace.root().to_path_buf();
        std::fs::write(root.join("edit.txt"), "old").expect("write");
        std::fs::write(root.join("gone.txt"), "old").expect("write");
        let folder = folder(&workspace);
        let changes = vec![
            folder
                .prepare("edit.txt", FolderWrite::Replace("new".into()))
                .expect("replace"),
            folder
                .prepare("made.txt", FolderWrite::Create("made".into()))
                .expect("create"),
            folder
                .prepare("gone.txt", FolderWrite::Delete)
                .expect("delete"),
        ];
        assert_eq!(std::fs::read(root.join("edit.txt")).expect("read"), b"old");
        folder
            .commit(
                ChangeOrigin {
                    session_id: SessionId::from("s1"),
                    call: Some(CallOrigin {
                        turn_id: TurnId::from("t1"),
                        tool_call_id: ToolCallId::from("call-1"),
                    }),
                },
                changes,
            )
            .await
            .expect("commit");
        assert_eq!(std::fs::read(root.join("edit.txt")).expect("read"), b"new");
        assert!(root.join("made.txt").is_file() && !root.join("gone.txt").exists());
        let stored = workspace.changesets();
        assert_eq!(stored.len(), 1);
        let changeset = &stored[0].changeset;
        assert_eq!(changeset.ops.len(), 3);
        assert_eq!(changeset.session_id, Some(SessionId::from("s1")));
        assert_eq!(changeset.tool_call_id, Some(ToolCallId::from("call-1")));
    }

    #[tokio::test]
    async fn an_edit_made_after_the_check_is_never_overwritten() {
        let temp = tempfile::tempdir().expect("temp");
        let workspace = open(temp.path());
        let file = workspace.root().join("a.txt");
        std::fs::write(&file, "old").expect("write");
        std::fs::write(workspace.root().join("raw.bin"), b"a\0b").expect("write");
        let folder = folder(&workspace);
        assert!(
            folder
                .prepare("raw.bin", FolderWrite::Replace("text".into()))
                .is_err()
        );
        let change = folder
            .prepare("a.txt", FolderWrite::Replace("guest".into()))
            .expect("prepare");
        std::fs::write(&file, "typed by the user").expect("write");
        let origin = ChangeOrigin {
            session_id: SessionId::from("s1"),
            call: None,
        };
        assert!(folder.commit(origin, vec![change]).await.is_err());
        assert_eq!(std::fs::read(&file).expect("read"), b"typed by the user");
        assert!(workspace.changesets().is_empty());
    }
}
