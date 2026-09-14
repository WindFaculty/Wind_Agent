//! Filesystem adapters (P13).
//!
//! The artifact store implements atomic finalize, metadata-last commit order
//! and orphan reconciliation over `wind_platform::filesystem` primitives.
//! Moved from the removed `wind-artifacts` crate.

pub mod artifacts;
pub mod error;

pub use artifacts::{
    ArtifactInspection, ArtifactStore, ArtifactView, OrphanScanReport, WriteRequest,
};
pub use error::ArtifactError;
