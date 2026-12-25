//! A machine that many agents share.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use windagent_service::{Bytes, service};
use windagent_types::{Failure, SessionId};

use crate::{
    AgentVmSetResourcesParams, AgentVmSettings, AgentVmStatusResult, AgentVmTemplateResult,
    MachineSample, SessionFolder, VmConsoleResult, VmDiffResult, VmGuiTemplateResult, VmLogResult,
    VmProcess, VmResourcesResult, VmResourcesSetParams, VmState, VmStatusResult,
};

/// The machine to use when nobody names one.
#[must_use]
pub fn shared_machine_name(name: Option<&str>) -> String {
    name.map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("default")
        .to_string()
}

/// The size to start a shared machine with; what is `None` comes from the
/// settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedMachineSize {
    pub processors: Option<u32>,
    pub memory_mib: Option<u64>,
    pub disk_gib: Option<u64>,
}

/// A program started in the folder of a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestProgram {
    pub argv: Vec<String>,
    pub stdin: bool,
    /// Finds the program again, see [`GuestExec`].
    pub tag: String,
}

/// A program that ran or still runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestExec {
    pub exec_id: String,
    pub tag: Option<String>,
    pub running: bool,
    pub stdout_len: u64,
    pub stderr_len: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GuestEvent {
    /// Always the first one.
    Started {
        exec_id: String,
    },
    Stdout(Bytes),
    Stderr(Bytes),
    Exit {
        code: Option<i32>,
        signal: Option<i32>,
    },
    /// The guest cannot be reached any more.
    Lost(String),
}

/// The folder of a session in the machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestFolder {
    pub session_id: SessionId,
    pub used_bytes: u64,
    /// Unix milliseconds.
    pub modified_ms: Option<i64>,
}

/// What became of the changes of a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionChangeSetState {
    None,
    /// Kept or undone at this time, in Unix milliseconds.
    Settled {
        settled_at_ms: i64,
    },
    /// Waiting for the user: never removed.
    PendingReview,
}

/// A folder that may be removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupCandidate {
    pub session_id: String,
    /// Still in use: never removed.
    pub running: bool,
    pub finished_at_ms: Option<i64>,
    pub changeset: SessionChangeSetState,
    pub used_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupReport {
    pub removed: u64,
    /// The disk was so full that folders went before their time.
    pub early_low_disk: bool,
    pub sessions: Vec<String>,
}

service! {
    /// Machines by their name; in them, folders by session. Errors are shown to
    /// the user as they are.
    pub trait SharedMachines, client SharedMachinesClient, handler SharedMachinesHandler {
        calls {
            /// Settings for machines that start from now on.
            fn configure(&self, settings: Option<AgentVmSettings>) -> Result<(), String>;
            fn set_autoscale(&self, cpu: Option<bool>, memory: Option<bool>) -> Result<(), String>;

            fn status(&self, vm: String) -> Result<AgentVmStatusResult, Failure>;
            /// Starts the machine as it was, unless it runs.
            fn ensure_running(&self, vm: String) -> Result<(), String>;
            fn start(&self, vm: String, size: SharedMachineSize)
                -> Result<AgentVmStatusResult, Failure>;
            fn stop(&self, vm: String, force: bool) -> Result<AgentVmStatusResult, Failure>;
            fn resize(&self, params: AgentVmSetResourcesParams)
                -> Result<AgentVmStatusResult, Failure>;
            fn resize_disk(&self, vm: String, disk_gib: u64)
                -> Result<AgentVmStatusResult, Failure>;
            fn build_template(&self) -> Result<AgentVmTemplateResult, Failure>;
            /// Current state of the base template without starting a build.
            fn template_status(&self) -> Result<AgentVmTemplateResult, Failure>;
            fn gui_template(&self, vm: String, build: bool)
                -> Result<VmGuiTemplateResult, Failure>;
            /// Removes the folders of programs that ended this long ago.
            fn cleanup(&self, vm: String, older_than_s: Option<u64>) -> Result<u64, Failure>;
            /// Folders in a running machine; `None` when it does not run.
            fn folders(&self, vm: String) -> Result<Option<Vec<GuestFolder>>, String>;
            /// Removes the folders whose time has come.
            fn cleanup_folders(&self, vm: String, candidates: Vec<CleanupCandidate>, now_ms: i64)
                -> Result<CleanupReport, String>;
            fn console(&self, vm: String, max_bytes: u64) -> Result<VmConsoleResult, String>;
            /// `None` while the machine does not run.
            fn sample(&self, vm: String) -> Result<Option<MachineSample>, String>;
            fn clear_intentional_stop(&self, vm: String) -> Result<(), String>;
            /// Whether somebody asked for the last stop, once.
            fn take_intentional_stop(&self, vm: String) -> Result<bool, String>;

            /// The guest port through which sessions reach the port of the
            /// model gateway on the host.
            fn open_gateway(&self, vm: String, port: u16) -> Result<u16, String>;
            /// Puts a program of the host into the machine unless this very one
            /// is there. Returns its path in the guest.
            fn install(&self, vm: String, name: String, file: PathBuf) -> Result<String, String>;

            /// Makes the folder of the session.
            fn attach_session(&self, vm: String, session: SessionId) -> Result<(), String>;
            fn detach_session(&self, vm: String, session: SessionId, remove_data: bool)
                -> Result<(), String>;
            /// Ends every program of the session; the machine goes on.
            fn kill_session(&self, vm: String, session: SessionId) -> Result<VmState, String>;
            /// The machine as one session sees it.
            fn session_status(&self, vm: String, session: SessionId, gui: bool)
                -> Result<VmStatusResult, Failure>;
            fn session_resources(&self, vm: String, session: SessionId)
                -> Result<VmResourcesResult, Failure>;
            /// All but the autoscale flags of `params`.
            fn set_session_resources(&self, vm: String, params: VmResourcesSetParams)
                -> Result<(), Failure>;
            fn session_diff(&self, vm: String, session: SessionFolder, path: String)
                -> Result<VmDiffResult, Failure>;
            fn session_log(&self, vm: String, session: SessionId, tail_lines: u64)
                -> Result<VmLogResult, String>;
            fn session_processes(&self, vm: String, session: SessionId)
                -> Result<Vec<VmProcess>, String>;

            fn execs(&self, vm: String) -> Result<Vec<GuestExec>, String>;
            fn write_stdin(&self, vm: String, exec_id: String, data: Bytes, close: bool)
                -> Result<(), String>;
        }
        streams {
            /// Dropping the stream leaves the program running.
            fn spawn(&self, vm: String, session: SessionId, program: GuestProgram)
                -> Result<GuestEvent, String>;
            /// Follows a running program from where its output is now.
            fn follow(&self, vm: String, exec: GuestExec) -> Result<GuestEvent, String>;
        }
    }
}
