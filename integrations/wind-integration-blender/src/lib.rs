//! `wind-integration-blender` — WP10 Blender native and asset interchange.
//!
//! This crate owns the *domain* of editing a real 3D asset with Blender and
//! exporting exactly what Unreal needs, with no false completion:
//!
//! * **version lock & discovery** ([`discovery`]) — locate a Blender on the
//!   machine (`BLENDER_PATH`, `PATH`, the Windows install root) and admit only
//!   the pinned 4.5.x series; every operation runs `--background`;
//! * **headless scripting** ([`scripting`]) — generate `bpy` programs, run them
//!   with `--background --factory-startup --python`, and parse a single
//!   machine-readable `WIND_RESULT=` line;
//! * **scene truth** ([`scene`]) — `SceneInspectionReport` with objects,
//!   vertex/polygon counts, materials, resolved texture paths, bounding box and
//!   normalization, plus explicit **AC20** validation findings;
//! * **effect matrix** ([`effects`]) — `EffectSupportClass`
//!   (`Supported`/`BakeRequired`/`RecreateInUnreal`/`Unsupported`);
//! * **operation lifecycle** ([`operations`]) — per-`.blend` exclusive locks,
//!   checkpoints and rollback, timeout and cancellation;
//! * **manifest** ([`manifest`]) — `BlenderAssetManifest` binding source asset,
//!   `.blend` revisions, exports, inspection and defects.
//!
//! Script generation lives in [`pipeline`]; process mechanics are a port so CI
//! can run a deterministic [`fixture`] without a local Blender.

#![forbid(unsafe_code)]

pub mod discovery;
pub mod effects;
pub mod error;
pub mod fixture;
pub mod hash;
pub mod manifest;
pub mod operations;
pub mod pipeline;
pub mod scene;
pub mod scripting;
pub mod tool;

pub use discovery::{
    default_candidates, discover, discover_with, parse_probe, probe, require_install,
    BlenderDiscovery, BlenderInstall, BLENDER_PATH_ENV, LOCKED_SERIES_MAJOR, LOCKED_SERIES_MINOR,
    LOCKED_VERSION_LABEL,
};
pub use effects::{
    blocking_effects, classify, classify_all, classify_effect, require_supported,
    EffectClassification, EffectSupportClass,
};
pub use error::{io_error, BlenderError};
pub use fixture::{FixtureBlender, FixtureScript};
pub use hash::{sha256_file, sha256_hex};
pub use manifest::{
    artifact_for, now_ms, relative_path, BlendRevision, BlenderArtifact, BlenderAssetManifest,
    BlenderFileRole, SourceAsset, BLENDER_MANIFEST_SCHEMA_VERSION,
};
pub use operations::{
    BlendLease, BlendLock, CheckpointStore, OperationGuard, OperationState,
};
pub use pipeline::{
    export_blend, import_and_normalize, import_normalize_and_save, inspect_blend,
    thumbnail_render,
};
pub use scene::{
    is_metric_scale, validate_scene, EffectObservation, FindingSeverity, MaterialMetadata,
    NormalizationRecord, ObjectMetadata, OriginPolicy, SceneInspectionReport, SceneValidation,
    TextureMetadata, ValidationFinding, ORIGIN_BOTTOM_CENTER, ORIGIN_GEOMETRY, TARGET_ORIENTATION,
    TARGET_UNIT,
};
pub use scripting::{
    BpyScript, BlenderScriptRunner, CancelHandle, ScriptOutcome, RESULT_MARKER,
};
pub use tool::{
    handshake, tool_definitions, validate_definitions, BLENDER_EXPORT_TOOL_NAME,
    BLENDER_INSPECT_TOOL_NAME, BLENDER_NORMALIZE_TOOL_NAME, BLENDER_READ_PERMISSION,
    BLENDER_TOOL_VERSION, BLENDER_WRITE_PERMISSION, BLEND_RESOURCE_KIND,
};
