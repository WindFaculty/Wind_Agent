//! `wind-integration-unity` — the WA07 Unity vertical slice and the WP13 Unity
//! native slice.
//!
//! One Rust connector talks to a C# editor extension over the [`bridge`]
//! contract: a framed command queue where the external operation id is
//! persisted before the effect. The crate owns the engine version probe and
//! supported-operation matrix, stable resource identity with an exclusive
//! writer lease and crash-safe checkpoints, domain-reload recovery by
//! reconciliation, and an [`adapter`] over the WA05 integration SDK.
//!
//! WP13 (Milestone M5) adds the native slice on top of that infrastructure:
//!
//! * **discovery** ([`discovery`]) — locate Unity Hub and a supported editor,
//!   parse versions, generate the headless batchmode command and run it through
//!   a port with a deterministic fixture when no editor is installed;
//! * **ingest** ([`ingest`]) — copy WP10 Blender / WP09 Meshy assets into
//!   `Assets/...` with deterministic, content-hashed `.meta` GUIDs that survive
//!   re-import without duplication;
//! * **scene** ([`scene`]) — hierarchy inspection, property mutation from a
//!   checkpoint, rollback and the writer/binary-asset locks;
//! * **manifest** ([`manifest`]) — `UnityProjectManifest` asset/scene inventory
//!   that refuses duplicate identities;
//! * **diagnostics** ([`diagnostics`]) — structured C# compile errors and Unity
//!   Test Runner failures, never a hardcoded success.
//!
//! No engine, license or GPU is faked: an operation that is not probed for the
//! pinned version is a capability gap, a lost response after a domain reload is
//! reconciled and never blindly replayed, and a machine without an editor
//! prints `[WP13][BLOCKED_EXTERNAL]`.
//!
//! See `README.md` and `compatibility.md`.

#![allow(clippy::result_large_err)]

pub mod adapter;
pub mod bridge;
pub mod diagnostics;
pub mod discovery;
pub mod error;
pub mod fixture;
pub mod ingest;
pub mod manifest;
pub mod resource;
pub mod scene;
pub mod version;

pub use adapter::UnityAdapter;
pub use bridge::{
    BridgeCommand, BridgeGeneration, BridgeObservation, DomainReloadTracker, OperationQuery,
    UnityBridge,
};
pub use diagnostics::{
    classify_unity_run, parse_compile_output, parse_nunit_xml, parse_test_runner_json,
    CompileDiagnostic, DiagnosticSeverity, TestFailure, TestRunReport, UnityOperationOutcome,
};
pub use discovery::{
    discover, discover_hub, discover_with, parse_installed_editors, probe_editor,
    require_editor, scan_editor_root, BatchmodeCall, BatchmodePlan, FixtureUnityRunner,
    ProcessUnityRunner, UnityDiscovery, UnityHeadlessRunner, UnityHubInstall, UnityInstall,
    UnityRunOutcome, UnityVersion, BLOCKED_EXTERNAL, MINIMUM_SERIES_MAJOR, MINIMUM_SERIES_MINOR,
    MINIMUM_VERSION_LABEL, UNITY_EDITOR_PATH_ENV, UNITY_EXECUTABLE_NAME, UNITY_HUB_PATH_ENV,
    WINDOWS_EDITOR_ROOT, WINDOWS_HUB_PATH,
};
pub use error::UnityError;
pub use fixture::{AssetRecord, FixtureUnityBridge, SharedUnityBridge};
pub use ingest::{
    guid_for_bytes, guid_from_content_hash, importer_for_extension, ingest_from_blender,
    ingest_from_meshy, place_asset, sha256_hex, UnityAssetIngest, UnityImporterKind, UnityMetaFile,
    META_FILE_FORMAT_VERSION, UNITY_ASSET_ROOT,
};
pub use manifest::{
    now_ms, UnityAssetEntry, UnityProjectManifest, UnitySceneEntry,
    UNITY_PROJECT_MANIFEST_SCHEMA_VERSION,
};
pub use resource::{
    BinaryAssetLock, Checkpoint, ResourceLedger, Revision, UnityInstance, WriterLease,
};
pub use scene::{
    PropertyChange, SceneEditor, SceneHierarchy, SceneNode, SceneNodeView, TransformValue,
    UnityComponent, UnityScene,
};
pub use version::{
    EngineVersion, OperationState, OperationSupport, SupportMatrix, UNITY_OPERATIONS,
};
