//! Typed Unreal integration failures.

use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum UnrealError {
    #[error("unsupported unreal operation {operation:?}: {reason}")]
    CapabilityGap { operation: String, reason: String },
    #[error("unreal bridge protocol error: {0}")]
    Protocol(String),
    #[error("unreal editor crashed during operation {0}; reconcile before retry")]
    Crash(String),
    #[error("unreal bridge rejected the command: {0}")]
    Rejected(String),
    #[error("invalid unreal request: {0}")]
    Invalid(String),
    #[error("unsupported unreal operation: {0}")]
    Unsupported(String),
    /// WP11: the located engine is outside the pinned 5.8.x series.
    #[error("unreal engine {expected}.x is required but found {found}")]
    VersionLocked { expected: String, found: String },
    /// WP11: no engine executable was located on the machine.
    #[error("no Unreal engine found at {0}")]
    EngineNotFound(String),
    /// WP11: the engine's version metadata could not be parsed.
    #[error("unreal version probe is unusable: {0}")]
    ProbeUnusable(String),
    /// WP11/AC20: an ingested asset is missing a texture/material/mesh.
    #[error("unreal ingest incomplete: {0}")]
    IncompleteAsset(String),
    /// WP11/AC21: the frame render was interrupted at a specific frame.
    #[error("unreal render of shot {shot_id} interrupted at frame {frame}")]
    RenderInterrupted { shot_id: String, frame: u32 },
    /// WP11: an immutable (pinned) sequence revision was mutated in place.
    #[error("level sequence revision {revision} is pinned and immutable: {reason}")]
    FrozenRevision { revision: u32, reason: String },
    /// WP11: filesystem failure in the cinematic pipeline.
    #[error("unreal io error: {message}")]
    Io { message: String },
    /// WP11: an FFmpeg command used by the master export failed.
    #[error("unreal media command failed: {command}: {reason}")]
    Media { command: String, reason: String },
}

impl UnrealError {
    pub fn is_recoverable(&self) -> bool {
        matches!(self, UnrealError::Crash(_) | UnrealError::Protocol(_))
    }

    pub fn capability_gap(operation: impl Into<String>, reason: impl Into<String>) -> Self {
        UnrealError::CapabilityGap {
            operation: operation.into(),
            reason: reason.into(),
        }
    }

    /// A stable machine code for gates and diagnostics.
    pub fn code(&self) -> &'static str {
        match self {
            UnrealError::CapabilityGap { .. } => "UNREAL_CAPABILITY_GAP",
            UnrealError::Protocol(_) => "UNREAL_PROTOCOL",
            UnrealError::Crash(_) => "UNREAL_CRASH",
            UnrealError::Rejected(_) => "UNREAL_REJECTED",
            UnrealError::Invalid(_) => "UNREAL_INVALID",
            UnrealError::Unsupported(_) => "UNREAL_UNSUPPORTED",
            UnrealError::VersionLocked { .. } => "UNREAL_VERSION_LOCKED",
            UnrealError::EngineNotFound(_) => "UNREAL_ENGINE_NOT_FOUND",
            UnrealError::ProbeUnusable(_) => "UNREAL_PROBE_UNUSABLE",
            UnrealError::IncompleteAsset(_) => "UNREAL_INCOMPLETE_ASSET",
            UnrealError::RenderInterrupted { .. } => "UNREAL_RENDER_INTERRUPTED",
            UnrealError::FrozenRevision { .. } => "UNREAL_FROZEN_REVISION",
            UnrealError::Io { .. } => "UNREAL_IO",
            UnrealError::Media { .. } => "UNREAL_MEDIA",
        }
    }
}

/// Build an [`UnrealError::Io`] from a path and a std error message.
pub fn io_error(message: impl Into<String>) -> UnrealError {
    UnrealError::Io {
        message: message.into(),
    }
}
