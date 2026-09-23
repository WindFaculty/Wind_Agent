//! Typed Blender integration errors.
//!
//! Every failure mode that WP10/AC20 must report explicitly has its own
//! variant, so a caller can never mistake "asset is incomplete" for success.
//! No variant ever carries a credential.

use thiserror::Error;

/// A Blender integration failure.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BlenderError {
    /// No `blender` executable could be located.
    #[error("blender executable not found; set BLENDER_PATH or install Blender 4.5 LTS")]
    NotFound,

    /// A Blender was found but its version is not the locked one.
    #[error("blender version {found} is not the locked {expected}")]
    VersionLocked { expected: String, found: String },

    /// A Blender probe produced no parsable version string.
    #[error("blender probe returned an unusable version string: {raw:?}")]
    ProbeUnusable { raw: String },

    /// The executable exists but could not be spawned.
    #[error("cannot launch blender at {path}: {message}")]
    Launch { path: String, message: String },

    /// A process exceeded its deadline and was terminated.
    #[error("blender operation timed out after {timeout_ms} ms")]
    Timeout { timeout_ms: u64 },

    /// A process was cancelled by the caller.
    #[error("blender operation was cancelled")]
    Cancelled,

    /// A process exited non-zero.
    #[error("blender exited with code {code}: {stderr}")]
    ProcessFailed { code: i32, stderr: String },

    /// A scripted payload was missing from the process output.
    #[error("blender did not emit the expected result marker {marker:?}")]
    MissingResult { marker: String },

    /// A JSON payload emitted by Blender could not be parsed.
    #[error("blender emitted an invalid result: {message}")]
    InvalidResult { message: String },

    /// The asset's geometry is structurally invalid (no mesh, degenerates).
    #[error("asset geometry is invalid: {message}")]
    InvalidGeometry { message: String },

    /// A referenced texture path does not resolve on disk.
    #[error("texture {name:?} references a missing file: {path}")]
    MissingTexture { name: String, path: String },

    /// The operation would have to overwrite a `.blend` that is locked by
    /// another in-flight operation.
    #[error("blend file {path} is locked by operation {owner}")]
    BlendLocked { path: String, owner: String },

    /// A checkpoint could not be created or restored.
    #[error("checkpoint {checkpoint} could not be {action}: {message}")]
    Checkpoint {
        checkpoint: String,
        action: String,
        message: String,
    },

    /// A `.blend` file failed to reopen independently.
    #[error("blend file {path} could not be reopened: {message}")]
    ReopenFailed { path: String, message: String },

    /// The operation was aborted because AC20 found blocking defects.
    #[error("asset {asset_id} is not complete: {defects:?}")]
    IncompleteAsset {
        asset_id: String,
        defects: Vec<String>,
    },

    /// A requested interchange format is not supported by the exporter.
    #[error("exchange format {format} is unsupported")]
    UnsupportedFormat { format: String },

    /// Filesystem failure while staging or persisting artifacts.
    #[error("blender I/O error: {message}")]
    Io { message: String },
}

impl BlenderError {
    /// Short machine-readable status used by events and manifests.
    pub fn code(&self) -> &'static str {
        match self {
            BlenderError::NotFound => "BLENDER_NOT_FOUND",
            BlenderError::VersionLocked { .. } => "BLENDER_VERSION_LOCKED",
            BlenderError::ProbeUnusable { .. } => "BLENDER_PROBE_UNUSABLE",
            BlenderError::Launch { .. } => "BLENDER_LAUNCH_FAILED",
            BlenderError::Timeout { .. } => "BLENDER_TIMEOUT",
            BlenderError::Cancelled => "BLENDER_CANCELLED",
            BlenderError::ProcessFailed { .. } => "BLENDER_PROCESS_FAILED",
            BlenderError::MissingResult { .. } => "BLENDER_MISSING_RESULT",
            BlenderError::InvalidResult { .. } => "BLENDER_INVALID_RESULT",
            BlenderError::InvalidGeometry { .. } => "BLENDER_INVALID_GEOMETRY",
            BlenderError::MissingTexture { .. } => "BLENDER_MISSING_TEXTURE",
            BlenderError::BlendLocked { .. } => "BLENDER_BLEND_LOCKED",
            BlenderError::Checkpoint { .. } => "BLENDER_CHECKPOINT_FAILED",
            BlenderError::ReopenFailed { .. } => "BLENDER_REOPEN_FAILED",
            BlenderError::IncompleteAsset { .. } => "BLENDER_INCOMPLETE_ASSET",
            BlenderError::UnsupportedFormat { .. } => "BLENDER_UNSUPPORTED_FORMAT",
            BlenderError::Io { .. } => "BLENDER_IO_ERROR",
        }
    }
}

/// Convenience constructor for filesystem failures.
pub fn io_error(error: impl std::fmt::Display) -> BlenderError {
    BlenderError::Io {
        message: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_failure_has_a_distinct_code() {
        let errors = [
            BlenderError::NotFound,
            BlenderError::VersionLocked {
                expected: "4.5".to_string(),
                found: "4.4".to_string(),
            },
            BlenderError::Timeout { timeout_ms: 1 },
            BlenderError::Cancelled,
            BlenderError::MissingTexture {
                name: "albedo".to_string(),
                path: "textures/albedo.png".to_string(),
            },
            BlenderError::BlendLocked {
                path: "a.blend".to_string(),
                owner: "op_1".to_string(),
            },
            BlenderError::IncompleteAsset {
                asset_id: "asset".to_string(),
                defects: vec!["missing texture".to_string()],
            },
        ];
        let codes: Vec<&str> = errors.iter().map(BlenderError::code).collect();
        let unique: std::collections::BTreeSet<&str> = codes.iter().copied().collect();
        assert_eq!(
            codes.len(),
            unique.len(),
            "codes must be distinct: {codes:?}"
        );
    }
}
