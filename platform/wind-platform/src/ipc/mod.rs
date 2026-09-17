//! Local IPC mechanics for the host control plane (WA03.P1/P5).
//!
//! This module owns the transport, not the protocol:
//!
//! * [`frame`] — length-prefixed framing with a hard size ceiling and typed
//!   truncation/oversize errors;
//! * [`peer`] — client process attribution and the fail-closed [`PeerPolicy`];
//! * [`pipe`] — Windows named-pipe instances with a restrictive DACL,
//!   first-instance squat protection and framed duplex I/O.
//!
//! It never imports a capability or a business type; the control vocabulary
//! lives in `wind-protocol::control`.

pub mod frame;
pub mod peer;
pub mod pipe;

pub use frame::{
    encode_frame, read_frame, write_frame, FrameError, DEFAULT_MAX_FRAME_BYTES, FRAME_HEADER_BYTES,
};
pub use peer::{PeerError, PeerIdentity, PeerPolicy};
pub use pipe::{
    control_pipe_name, validate_channel, IpcError, NamedPipeClient, NamedPipeConnection,
    NamedPipeListener, PipeOptions, DEFAULT_PIPE_SDDL, DENY_OWNER_PIPE_SDDL,
};
