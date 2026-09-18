//! `wind-integration-unreal` — the WA07 Unreal vertical slice.
//!
//! The bridge-selection spike records, per operation, whether Remote Control,
//! Editor Scripting or the native plugin is used and under which
//! version/runtime limits. Crash recovery reconciles by external operation id
//! and binary assets carry a checkpoint plus a semantic diff instead of a byte
//! merge.
//!
//! See `README.md` and `compatibility.md`.

#![allow(clippy::result_large_err)]

pub mod adapter;
pub mod bridge;
pub mod error;
pub mod fixture;
pub mod resource;
pub mod version;

pub use adapter::UnrealAdapter;
pub use bridge::{
    CrashReconnectTracker, EditorGeneration, OperationQuery, UnrealBridge, WorldCommand,
    WorldObservation,
};
pub use error::UnrealError;
pub use fixture::{AssetRecord, FixtureUnrealBridge, SharedUnrealBridge};
pub use resource::{
    semantic_diff, AssetCheckpoint, CheckpointLedger, AssetDiff,
};
pub use version::{BridgeDecision, BridgeKind, BridgeSpike, EngineVersion, UNREAL_OPERATIONS};
