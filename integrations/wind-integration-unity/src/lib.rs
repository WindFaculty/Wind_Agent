//! `wind-integration-unity` — the WA07 Unity vertical slice.
//!
//! One Rust connector talks to a C# editor extension over the [`bridge`]
//! contract: a framed command queue where the external operation id is
//! persisted before the effect. The crate owns the engine version probe and
//! supported-operation matrix, stable resource identity with an exclusive
//! writer lease and crash-safe checkpoints, domain-reload recovery by
//! reconciliation, and an [`adapter`] over the WA05 integration SDK.
//!
//! No engine, license or GPU is faked: an operation that is not probed for the
//! pinned version is a capability gap, and a lost response after a domain
//! reload is reconciled, never blindly replayed.
//!
//! See `README.md` and `compatibility.md`.

#![allow(clippy::result_large_err)]

pub mod adapter;
pub mod bridge;
pub mod error;
pub mod fixture;
pub mod resource;
pub mod version;

pub use adapter::UnityAdapter;
pub use bridge::{
    BridgeCommand, BridgeGeneration, BridgeObservation, DomainReloadTracker, OperationQuery,
    UnityBridge,
};
pub use error::UnityError;
pub use fixture::{AssetRecord, FixtureUnityBridge, SharedUnityBridge};
pub use resource::{
    BinaryAssetLock, Checkpoint, ResourceLedger, Revision, UnityInstance, WriterLease,
};
pub use version::{
    EngineVersion, OperationState, OperationSupport, SupportMatrix, UNITY_OPERATIONS,
};
