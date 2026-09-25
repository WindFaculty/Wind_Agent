//! Lightweight reference to a committed event.

use wind_kernel::{EventId, SessionId};

/// Lightweight reference to a committed event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventPointer {
    pub event_id: EventId,
    pub session_id: SessionId,
    pub sequence: u64,
}
