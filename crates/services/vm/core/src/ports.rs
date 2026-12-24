//! What the virtual machine service needs from whoever runs it, and the plain
//! data it takes and gives back. The service knows no session, workspace or
//! gateway type; the host answers these traits.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;
use windagent_types::{SessionId, ToolCallId, TurnId, VersionToken};

use crate::display::DisplayLeaseHolder;

/// A session that runs its commands in a machine of its own.
pub trait VmSession: Send + Sync {
    fn id(&self) -> SessionId;

    /// The folder the session works on, shared with the machine.
    fn folder(&self) -> Arc<dyn VmFolder>;

    fn has_commands(&self) -> bool;

    /// Commands of the session run in the machine from now on, or on the host
    /// again with `None`.
    fn set_commands(&self, commands: Option<Arc<dyn MachineCommands>>);

    fn set_gui_enabled(&self, enabled: bool);

    /// Opens a door to the model gateway that only this session's guest uses.
    fn open_gateway(&self) -> BoxFuture<'_, Result<Box<dyn GatewayDoor>, String>>;

    /// What to do when the service stops the machine by itself. The callback
    /// must not keep the session alive.
    fn when_stopped(&self) -> Box<dyn Fn() + Send + Sync>;
}

/// Runs the commands of one session in its machine.
pub trait MachineCommands: Send + Sync {
    /// Runs a command. The error is a message ready to show to the agent.
    fn run(
        &self,
        request: CommandRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<CommandOutcome, String>>;

    /// The guest directory for a host directory inside the session's folder,
    /// for example `<folder>/src` → `/tmp/work/src`.
    fn guest_cwd(&self, cwd_host: &Path) -> String;
}

/// An open port of the model gateway with its own token.
pub trait GatewayDoor: Send + Sync {
    fn port(&self) -> u16;
    fn token(&self) -> String;
    /// Takes the token back; the port closes with its last user.
    fn close(self: Box<Self>) -> BoxFuture<'static, ()>;
}

/// The work folder of a session on the host. Files coming out of the guest go
/// through here so they are recorded and can be undone like any other edit.
pub trait VmFolder: Send + Sync {
    fn root(&self) -> &Path;

    /// The root as shown to people and to the model.
    fn display_root(&self) -> &Path;

    /// Goes up with every recorded change.
    fn revision(&self) -> u64;

    /// Checks one change against the file as it is now, without writing. The
    /// error is the reason shown to the user.
    fn prepare(&self, path: &str, write: FolderWrite) -> Result<FolderChange, String>;

    /// Writes all changes as one, or none of them. A file that changed since
    /// [`VmFolder::prepare`] makes the whole call fail.
    fn commit<'a>(
        &'a self,
        origin: ChangeOrigin,
        changes: Vec<FolderChange>,
    ) -> BoxFuture<'a, Result<(), String>>;
}

/// What to do with one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderWrite {
    Create(String),
    Replace(String),
    Delete,
}

/// One checked change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderChange {
    pub path: String,
    pub write: FolderWrite,
    /// The version the change was checked against; `None` for a new file.
    pub version: Option<VersionToken>,
}

/// Who caused a change: the session, and the command when there was one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeOrigin {
    pub session_id: SessionId,
    pub call: Option<CallOrigin>,
}

/// The turn and tool call an import after a command belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallOrigin {
    pub turn_id: TurnId,
    pub tool_call_id: ToolCallId,
}

/// A session in the shared machine that waits for its screen.
pub trait ScreenWaiter: Send + Sync {
    /// The screen is up: `display` is the X display, `socket` the GUI driver.
    fn screen_ready(
        &self,
        display: String,
        socket: String,
        holder: DisplayLeaseHolder,
    ) -> BoxFuture<'_, ()>;
}

/// One command to run in the machine of a session.
#[derive(Clone)]
pub struct CommandRequest {
    pub turn_id: TurnId,
    /// Shell command, run with `/bin/sh -c` in the guest.
    pub command: String,
    /// Working directory on the host, inside the session's folder.
    pub cwd_host: PathBuf,
    pub timeout: Duration,
    /// The calling session: the owner of the machine or a sub-agent of it.
    pub session_id: SessionId,
    pub tool_call_id: ToolCallId,
    /// Called with the latest output while the command runs. Must not block.
    pub progress: Option<ProgressListener>,
}

pub type ProgressListener = Arc<dyn Fn(OutputTail) + Send + Sync>;

/// The last part of the output so far.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputTail {
    pub tail: String,
    pub total_bytes: u64,
}

/// How a command ended.
#[derive(Debug, Clone)]
pub struct CommandOutcome {
    /// What the file import after the command did, for the model.
    pub sync_note: Option<String>,
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub truncated: bool,
    pub timed_out: bool,
    /// The turn was cancelled.
    pub cancelled: bool,
    /// The user stopped this command only; the turn goes on.
    pub user_cancelled: bool,
    pub rejected: bool,
    pub duration: Duration,
}
