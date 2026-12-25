//! What the core needs around it. For the service these are the calls of
//! [`VmHost`](windagent_vm_api::VmHost), see `front::host`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use windagent_types::{SessionId, ToolCallId, TurnId};
pub use windagent_vm_api::{
    CallOrigin, ChangeOrigin, CommandOutcome, FolderChange, FolderWrite, OutputTail,
};

use crate::display::DisplayLeaseHolder;

/// A session that runs its commands in a machine of its own.
pub trait VmSession: Send + Sync {
    fn id(&self) -> SessionId;

    /// The folder the session works on, shared with the machine.
    fn folder(&self) -> Arc<dyn VmFolder>;

    /// Opens a door to the model gateway that only this session's guest uses.
    fn open_gateway(&self) -> BoxFuture<'_, Result<Box<dyn GatewayDoor>, String>>;

    /// What to do when the service stops the machine by itself. The callback
    /// must not keep the session alive.
    fn when_stopped(&self) -> Box<dyn Fn() + Send + Sync>;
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
    fn revision(&self) -> BoxFuture<'_, u64>;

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
