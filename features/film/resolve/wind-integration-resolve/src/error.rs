//! Typed DaVinci Resolve integration failures.

use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ResolveError {
    #[error("unsupported resolve operation {operation:?}: {reason}")]
    CapabilityGap { operation: String, reason: String },
    #[error("invalid resolve request: {0}")]
    Invalid(String),
    #[error("no DaVinci Resolve installation found at {0}")]
    NotFound(String),
    #[error("resolve version probe is unusable: {0}")]
    ProbeUnusable(String),
    /// The located install is outside the pinned 21.x series.
    #[error("resolve {expected}.x is required but found {found}")]
    VersionLocked { expected: String, found: String },
    /// Resolve was up and refused a foreign-process scripting connection.
    ///
    /// The cause on this install was established by opening the Preferences UI:
    /// the free edition has **no "External scripting using" control**, so
    /// `System.Scripting.Mode` can never be written and the scripting server
    /// never starts. That is an edition limit, not a settable preference.
    ///
    /// Retrying never clears it, so this is non-retryable; the ungated
    /// interchange route ([`crate::interchange`]) can still take the work.
    #[error(
        "resolve at {0} refused an external scripting connection: the free edition has no \
         'External scripting using' control, so no scripting server is started. \
         Use the interchange handoff instead"
    )]
    ScriptingUnavailable(String),
    /// `fuscript` ran, exited cleanly, and reported no connection.
    #[error("resolve scripting transport returned no result: {0}")]
    Transport(String),
    /// The in-app bridge answered but refused the request.
    ///
    /// Distinct from [`ResolveError::Transport`]: the app was reached and
    /// declined, so a retry returns the same answer.
    #[error("resolve bridge refused {op}: {reason}")]
    BridgeRefused { op: String, reason: String },
    #[error("resolve io error: {message}")]
    Io { message: String },
}

impl ResolveError {
    /// Whether retrying the same call can plausibly succeed.
    ///
    /// The edition gate and the version lock are licence/install facts, not
    /// transient ones, so they are excluded: a retry loop that kept them would
    /// spin for the full timeout on a machine that can never connect.
    pub fn is_recoverable(&self) -> bool {
        matches!(self, ResolveError::Transport(_))
    }

    /// True when the ungated interchange route can still deliver the work.
    ///
    /// This is the call the orchestrator uses to pick a lane instead of
    /// failing the whole shot.
    pub fn has_interchange_fallback(&self) -> bool {
        matches!(
            self,
            ResolveError::ScriptingUnavailable(_) | ResolveError::NotFound(_)
        )
    }

    pub fn capability_gap(operation: impl Into<String>, reason: impl Into<String>) -> Self {
        ResolveError::CapabilityGap {
            operation: operation.into(),
            reason: reason.into(),
        }
    }

    /// A stable machine code for gates and diagnostics.
    pub fn code(&self) -> &'static str {
        match self {
            ResolveError::CapabilityGap { .. } => "RESOLVE_CAPABILITY_GAP",
            ResolveError::Invalid(_) => "RESOLVE_INVALID",
            ResolveError::NotFound(_) => "RESOLVE_NOT_FOUND",
            ResolveError::ProbeUnusable(_) => "RESOLVE_PROBE_UNUSABLE",
            ResolveError::VersionLocked { .. } => "RESOLVE_VERSION_LOCKED",
            ResolveError::ScriptingUnavailable(_) => "RESOLVE_SCRIPTING_UNAVAILABLE",
            ResolveError::Transport(_) => "RESOLVE_TRANSPORT",
            ResolveError::BridgeRefused { .. } => "RESOLVE_BRIDGE_REFUSED",
            ResolveError::Io { .. } => "RESOLVE_IO",
        }
    }
}

/// Build a [`ResolveError::Io`] from a path and a std error message.
pub fn io_error(message: impl Into<String>) -> ResolveError {
    ResolveError::Io {
        message: message.into(),
    }
}
