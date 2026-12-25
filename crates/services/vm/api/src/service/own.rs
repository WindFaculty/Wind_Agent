//! A machine that belongs to one session, or to nobody but the user.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use windagent_service::service;
use windagent_types::{Failure, SessionId, ToolCallId, TurnId};

use crate::{
    VmConsoleResult, VmDiffResult, VmExecInfo, VmExecOutputResult, VmExecStdinParams,
    VmExecStdinResult, VmFileChange, VmGuiTemplateResult, VmLogResult, VmNetworkPreset,
    VmOrphansResult, VmProcess, VmResizeParams, VmResourcesResult, VmResourcesSetParams,
    VmSetNetworkParams, VmSettings, VmState, VmStatusResult, VmSyncEntry,
};

/// Where the folder of a session is in its guest.
pub const GUEST_FOLDER: &str = "/tmp/work";

/// A session and the folder it shares with its machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionFolder {
    pub session_id: SessionId,
    pub root: PathBuf,
    /// The root as shown to people and to the model.
    pub display_root: PathBuf,
}

impl SessionFolder {
    #[must_use]
    pub fn guest_cwd(&self, cwd_host: &Path) -> String {
        guest_cwd(&self.display_root, cwd_host)
    }
}

/// The guest directory for a host directory inside the folder `display_root`,
/// for example `<folder>/src` → `/tmp/work/src`.
#[must_use]
pub fn guest_cwd(display_root: &Path, cwd_host: &Path) -> String {
    let inside = cwd_host.strip_prefix(display_root).unwrap_or(Path::new(""));
    inside
        .components()
        .fold(GUEST_FOLDER.to_string(), |path, part| {
            format!("{path}/{}", part.as_os_str().to_string_lossy())
        })
}

/// Commands of the session run in its machine from now on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachedMachine {
    /// The agent may use the screen of the machine.
    pub gui: bool,
}

/// One command to run in the machine of a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandRun {
    /// New for each run; for [`OwnMachines::cancel_run`].
    pub run_id: String,
    /// The session whose machine it is.
    pub machine: SessionId,
    pub turn_id: TurnId,
    /// Shell command, run with `/bin/sh -c` in the guest.
    pub command: String,
    /// Working directory on the host, inside the session's folder.
    pub cwd_host: PathBuf,
    pub timeout: Duration,
    /// The calling session: the owner of the machine or a sub-agent of it.
    pub session_id: SessionId,
    pub tool_call_id: ToolCallId,
}

/// The last part of the output so far.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputTail {
    pub tail: String,
    pub total_bytes: u64,
}

/// How a command ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutcome {
    /// What the file import after the command did, for the model.
    pub sync_note: Option<String>,
    pub exit_code: Option<i32>,
    #[serde(with = "windagent_service::bytes")]
    pub stdout: Vec<u8>,
    #[serde(with = "windagent_service::bytes")]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommandEvent {
    Output(OutputTail),
    /// Always the last one.
    Done(CommandOutcome),
}

/// What an import did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    pub copied: u64,
    pub deleted: u64,
    pub conflicts: Vec<String>,
    /// Why, for some of `conflicts`.
    pub reasons: BTreeMap<String, String>,
}

/// The size of a machine without a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineSpec {
    pub processors: u32,
    pub memory_mib: u64,
    pub disk_gib: u64,
    pub network: VmNetworkPreset,
}

/// What a running machine uses at one moment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineSample {
    /// Processor time used since the machine started.
    pub cpu_time: Option<Duration>,
    pub processors: u32,
    pub memory_used_bytes: Option<u64>,
    pub memory_total_bytes: u64,
    pub disk_used_bytes: Option<u64>,
    pub disk_total_bytes: Option<u64>,
}

