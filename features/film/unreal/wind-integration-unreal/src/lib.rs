//! `wind-integration-unreal` — the WA07 Unreal vertical slice and the WP11
//! cinematic/FILM pipeline.
//!
//! WA07 records, per editor operation, whether Remote Control, Editor Scripting
//! or the native plugin is used and under which version/runtime limits. Crash
//! recovery reconciles by external operation id and binary assets carry a
//! checkpoint plus a semantic diff instead of a byte merge.
//!
//! WP11 (FILM-ACCEPT-01, AC21) adds the real production line:
//!
//! * **discovery** ([`discovery`]) — locate a 5.8.x engine, probe
//!   `Engine/Build/Build.version`, and run `UnrealEditor-Cmd.exe` headlessly
//!   through a port with a deterministic fixture for CI;
//! * **ingest** ([`ingest`]) — map the WP10 `BlenderAssetManifest` and WP09
//!   Meshy `AssetManifest` into `/Game/Cinematics/Shots/<shot_id>/...`;
//! * **sequence** ([`sequence`]) — shots, camera cuts and pinned, immutable
//!   `LevelSequenceRevision`s;
//! * **render** ([`render`]) — Movie Render Queue frame export and AC21 resume
//!   of the exact missing frame range;
//! * **timeline** ([`timeline`]) — per-shot dirty rebuild and an FFmpeg-concat
//!   master verified by the external decode oracle;
//! * **manifest** ([`manifest`]) — `UnrealSceneManifest` with SHA-256 checksums
//!   and full Meshy/Blender provenance.
//!
//! See `README.md` and `compatibility.md`.

#![allow(clippy::result_large_err)]

pub mod adapter;
pub mod bridge;
pub mod checksum;
pub mod discovery;
pub mod error;
pub mod fixture;
pub mod ingest;
pub mod manifest;
pub mod render;
pub mod resource;
pub mod sequence;
pub mod timeline;
pub mod tool;
pub mod version;

pub use adapter::UnrealAdapter;
pub use bridge::{
    CrashReconnectTracker, EditorGeneration, OperationQuery, UnrealBridge, WorldCommand,
    WorldObservation,
};
pub use checksum::{sha256_file, sha256_hex};
pub use discovery::{
    discover, discover_with, parse_build_version, probe_root, require_install,
    FixtureHeadlessRunner, HeadlessCall, HeadlessOutcome, HeadlessProbe, HeadlessRunner,
    ProcessHeadlessRunner, UnrealDiscovery, UnrealEngineVersion, UnrealInstall, BUILD_VERSION_REL,
    HEADLESS_EXECUTABLE_REL, LOCKED_SERIES_MAJOR, LOCKED_SERIES_MINOR, LOCKED_VERSION_LABEL,
    MRQ_COMMANDLET, UNREAL_ENGINE_PATH_ENV, WINDOWS_INSTALL_ROOT,
};
pub use error::{io_error, UnrealError};
pub use fixture::{AssetRecord, FixtureUnrealBridge, SharedUnrealBridge};
pub use ingest::{
    blender_file_hashes, ingest_shot_from_blender, ingest_shot_from_meshy, MaterialBinding,
    ShotAssetImport, UnrealAssetKind, UnrealAssetRef, CINEMATIC_CONTENT_ROOT,
};
pub use manifest::{ShotManifestEntry, UnrealSceneManifest, UNREAL_SCENE_MANIFEST_SCHEMA_VERSION};
pub use render::{
    resume_shot_render, FixtureFrameRenderer, FrameRange, FrameRenderer, RenderSettings,
    ShotRenderArgs, ShotRenderPlan, ShotRenderReport,
};
pub use resource::{semantic_diff, AssetCheckpoint, AssetDiff, CheckpointLedger};
pub use sequence::{
    now_ms, CameraCut, DialogueTrack, LevelSequence, LevelSequenceRevision, LightingPreset,
    ShotDefinition, Transform, CINEMATIC_FPS,
};
pub use timeline::{
    render_timeline, DecodeReport, FrameSequenceClipRenderer, MasterEncoder, ShotClipInfo,
    ShotClipRenderer, ShotTimeline, ShotTimelineEntry, TimelineRenderReport,
};
pub use tool::{
    handshake, tool_definitions, validate_definitions, RENDER_RESOURCE_KIND,
    UNREAL_READ_PERMISSION, UNREAL_RENDER_TOOL_NAME, UNREAL_TOOL_VERSION, UNREAL_WRITE_PERMISSION,
};
pub use version::{BridgeDecision, BridgeKind, BridgeSpike, EngineVersion, UNREAL_OPERATIONS};
