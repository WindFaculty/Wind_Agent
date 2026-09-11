//! Artifact store (G02-08).

pub mod error;
pub mod store;

pub use error::ArtifactError;
pub use store::{ArtifactInspection, ArtifactStore, ArtifactView, OrphanScanReport, WriteRequest};
