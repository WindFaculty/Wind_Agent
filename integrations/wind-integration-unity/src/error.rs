//! Typed Unity integration failures.
//!
//! A missing engine/version is a capability gap, never a guessed API call; a
//! domain reload is a recoverable interruption that must be reconciled by
//! external operation id before any retry. WP13 adds the discovery, ingest,
//! scene and negative-outcome failures of the Unity native slice.

use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum UnityError {
    #[error("unsupported unity operation {operation:?}: {reason}")]
    CapabilityGap { operation: String, reason: String },
    #[error("unity bridge protocol error: {0}")]
    Protocol(String),
    #[error("unity bridge rejected the command: {0}")]
    Rejected(String),
    #[error("domain reload interrupted command {0}; reconcile before retry")]
    DomainReload(String),
    #[error("resource conflict: {0}")]
    Conflict(String),
    #[error("stale revision for {resource}: expected {expected}, found {found}")]
    StaleRevision {
        resource: String,
        expected: u64,
        found: u64,
    },
    #[error("invalid unity request: {0}")]
    Invalid(String),
    #[error("unsupported unity operation: {0}")]
    Unsupported(String),
    /// WP13: the located editor is outside the supported series.
    #[error("unity editor {expected}.x is required but found {found}")]
    VersionLocked { expected: String, found: String },
    /// WP13: no editor executable was located on the machine.
    #[error("no Unity editor found at {0}")]
    EditorNotFound(String),
    /// WP13: no Unity Hub was located on the machine.
    #[error("no Unity Hub found at {0}")]
    HubNotFound(String),
    /// WP13: a version/probe output could not be parsed.
    #[error("unity probe is unusable: {0}")]
    ProbeUnusable(String),
    /// WP13: an ingest could not place every asset.
    #[error("unity ingest incomplete: {0}")]
    IngestIncomplete(String),
    /// WP13: an existing `.meta` file disagrees with the asset identity.
    #[error("unity .meta conflict: {0}")]
    MetaConflict(String),
    /// WP13: a scene hierarchy operation failed.
    #[error("unity scene error: {0}")]
    Scene(String),
    /// WP13: filesystem failure in the native slice.
    #[error("unity io error: {0}")]
    Io(String),
    /// WP13: the editor reported C# compile errors.
    #[error("unity compile failed with {0} diagnostic(s)")]
    CompileFailed(usize),
    /// WP13: the editor test runner reported failures.
    #[error("unity test run failed with {0} failing test(s)")]
    TestsFailed(usize),
    /// WP13: a headless batchmode run exceeded its timeout.
    #[error("unity batchmode run timed out after {0}ms")]
    RunnerTimeout(u64),
}

impl UnityError {
    pub fn is_recoverable(&self) -> bool {
        matches!(self, UnityError::DomainReload(_) | UnityError::Protocol(_))
    }

    pub fn capability_gap(operation: impl Into<String>, reason: impl Into<String>) -> Self {
        UnityError::CapabilityGap {
            operation: operation.into(),
            reason: reason.into(),
        }
    }

    /// A stable machine code for gates and diagnostics.
    pub fn code(&self) -> &'static str {
        match self {
            UnityError::CapabilityGap { .. } => "UNITY_CAPABILITY_GAP",
            UnityError::Protocol(_) => "UNITY_PROTOCOL",
            UnityError::Rejected(_) => "UNITY_REJECTED",
            UnityError::DomainReload(_) => "UNITY_DOMAIN_RELOAD",
            UnityError::Conflict(_) => "UNITY_CONFLICT",
            UnityError::StaleRevision { .. } => "UNITY_STALE_REVISION",
            UnityError::Invalid(_) => "UNITY_INVALID",
            UnityError::Unsupported(_) => "UNITY_UNSUPPORTED",
            UnityError::VersionLocked { .. } => "UNITY_VERSION_LOCKED",
            UnityError::EditorNotFound(_) => "UNITY_EDITOR_NOT_FOUND",
            UnityError::HubNotFound(_) => "UNITY_HUB_NOT_FOUND",
            UnityError::ProbeUnusable(_) => "UNITY_PROBE_UNUSABLE",
            UnityError::IngestIncomplete(_) => "UNITY_INGEST_INCOMPLETE",
            UnityError::MetaConflict(_) => "UNITY_META_CONFLICT",
            UnityError::Scene(_) => "UNITY_SCENE",
            UnityError::Io(_) => "UNITY_IO",
            UnityError::CompileFailed(_) => "UNITY_COMPILE_FAILED",
            UnityError::TestsFailed(_) => "UNITY_TESTS_FAILED",
            UnityError::RunnerTimeout(_) => "UNITY_RUNNER_TIMEOUT",
        }
    }
}