service! {
    /// Machines by the session they belong to.
    pub trait OwnMachines, client OwnMachinesClient, handler OwnMachinesHandler {
        calls {
            /// Prepares a machine without starting it: the first command does.
            fn attach(
                &self,
                session: SessionFolder,
                defaults: Option<VmSettings>,
                wanted: Option<VmSettings>,
            ) -> Result<AttachedMachine, Failure>;
            /// The same for a session that had a machine before; `None` when it
            /// had none or it cannot be used any more.
            fn attach_again(&self, session: SessionFolder, defaults: Option<VmSettings>)
                -> Result<Option<AttachedMachine>, Failure>;
            fn start(&self, session: SessionId) -> Result<(), Failure>;
            /// Without `force` the guest gets time to shut down.
            fn stop(&self, session: SessionId, force: bool, timeout: Option<Duration>)
                -> Result<VmState, Failure>;
            fn delete(&self, session: SessionId, delete_data: bool) -> Result<VmState, Failure>;
            /// The session is gone; so is everything in its machine.
            fn forget(&self, session: SessionId) -> Result<(), Failure>;

            fn status(&self, session: SessionId) -> Result<VmStatusResult, Failure>;
            fn resize(&self, params: VmResizeParams) -> Result<VmState, Failure>;
            fn resources(&self, session: SessionId) -> Result<VmResourcesResult, Failure>;
            fn set_resources(&self, params: VmResourcesSetParams)
                -> Result<VmResourcesResult, Failure>;
            fn set_network(&self, params: VmSetNetworkParams) -> Result<VmState, Failure>;

            fn turn_started(&self, session: SessionId) -> Result<(), Failure>;
            fn turn_ended(&self, session: SessionId) -> Result<(), Failure>;
            /// Guest to work folder; how many files differ.
            fn export(&self, session: SessionId) -> Result<u64, Failure>;
            /// Guest to the folder of the session.
            fn import(&self, session: SessionFolder) -> Result<ImportReport, String>;
            fn changes(&self, session: SessionFolder) -> Result<Vec<VmFileChange>, String>;
            fn resolve_conflict(&self, session: SessionFolder, path: String, keep_guest: bool)
                -> Result<bool, Failure>;
            fn diff(&self, session: SessionFolder, path: String) -> Result<VmDiffResult, Failure>;
            fn sync_log(&self, session: SessionId, limit: u64)
                -> Result<Vec<VmSyncEntry>, Failure>;

            fn log(&self, session: SessionId, tail_lines: u64) -> Result<VmLogResult, Failure>;
            fn console(&self, session: SessionId, max_bytes: u64)
                -> Result<VmConsoleResult, Failure>;
            /// `None` while a command runs in a guest that can do one at a time.
            fn processes(&self, session: SessionId) -> Result<Option<Vec<VmProcess>>, Failure>;
            fn execs(&self, session: SessionId) -> Result<Vec<VmExecInfo>, Failure>;
            fn exec_output(&self, session: SessionId, exec_id: String, max_bytes: u64)
                -> Result<VmExecOutputResult, Failure>;
            fn exec_stdin(&self, params: VmExecStdinParams) -> Result<VmExecStdinResult, Failure>;
            fn exec_cancel(&self, session: SessionId, exec_id: String) -> Result<bool, Failure>;
            fn exec_forget(&self, session: SessionId, exec_id: String) -> Result<bool, Failure>;

            /// Starts a machine without a session.
            fn boot(&self, machine: SessionId, spec: MachineSpec) -> Result<(), Failure>;
            /// `None` while it does not run.
            fn sample(&self, machine: SessionId) -> Result<Option<MachineSample>, Failure>;
            fn clear_intentional_stop(&self, machine: SessionId) -> Result<(), Failure>;
            /// Whether somebody asked for the last stop, once.
            fn take_intentional_stop(&self, machine: SessionId) -> Result<bool, Failure>;

            /// What is left of sessions that are not in `live`, also in the
            /// shared machine `shared`.
            fn orphans(&self, live: Vec<SessionId>, shared: String, clean: bool)
                -> Result<VmOrphansResult, Failure>;
            fn gui_template(&self, build: bool) -> Result<VmGuiTemplateResult, Failure>;
        }
        streams {
            /// Dropping the stream leaves the command alone; see `cancel_run`.
            fn run(&self, run: CommandRun) -> Result<CommandEvent, String>;
        }
        posts {
            /// The turn was cancelled: the run ends with a cancelled outcome.
            fn cancel_run(&self, run_id: String);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_folder_has_its_place_in_the_guest() {
        let folder = SessionFolder {
            session_id: SessionId::from("s"),
            root: "/real/app".into(),
            display_root: "/app".into(),
        };
        assert_eq!(folder.guest_cwd(Path::new("/app")), "/tmp/work");
        assert_eq!(folder.guest_cwd(Path::new("/app/a/b")), "/tmp/work/a/b");
        assert_eq!(folder.guest_cwd(Path::new("/other")), "/tmp/work");
    }
}
