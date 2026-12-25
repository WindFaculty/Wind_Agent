//! Screens and terminals of machines. `shared` names the shared machine a
//! session works in; without it the session has a machine of its own.

use serde::{Deserialize, Serialize};
use windagent_service::{Bytes, service};
use windagent_types::{Failure, SessionId};

use crate::{
    VmDisplayLeaseHolder, VmDisplayOpenParams, VmDisplayOpenResult, VmDisplayStatusResult,
    VmTerminalReadResult,
};

/// Rows and columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSize {
    pub cols: u16,
    pub rows: u16,
}

/// A session in a shared machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedScreen {
    pub vm: String,
    /// The agent uses the screen too.
    pub gui: bool,
}

service! {
    pub trait Screens, client ScreensClient, handler ScreensHandler {
        calls {
            /// Prepares the screen of a session in a shared machine. Tells who
            /// controls it.
            fn prepare(&self, session: SessionId) -> Result<VmDisplayLeaseHolder, String>;
            /// Starts the desktop the agent uses, in the background. The host
            /// hears of it with `VmHost::screen_ready`.
            fn start_gui(&self, vm: String, session: SessionId) -> Result<(), String>;
            /// Why no screen of this shared machine can be opened now, if so.
            fn check_shared(&self, vm: String) -> Result<(), Failure>;

            fn open(&self, params: VmDisplayOpenParams, shared: Option<SharedScreen>)
                -> Result<VmDisplayOpenResult, Failure>;
            fn close(&self, session: SessionId, shared: Option<String>) -> Result<(), Failure>;
            /// Closes every open screen of every session and resets input leases.
            fn close_all(&self) -> Result<(), Failure>;
            fn status(&self, session: SessionId, shared: Option<String>)
                -> Result<VmDisplayStatusResult, Failure>;
            /// An address for one more viewer; it works once.
            fn ticket(&self, session: SessionId, shared: Option<String>)
                -> Result<String, Failure>;
            /// Says who controls the screen from now on.
            fn set_holder(
                &self,
                session: SessionId,
                shared: Option<String>,
                holder: VmDisplayLeaseHolder,
            ) -> Result<VmDisplayLeaseHolder, Failure>;
        }
    }
}

service! {
    pub trait Terminals, client TerminalsClient, handler TerminalsHandler {
        calls {
            fn open(&self, session: SessionId, shared: Option<String>, size: TerminalSize)
                -> Result<String, Failure>;
            fn read(&self, session: SessionId, terminal_id: String, offset: u64)
                -> Result<VmTerminalReadResult, Failure>;
            fn write(&self, session: SessionId, terminal_id: String, data: Bytes)
                -> Result<(), Failure>;
            fn resize(&self, session: SessionId, terminal_id: String, size: TerminalSize)
                -> Result<(), Failure>;
            fn close(&self, session: SessionId, terminal_id: String) -> Result<(), Failure>;
            /// Closes every terminal of every session.
            fn close_all(&self) -> Result<(), Failure>;
        }
    }
}
