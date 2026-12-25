//! The live screen of a guest, and who controls it.
//!
//! In the machine that sessions share every session has a screen of its own, so
//! these methods need `session_id` there. Other machines have one screen.

use windagent_api_macros::dto;

use crate::ns::vm::StreamTicket;
use crate::value::{Empty, SessionId, VmId};

crate::methods! {
    group D;
    /// Starts showing the screen and returns where to connect the viewer. Fails at
    /// once with `invalid_state` while the shared machine still installs a desktop.
    command "vm.display.open" VmDisplayOpen(VmDisplayOpenParams) -> VmDisplayOpenResult, timeout_ms 180_000;
    /// Stops showing the screen.
    command "vm.display.close" VmDisplayClose(VmDisplayParams) -> Empty;
    /// Who is connected and who holds control.
    query "vm.display.status" VmDisplayStatusGet(VmDisplayParams) -> VmDisplayStatus;
    /// A new ticket to connect the viewer again.
    command "vm.display.ticket" VmDisplayTicket(VmDisplayParams) -> StreamTicket;
    /// Hands keyboard and mouse to the user or back to the agent.
    command "vm.display.lease" VmDisplayLeaseSet(VmDisplayLeaseParams) -> VmDisplayStatus;
}

/// Whose keyboard and mouse reach the guest. The other side is refused.
#[dto]
pub enum VmDisplayHolder {
    Agent,
    Human,
}

#[dto]
pub struct VmDisplayStatus {
    pub vm_id: VmId,
    /// Whose screen it is, in the shared machine.
    pub session_id: Option<SessionId>,
    /// The screen server in the guest is connected.
    pub guest_connected: bool,
    pub viewer_connected: bool,
    pub holder: VmDisplayHolder,
}

#[dto]
pub struct VmDisplayParams {
    pub vm_id: VmId,
    /// Needed for the shared machine.
    pub session_id: Option<SessionId>,
}

#[dto]
pub struct VmDisplayOpenParams {
    pub vm_id: VmId,
    /// Needed for the shared machine.
    pub session_id: Option<SessionId>,
    /// 1280 when omitted.
    pub width: Option<u32>,
    /// 720 when omitted.
    pub height: Option<u32>,
}

#[dto]
pub struct VmDisplayOpenResult {
    pub status: VmDisplayStatus,
    pub stream: StreamTicket,
}

#[dto]
pub struct VmDisplayLeaseParams {
    pub vm_id: VmId,
    /// Needed for the shared machine.
    pub session_id: Option<SessionId>,
    pub holder: VmDisplayHolder,
}
