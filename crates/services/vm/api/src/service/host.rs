//! What the machine service asks of its host.

use std::fmt;

use serde::{Deserialize, Serialize};
use windagent_service::service;
use windagent_types::{SessionId, ToolCallId, TurnId, VersionToken};

use crate::{VmDisplayLeaseHolder, VmSyncEntry};

/// An open port of the model gateway with its own token.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayAccess {
    pub port: u16,
    pub token: String,
}

impl fmt::Debug for GatewayAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GatewayAccess")
            .field("port", &self.port)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// What to do with one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FolderWrite {
    Create(String),
    Replace(String),
    Delete,
}

/// One checked change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderChange {
    pub path: String,
    pub write: FolderWrite,
    /// The version the change was checked against; `None` for a new file.
    pub version: Option<VersionToken>,
}

/// Who caused a change: the session, and the command when there was one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeOrigin {
    pub session_id: SessionId,
    pub call: Option<CallOrigin>,
}

/// The turn and tool call an import after a command belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallOrigin {
    pub turn_id: TurnId,
    pub tool_call_id: ToolCallId,
}

service! {
    /// Files coming out of a guest go through the host, so that they are
    /// recorded and can be undone like any other edit.
    pub trait VmHost, client VmHostClient, handler VmHostHandler {
        calls {
            /// Opens a door to the model gateway that only the guest of this
            /// session uses. The one before it closes.
            fn open_gateway(&self, session: SessionId) -> Result<GatewayAccess, String>;
            /// Closes the door with this token, if it is still the one in use.
            fn close_gateway(&self, session: SessionId, token: String) -> Result<(), String>;

            /// Goes up with every recorded change in the folder of the session.
            fn revision(&self, session: SessionId) -> Result<u64, String>;
            /// Checks one change against the file as it is now, without
            /// writing. The error is the reason shown to the user.
            fn check(&self, session: SessionId, path: String, write: FolderWrite)
                -> Result<Option<VersionToken>, String>;
            /// Writes all changes as one, or none of them. A file that changed
            /// since `check` makes the whole call fail.
            fn commit(&self, origin: ChangeOrigin, changes: Vec<FolderChange>)
                -> Result<(), String>;

            /// The screen is up: `display` is the X display, `socket` the GUI
            /// driver. Answered once the agent of the session knows.
            fn screen_ready(
                &self,
                session: SessionId,
                display: String,
                socket: String,
                holder: VmDisplayLeaseHolder,
            ) -> Result<(), String>;
        }
        posts {
            /// The service stopped the machine by itself.
            fn machine_stopped(&self, session: SessionId);
            fn exec_output(&self, session: SessionId, exec_id: String, text: String);
            fn synced(&self, session: SessionId, entry: VmSyncEntry);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gateway_access_debug_redacts_token() {
        let access = GatewayAccess {
            port: 4321,
            token: "secret-gateway-token".to_string(),
        };
        let rendered = format!("{access:?}");
        assert!(rendered.contains("4321"), "{rendered}");
        assert!(rendered.contains("<redacted>"), "{rendered}");
        assert!(!rendered.contains("secret-gateway-token"), "{rendered}");
    }
}
