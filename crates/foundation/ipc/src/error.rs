//! Errors of the local IPC layer. Secrets and tokens never appear in them.

use std::fmt;

/// JSON-RPC error object returned by a peer.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    pub fn with_data(mut self, data: serde_json::Value) -> Self {
        self.data = Some(data);
        self
    }

    /// Standard cancellation error (`-32800`).
    pub fn cancelled() -> Self {
        Self::new(-32800, "request cancelled")
    }

    /// Standard internal error (`-32603`).
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(-32603, message)
    }
}

#[derive(Debug)]
pub enum IpcError {
    Io(std::io::Error),
    Json(serde_json::Error),
    FrameTooLarge { size: usize, max: usize },
    InvalidFrame(String),
    InvalidMessage(String),
    AuthFailed,
    BuildMismatch { local: String, remote: String },
    Closed,
    Cancelled,
    Timeout,
    Rpc(RpcError),
    Unsupported(String),
    Poisoned,
}

impl fmt::Display for IpcError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "ipc i/o error: {error}"),
            Self::Json(error) => write!(formatter, "ipc json error: {error}"),
            Self::FrameTooLarge { size, max } => {
                write!(formatter, "ipc frame is {size} bytes, limit {max}")
            }
            Self::InvalidFrame(reason) => write!(formatter, "invalid ipc frame: {reason}"),
            Self::InvalidMessage(reason) => write!(formatter, "invalid JSON-RPC message: {reason}"),
            Self::AuthFailed => formatter.write_str("ipc handshake rejected"),
            Self::BuildMismatch { local, remote } => {
                write!(
                    formatter,
                    "ipc build mismatch: local {local}, remote {remote}"
                )
            }
            Self::Closed => formatter.write_str("ipc connection closed"),
            Self::Cancelled => formatter.write_str("ipc request cancelled"),
            Self::Timeout => formatter.write_str("ipc handshake timed out"),
            Self::Rpc(error) => write!(formatter, "rpc error {}: {}", error.code, error.message),
            Self::Unsupported(reason) => write!(formatter, "ipc unsupported: {reason}"),
            Self::Poisoned => formatter.write_str("ipc state is poisoned"),
        }
    }
}

impl std::error::Error for IpcError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Json(error) => Some(error),
            _ => None,
        }
    }
}

impl From<std::io::Error> for IpcError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for IpcError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

pub type Result<T> = std::result::Result<T, IpcError>;
