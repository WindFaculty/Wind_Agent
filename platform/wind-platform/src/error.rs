//! Platform errors. Capability crates map these into their own taxonomy at the
//! adapter boundary; the platform never knows capability error codes.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("invalid arguments: {0}")]
    InvalidArguments(String),
    #[error("process spawn failed: {0}")]
    ProcessSpawn(String),
    #[error("unknown owned process: {0}")]
    ProcessNotFound(String),
    #[error("process is closed: {0}")]
    ProcessClosed(String),
    #[error("sandbox profile unsupported: {0}")]
    SandboxUnsupported(String),
    #[error("sandbox error: {0}")]
    Sandbox(String),
    #[error("invariant violation: {0}")]
    Invariant(String),
}
