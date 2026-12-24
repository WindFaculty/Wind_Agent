//! Errors of the engine; their types are part of the workspace contract.

pub use windagent_workspace_api::{WorkspaceError, slash_path};

/// An operating-system call failed.
pub(crate) fn platform(error: windagent_platform::PlatformError) -> WorkspaceError {
    WorkspaceError::Platform(error.to_string())
}
