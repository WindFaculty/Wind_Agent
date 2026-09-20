//! Platform primitives (P06, extended in P09/P10).
//!
//! The platform owns infrastructure mechanics that capabilities must not embed:
//! managed process execution (`process`), filesystem mechanics
//! (`filesystem`), SQLite database mechanics (`database`), messaging
//! primitives (`messaging`), OS-specific launchers (`os/windows`, portable
//! `std::process` elsewhere) and raw host probes (sandbox capabilities,
//! credential store). It depends only on `wind-kernel` for primitives and
//! never imports capability business types.

pub mod backup;
pub mod configuration;
pub mod database;
pub mod error;
pub mod filesystem;
pub mod ipc;
pub mod isolation;
pub mod launch;
pub mod messaging;
pub mod observability;
pub mod os;
pub mod process;
pub mod restore;

pub use backup::{
    create_backup, verify_backup, BackupEntry, BackupError, BackupManifest, BackupMetadata,
    BackupReceipt, BackupSource, BackupVerification, ConsistencyMode, StoreKind,
};
pub use error::PlatformError;
pub use launch::{
    verify_launch, ArtifactPin, LaunchManifest, LaunchVerify, VerifiedLaunch,
};
pub use process::{
    sanitized_environment, AppContainerPolicy, CapturedOutput, ProcessManager, ProcessOutcome,
    ProcessSandbox, ProcessSpec, ProcessState, ProcessStatus, StartObserver,
    DEFAULT_OUTPUT_CAP_BYTES, DEFAULT_TIMEOUT_MS, MAX_OUTPUT_CAP_BYTES,
};
pub use restore::{
    invalidate_leases, rebuild_index, reconcile_effects, resolve_credentials, restore,
    CredentialRef, CredentialResolution, EffectReconciliation, ExternalEffect, ExternalObservation,
    ExternalProbe, IndexEntry, IndexRebuildReport, InvalidatedLease, LeaseRecord, RestoreError,
    RestorePlan, RestoreReport, RestoreRequest,
};
