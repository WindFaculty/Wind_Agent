//! Control transport port (WA03.P1.T1/P3).
//!
//! [`ControlTransport`] is the seam between the shared client and the concrete
//! IPC mechanism. Production uses the Windows named pipe
//! (`wind-platform::ipc`) wired by `apps/host`; tests use [`LoopbackTransport`],
//! which calls a [`ControlServer`] in-process and can simulate host
//! unavailability to exercise reconnect/backoff.

use crate::control::contract::ControlService;
use crate::control::server::ControlServer;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TransportError {
    #[error("host unavailable: {0}")]
    Unavailable(String),
    #[error("transport I/O error: {0}")]
    Io(String),
    #[error("transport framing error: {0}")]
    Framing(String),
}

impl From<wind_platform::ipc::FrameError> for TransportError {
    fn from(error: wind_platform::ipc::FrameError) -> Self {
        TransportError::Framing(error.to_string())
    }
}

/// One request/response exchange. Implementations must be usable from a single
/// thread; the client owns the transport and drives reconnect.
pub trait ControlTransport: Send {
    fn exchange(&mut self, request: &[u8]) -> Result<Vec<u8>, TransportError>;

    /// Re-establish a broken connection. The loopback transport is a no-op.
    fn reconnect(&mut self) -> Result<(), TransportError> {
        Ok(())
    }
}

/// In-process transport used by tests and by the CLI fallback when the host
/// runs embedded. It calls the server directly, so the full wire
/// encode/decode/handle path is exercised without a pipe.
pub struct LoopbackTransport<S: ControlService> {
    server: Arc<ControlServer<S>>,
    remaining_outages: AtomicU64,
}

impl<S: ControlService> LoopbackTransport<S> {
    pub fn new(server: Arc<ControlServer<S>>) -> Self {
        Self {
            server,
            remaining_outages: AtomicU64::new(0),
        }
    }

    /// Fail the next `count` exchanges with `Unavailable` (host down), then
    /// recover — used to prove reconnect/backoff.
    pub fn with_outages(self, count: u64) -> Self {
        self.remaining_outages.store(count, Ordering::SeqCst);
        self
    }
}

impl<S: ControlService> ControlTransport for LoopbackTransport<S> {
    fn exchange(&mut self, request: &[u8]) -> Result<Vec<u8>, TransportError> {
        let remaining = self.remaining_outages.load(Ordering::SeqCst);
        if remaining > 0
            && self
                .remaining_outages
                .compare_exchange(remaining, remaining - 1, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        {
            return Err(TransportError::Unavailable(
                "simulated host outage".to_string(),
            ));
        }
        Ok(self.server.respond(request))
    }
}
