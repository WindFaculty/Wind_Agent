//! Transport-agnostic control server (WA03.P1.T2/P5.T1).
//!
//! [`ControlServer`] turns encoded request frames into encoded response frames.
//! It is deliberately independent of Windows: the host wires it to a named pipe
//! (`wind-platform::ipc`) and tests wire it to a loopback transport. Bad JSON,
//! unknown methods and oversized/ill-formed frames all fail closed into a typed
//! failure response, and the server itself never goes down for a bad peer.

use crate::control::contract::ControlService;
use std::fmt;
use wind_kernel::{ErrorCode, RequestId, RuntimeError};
use wind_protocol::control::{ControlRequest, ControlResponse, MAX_CONTROL_MESSAGE_BYTES};

/// A malformed request cannot carry a real request id; clients still get a
/// deterministic, well-formed failure.
const MALFORMED_REQUEST_ID: &str = "req-malformed";

pub struct ControlServer<S: ControlService> {
    service: S,
    max_frame: usize,
}

impl<S: ControlService> ControlServer<S> {
    pub fn new(service: S) -> Self {
        Self {
            service,
            max_frame: MAX_CONTROL_MESSAGE_BYTES,
        }
    }

    pub fn with_max_frame(mut self, max_frame: usize) -> Self {
        self.max_frame = max_frame;
        self
    }

    pub fn max_frame(&self) -> usize {
        self.max_frame
    }

    pub fn service(&self) -> &S {
        &self.service
    }

    /// Decode, dispatch and encode one request frame.
    pub fn respond(&self, frame: &[u8]) -> Vec<u8> {
        let response = match std::str::from_utf8(frame) {
            Ok(text) => match ControlRequest::from_json_str(text) {
                Ok(request) => self.service.handle(&request),
                Err(contract) => malformed_response(contract.to_string()),
            },
            Err(error) => malformed_response(format!("request is not UTF-8: {error}")),
        };
        match response.to_json_string() {
            Ok(json) => json.into_bytes(),
            Err(error) => synthetic_failure(format!("cannot encode response: {error}")),
        }
    }
}

fn malformed_response(reason: String) -> ControlResponse {
    let request_id = RequestId::new(MALFORMED_REQUEST_ID).expect("static request id");
    ControlResponse::failure(
        request_id,
        RuntimeError::new(ErrorCode::ProtocolError, reason, MALFORMED_REQUEST_ID),
    )
}

fn synthetic_failure(reason: String) -> Vec<u8> {
    let fallback = serde_json::json!({
        "request_id": MALFORMED_REQUEST_ID,
        "protocol_version": wind_protocol::control::CURRENT_CONTROL_PROTOCOL_VERSION,
        "ok": false,
        "error": {
            "code": "PROTOCOL_ERROR",
            "message_safe": reason,
            "retryable": false,
            "correlation_id": MALFORMED_REQUEST_ID,
            "details_safe": null,
        }
    });
    fallback.to_string().into_bytes()
}

/// Server-side loop error: the transport failed (fail closed, host survives).
#[derive(Debug, PartialEq, Eq)]
pub enum ServerError {
    ConnectionClosed,
    Frame(wind_platform::ipc::FrameError),
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ServerError::ConnectionClosed => f.write_str("control connection closed"),
            ServerError::Frame(error) => write!(f, "control framing error: {error}"),
        }
    }
}

impl std::error::Error for ServerError {}

impl<S: ControlService> ControlServer<S> {
    /// Serve one connection until the peer disconnects. `recv` returns
    /// `Ok(None)` on a clean close; a framing error stops the connection but is
    /// returned so the caller can keep accepting new peers.
    pub fn serve<R, W>(&self, mut recv: R, mut send: W) -> Result<(), ServerError>
    where
        R: FnMut() -> Result<Option<Vec<u8>>, wind_platform::ipc::FrameError>,
        W: FnMut(&[u8]) -> Result<(), wind_platform::ipc::FrameError>,
    {
        loop {
            let frame = recv().map_err(ServerError::Frame)?;
            let Some(frame) = frame else {
                return Ok(());
            };
            let response = self.respond(&frame);
            send(&response).map_err(ServerError::Frame)?;
        }
    }
}
