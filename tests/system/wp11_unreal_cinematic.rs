//! WP11 — Unreal cinematic & FILM pipeline gate matrix (FILM-ACCEPT-01, AC21).
//!
//! 1. `test_unreal_engine_discovery_and_headless_probe` — locate the pinned
//!    Unreal Engine 5.8.x install on the real machine, read its authoritative
//!    `Build.version`, and verify the `UnrealEditor-Cmd.exe` headless contract
//!    with its deterministic fallback;
//! 2. `test_asset_ingest_from_blender_manifest` — ingest a WP10
//!    `BlenderAssetManifest` (and a WP09 Meshy `AssetManifest`) into the Unreal
//!    `/Game/Cinematics/Shots/<shot_id>/...` layout with texture/material
//!    integrity;
//! 3. `test_level_sequence_revision_and_shot_definitions` — build a 3-shot
//!    sequence with camera cuts/focal lengths/durations, round-trip it through
//!    JSON and prove a revision is immutable;
//! 4. `test_ac21_crash_render_resumes_missing_frame_range_without_recreating_assets`
//!    — crash at frame 35 of 60, resume exactly 35..=60 on restart, and create
//!    zero Meshy/Blender assets;
//! 5. `test_ac21_per_shot_dirty_rebuild_and_master_export` — change one shot's
//!    asset, re-render only that shot, reuse the other clip caches, remux the
//!    master MP4 and verify it with the external FFmpeg oracle.
//!
//! Scenario 1 runs against the real UE 5.8.2 install; scenario 5 runs real
//! FFmpeg (8.1.2). When either is absent they print `[WP11][BLOCKED_EXTERNAL]`
//! and keep the deterministic contracts, never a fake success.

use std::path::PathBuf;

use serde_json::json;

use wind_capture::media::{FFmpegTool, MediaSpec};
use wind_integration_blender::{
    BlenderArtifact, BlenderAssetManifest, BlenderFileRole, MaterialMetadata, ObjectMetadata,
    SceneInspectionReport, SourceAsset, TextureMetadata, BLENDER_MANIFEST_SCHEMA_VERSION,
};
use wind_integration_meshy::{
    AssetFile, AssetFileRole, AssetManifest, RevisionRecord, RightsEvidence,
    ASSET_MANIFEST_SCHEMA_VERSION,
};
use wind_integration_unreal::{
    blender_file_hashes, discover, ingest_shot_from_blender, ingest_shot_from_meshy,
    render_timeline, resume_shot_render, sha256_file, CameraCut, FixtureFrameRenderer,
    FixtureHeadlessRunner, FrameRange, FrameSequenceClipRenderer, HeadlessRunner, LevelSequence,
    LevelSequenceRevision, LightingPreset, MasterEncoder, RenderSettings, ShotAssetImport,
    ShotDefinition, ShotManifestEntry, ShotRenderPlan, ShotTimeline, ShotTimelineEntry, Transform,
    UnrealAssetKind, UnrealDiscovery, UnrealInstall, UnrealSceneManifest, CINEMATIC_CONTENT_ROOT,
    CINEMATIC_FPS, MRQ_COMMANDLET, UNREAL_SCENE_MANIFEST_SCHEMA_VERSION,
};

fn temp_dir(name: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(&format!("wp11-{name}-"))
        .tempdir()
        .expect("create temp dir")
}

// ---------------------------------------------------------------------------
// 1. Engine discovery and headless probe.
// ---------------------------------------------------------------------------

#[test]
fn test_unreal_engine_discovery_and_headless_probe() {
    // The version lock is exact: anything outside 5.8.x is refused.
    let mock = UnrealInstall::mock("5.7.4");
    assert!(!mock.satisfies_lock());
    assert_eq!(
        mock.require_lock().unwrap_err().code(),
        "UNREAL_VERSION_LOCKED"
    );
    UnrealInstall::mock_locked().require_lock().unwrap();

    match discover() {
        UnrealDiscovery::Found(install) => {
            assert!(
                !install.is_mock(),
                "a real install must not report as a mock"
            );
            assert!(
                install.satisfies_lock(),
                "discovered {}",
                install.version_label()
            );
            assert_eq!((install.major(), install.minor()), (5, 8));
            assert!(install.executable().is_file());
            assert!(install.root().join("Engine/Build/Build.version").is_file());

            // A manual probe of the same root reports the same identity.
            let probed = wind_integration_unreal::probe_root(install.root()).unwrap();
            assert_eq!(probed.version(), install.version());
            assert_eq!(probed.executable(), install.executable());
            println!(
                "[WP11] discovered Unreal Engine {} at {}",
                install.version_label(),
                install.executable().display()
            );
        }
        other => {
            println!(
                "[WP11][BLOCKED_EXTERNAL] no Unreal Engine 5.8.x on this machine ({other:?}); \
                 discovery/lock contracts verified on the deterministic mock"
            );
        }
    }

    // Headless fallback: the fixture runner never spawns an editor.
    let install = UnrealInstall::mock_locked();
    let project = PathBuf::from("C:/pilot/Film.uproject");
    let probe = install.probe_headless(&project).unwrap();
    assert!(probe.command[0].contains("UnrealEditor-Cmd.exe"));
    assert!(probe.command.iter().any(|arg| arg == "-nullrhi"));
    assert!(probe.command.iter().any(|arg| arg == "-unattended"));

    let mut runner = FixtureHeadlessRunner::new();
    runner.push(json!({"status": "ok"}));
    let outcome = runner
        .run(
            &install,
            &project,
            MRQ_COMMANDLET,
            &["-LevelSequence=/Game/Seq".to_string()],
        )
        .unwrap();
    assert!(outcome.succeeded());
    assert_eq!(outcome.result.unwrap()["status"], "ok");
    assert_eq!(runner.call_count(), 1);
    assert_eq!(runner.calls()[0].commandlet, MRQ_COMMANDLET);
}

// ---------------------------------------------------------------------------
// 2. Asset ingest from the WP10 Blender manifest (and WP09 Meshy).
// ---------------------------------------------------------------------------

fn camera(index: u32, name: &str, start: u32, end: u32, focal: f32) -> CameraCut {
    CameraCut {
        index,
        camera_name: name.to_string(),
        focal_length_mm: focal,
        aperture: 2.8,
        transform: Transform::identity(),
        start_frame: start,
        end_frame: end,
    }
}

fn blender_manifest(texture_exists: bool) -> BlenderAssetManifest {
    BlenderAssetManifest {
        schema_version: BLENDER_MANIFEST_SCHEMA_VERSION,
        asset_id: "asset_hero".to_string(),
        operation_id: "op_hero".to_string(),
        blender_version: "4.5.12 LTS".to_string(),
        source: SourceAsset {
            provider: "meshy".to_string(),
            name: "hero.glb".to_string(),
            relative_path: "hero.glb".to_string(),
            sha256: "a".repeat(64),
        },
        blend_revisions: Vec::new(),
        artifacts: vec![BlenderArtifact {
            role: BlenderFileRole::Export,
            relative_path: "hero.glb".to_string(),
            sha256: "b".repeat(64),
            bytes: 8192,
            format: Some("glb".to_string()),
        }],
        inspection: SceneInspectionReport {
            blender_version: "4.5.12 LTS".to_string(),
            objects: vec![ObjectMetadata {
                name: "HeroBody".to_string(),
                kind: "MESH".to_string(),
                vertices: 24,
                polygons: 12,
                materials: vec!["HeroMat".to_string()],
                scale: 1.0,
                location: [0.0, 0.0, 0.5],
                bounds: Some([[-0.5, -0.5, 0.0], [0.5, 0.5, 1.0]]),
            }],
            materials: vec![MaterialMetadata {
                name: "HeroMat".to_string(),
                use_nodes: true,
                textures: vec!["albedo".to_string()],
            }],
            textures: vec![TextureMetadata {
                name: "albedo".to_string(),
                filepath: "//textures/albedo.png".to_string(),
                resolved_path: "C:/pilot/textures/albedo.png".to_string(),
                exists: texture_exists,
                packed: false,
                source: "FILE".to_string(),
            }],
            effects: Vec::new(),
            normalization: Default::default(),
        },
        exchange_formats: vec!["glb".to_string()],
        complete: true,
        defects: Vec::new(),
        created_at_ms: 1,
    }
}

fn meshy_manifest() -> AssetManifest {
    AssetManifest {
        schema_version: ASSET_MANIFEST_SCHEMA_VERSION,
        asset_id: "asset_hero".to_string(),
        provider: "meshy".to_string(),
        brief_digest: "brief".to_string(),
        request_digest: "request".to_string(),
        external_task_id: "task_hero_1".to_string(),
        model_version: "meshy-4".to_string(),
        api_version: "v2".to_string(),
        files: vec![
            AssetFile {
                role: AssetFileRole::Model,
                relative_path: "model.glb".to_string(),
                sha256: "c".repeat(64),
                bytes: 4096,
            },
            AssetFile {
                role: AssetFileRole::Texture,
                relative_path: "texture.png".to_string(),
                sha256: "d".repeat(64),
                bytes: 2048,
            },
        ],
        total_bytes: 6144,
        credits_spent: 20,
        rights: RightsEvidence::meshy("khoa", "receipt:hero"),
        revisions: vec![RevisionRecord::first("task_hero_1", 1)],
        created_at_ms: 1,
    }
}

#[test]
fn test_asset_ingest_from_blender_manifest() {
    let imported: ShotAssetImport =
        ingest_shot_from_blender("shot_01", &blender_manifest(true), CINEMATIC_CONTENT_ROOT)
            .unwrap();
    assert!(
        imported.complete,
        "healthy ingest defects: {:?}",
        imported.defects
    );
    assert_eq!(imported.interchange, "glb");
    assert_eq!(imported.assets_of(UnrealAssetKind::StaticMesh).len(), 1);
    assert_eq!(imported.assets_of(UnrealAssetKind::Texture).len(), 1);
    assert_eq!(imported.materials.len(), 1);
    assert_eq!(imported.materials[0].textures, vec!["albedo".to_string()]);
    assert!(imported
        .unreal_paths()
        .iter()
        .all(|path| path.starts_with("/Game/Cinematics/Shots/shot_01/")));

    let hashes = blender_file_hashes(&blender_manifest(true));
    assert!(
        hashes.contains(&"b".repeat(64)),
        "the export hash is provenance"
    );

    // A missing texture is refused, never reported complete.
    let missing =
        ingest_shot_from_blender("shot_01", &blender_manifest(false), CINEMATIC_CONTENT_ROOT)
            .unwrap();
    assert!(!missing.complete);
    assert!(missing
        .defects
        .iter()
        .any(|d| d.contains("MISSING_TEXTURE")));
    assert_eq!(
        missing.require_complete().unwrap_err().code(),
        "UNREAL_INCOMPLETE_ASSET"
    );

    // The WP09 Meshy manifest ingests through the same layout.
    let meshy =
        ingest_shot_from_meshy("shot_01", &meshy_manifest(), CINEMATIC_CONTENT_ROOT).unwrap();
    assert!(meshy.complete);
    assert_eq!(meshy.provider, "meshy");
    assert_eq!(meshy.assets_of(UnrealAssetKind::StaticMesh).len(), 1);
    assert_eq!(meshy.assets_of(UnrealAssetKind::Texture).len(), 1);
}

// ---------------------------------------------------------------------------
// 3. Level Sequence revisions and shot definitions.
// ---------------------------------------------------------------------------

fn three_shot_revision() -> LevelSequenceRevision {
    let shots = vec![
        ShotDefinition::new(
            "shot_01",
            camera(0, "CamA", 1, 30, 35.0),
            CINEMATIC_FPS,
            vec!["/Game/Cinematics/Shots/shot_01/Meshes/HeroBody".to_string()],
        )
        .unwrap(),
        ShotDefinition::new(
            "shot_02",
            camera(1, "CamB", 31, 75, 50.0),
            CINEMATIC_FPS,
            vec![],
        )
        .unwrap(),
        ShotDefinition::new(
            "shot_03",
            camera(2, "CamC", 76, 105, 24.0),
            CINEMATIC_FPS,
            vec![],
        )
        .unwrap(),
    ];
    LevelSequenceRevision::new(
        "seq_film_pilot",
        1,
        CINEMATIC_FPS,
        shots,
        vec![LightingPreset {
            name: "KeySoft".to_string(),
            intensity: 3.5,
            color: [1.0, 0.96, 0.9],
        }],
        Vec::new(),
        1,
    )
    .unwrap()
}

#[test]
fn test_level_sequence_revision_and_shot_definitions() {
    let revision = three_shot_revision();
    assert_eq!(revision.shots.len(), 3);
    assert_eq!(revision.camera_cuts().len(), 3);
    assert_eq!(revision.total_frames(), 105);
    assert!((revision.total_duration_seconds() - 1.75).abs() < 1e-6);

    // Serialization round-trips exactly and the hash is stable.
    let json = serde_json::to_string_pretty(&revision).unwrap();
    let parsed: LevelSequenceRevision = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed, revision);
    assert_eq!(parsed.sha256().unwrap(), revision.sha256().unwrap());
    assert_eq!(parsed.shot("shot_02").unwrap().camera.focal_length_mm, 50.0);

    // Pinning is immutable: an edit creates a child revision only.
    let mut sequence = LevelSequence::new(revision).unwrap();
    let original_hash = sequence.pinned().sha256().unwrap();
    let parent = sequence.pinned_revision();
    let child = sequence
        .revise_with(2, |next| {
            next.shots[1].camera.focal_length_mm = 85.0;
        })
        .unwrap();
    assert_eq!(child, parent + 1);
    assert_eq!(sequence.pinned_revision(), child);
    assert_eq!(sequence.pinned().parent_revision, Some(parent));
    assert_eq!(
        sequence.revision(parent).unwrap().sha256().unwrap(),
        original_hash
    );
    assert_eq!(
        sequence
            .revision(parent)
            .unwrap()
            .shot("shot_02")
            .unwrap()
            .camera
            .focal_length_mm,
        50.0
    );
    assert_eq!(
        sequence
            .pinned()
            .shot("shot_02")
            .unwrap()
            .camera
            .focal_length_mm,
        85.0
    );

    // An in-place edit of a pinned revision is refused.
    let mut frozen = LevelSequence::new(three_shot_revision()).unwrap();
    assert_eq!(
        frozen.mutate_pinned(|seq| seq.fps = 24).unwrap_err().code(),
        "UNREAL_FROZEN_REVISION"
    );
    assert_eq!(frozen.pinned().fps, CINEMATIC_FPS);
}

// ---------------------------------------------------------------------------
// 4. AC21 crash resume without recreating assets.
// ---------------------------------------------------------------------------

#[test]
fn test_ac21_crash_render_resumes_missing_frame_range_without_recreating_assets() {
    let dir = temp_dir("ac21-resume");
    let plan = ShotRenderPlan::new(
        "shot_02",
        1,
        FrameRange::new(1, 60).unwrap(),
        RenderSettings::hd1080p60(),
        dir.path().to_path_buf(),
    )
    .unwrap();

    // The render crashes exactly at frame 35.
    let mut crashing = FixtureFrameRenderer::failing_at(35);
    let error = resume_shot_render(&plan, &mut crashing).unwrap_err();
    assert_eq!(error.code(), "UNREAL_RENDER_INTERRUPTED");

    let survived = plan.scan_existing().unwrap();
    assert_eq!(survived.len(), 34, "frames 1..=34 must survive the crash");
    assert_eq!(*survived.iter().next().unwrap(), 1);
    assert_eq!(*survived.iter().last().unwrap(), 34);

    // Restart: only the missing range 35..=60 is rendered.
    let mut resuming = FixtureFrameRenderer::new();
    let report = resume_shot_render(&plan, &mut resuming).unwrap();
    assert_eq!(report.present_before, (1..=34).collect::<Vec<u32>>());
    assert_eq!(
        report.missing_before,
        vec![FrameRange { start: 35, end: 60 }]
    );
    assert_eq!(report.resumed_from, Some(35));
    assert_eq!(report.rendered, (35..=60).collect::<Vec<u32>>());
    assert_eq!(
        report.asset_creations, 0,
        "no paid Meshy/Blender asset may be recreated"
    );
    assert!(resuming.rendered_frames().iter().all(|frame| *frame >= 35));
    assert!(
        plan.missing_ranges().unwrap().is_empty(),
        "all 60 frames now exist"
    );

    // Frame files are real, distinct bytes keyed by frame.
    let first = std::fs::read(plan.frame_file(1)).unwrap();
    let second = std::fs::read(plan.frame_file(60)).unwrap();
    assert!(!first.is_empty() && first != second);
    println!("[WP11] resumed shot_02 from frame 35; asset creations = 0");
}

// ---------------------------------------------------------------------------
// 5. AC21 per-shot dirty rebuild and master export.
// ---------------------------------------------------------------------------

#[test]
fn test_ac21_per_shot_dirty_rebuild_and_master_export() {
    let Some(tool) = FFmpegTool::discover().ok() else {
        println!("[WP11][BLOCKED_EXTERNAL] FFmpeg is not installed; master export not exercised");
        return;
    };
    let encoder = match MasterEncoder::discover() {
        Ok(encoder) => encoder,
        Err(error) => panic!("FFmpeg is present for probing but not encoding: {error}"),
    };

    let dir = temp_dir("ac21-master");
    let frames_root = dir.path().join("frames");
    let clips_root = dir.path().join("clips");
    std::fs::create_dir_all(&clips_root).unwrap();

    let settings = RenderSettings::hd1080p60();
    let mut timeline = ShotTimeline::new("film_pilot", settings.clone()).unwrap();
    let ranges = [
        ("shot_01", 1u32, 30u32),
        ("shot_02", 31, 75),
        ("shot_03", 76, 105),
    ];
    for (shot_id, start, end) in ranges {
        timeline
            .add_shot(ShotTimelineEntry::new(
                shot_id,
                1,
                FrameRange::new(start, end).unwrap(),
                clips_root.join(format!("{shot_id}.mp4")),
            ))
            .unwrap();
    }
    assert_eq!(timeline.total_frames(), 105);
    let expected_ms = timeline.total_duration_ms();
    assert_eq!(expected_ms, 1_750, "0.5s + 0.75s + 0.5s at 60 fps");

    // First pass renders all three shots.
    let mut renderer = FrameSequenceClipRenderer::new(encoder.clone(), FixtureFrameRenderer::new());
    let first = render_timeline(&mut timeline, &frames_root, &mut renderer).unwrap();
    assert_eq!(first.rendered.len(), 3);
    assert!(first.reused.is_empty());
    for clip in &first.clips {
        let path = PathBuf::from(&clip.path);
        assert!(path.is_file() && std::fs::metadata(&path).unwrap().len() > 0);
    }
    let shot_01_sha = timeline
        .shot("shot_01")
        .unwrap()
        .clip_sha256
        .clone()
        .unwrap();
    let shot_03_sha = timeline
        .shot("shot_03")
        .unwrap()
        .clip_sha256
        .clone()
        .unwrap();

    // Changing shot 2's asset marks only shot 2 dirty.
    timeline.mark_asset_changed("shot_02").unwrap();
    assert_eq!(timeline.dirty_shots(), vec!["shot_02".to_string()]);

    let second = render_timeline(&mut timeline, &frames_root, &mut renderer).unwrap();
    assert_eq!(second.rendered, vec!["shot_02".to_string()]);
    assert_eq!(
        second.reused,
        vec!["shot_01".to_string(), "shot_03".to_string()],
        "clean shots must reuse their cached clips"
    );
    assert_eq!(
        timeline.shot("shot_01").unwrap().clip_sha256.as_deref(),
        Some(shot_01_sha.as_str())
    );
    assert_eq!(
        timeline.shot("shot_03").unwrap().clip_sha256.as_deref(),
        Some(shot_03_sha.as_str())
    );

    // Remux the three clips into the master and verify with the decode oracle.
    let sources: Vec<PathBuf> = timeline
        .shots()
        .iter()
        .map(|shot| shot.clip_path.clone())
        .collect();
    let list_file = dir.path().join("concat.txt");
    let master = dir.path().join("master.mp4");
    encoder.concat_copy(&sources, &list_file, &master).unwrap();

    let media = MediaSpec::hd1080p60();
    let info = tool.probe(&master).expect("ffprobe the master");
    media
        .require_hd1080p60(&info)
        .unwrap_or_else(|error| panic!("master is not 1080p60 h264: {error}"));
    let decode = tool.decode_oracle(&master).expect("run the decode oracle");
    assert!(
        decode.ok(),
        "ffmpeg could not fully decode the master: {}",
        decode.stderr
    );
    let measured = encoder.probe_duration_ms(&master).unwrap();
    assert!(
        (measured as i64 - expected_ms as i64).abs() <= 300,
        "master {measured}ms must match the {expected_ms}ms timeline"
    );

    // The scene manifest binds the pinned revision and the master hash.
    let revision = three_shot_revision();
    let master_sha = sha256_file(&master).unwrap();
    let shots: Vec<ShotManifestEntry> = timeline
        .shots()
        .iter()
        .map(|shot| ShotManifestEntry {
            shot_id: shot.shot_id.clone(),
            revision: shot.revision,
            camera_name: shot.shot_id.clone(),
            focal_length_mm: 35.0,
            frame_start: shot.frame_range.start,
            frame_end: shot.frame_range.end,
            duration_frames: shot.frame_range.len(),
            clip_path: shot
                .clip_path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .to_string(),
            clip_sha256: shot.clip_sha256.clone().unwrap(),
        })
        .collect();
    let manifest = UnrealSceneManifest {
        schema_version: UNREAL_SCENE_MANIFEST_SCHEMA_VERSION,
        scene_id: "film_pilot".to_string(),
        brief_digest: "brief".to_string(),
        meshy_asset_ids: vec!["asset_hero".to_string()],
        meshy_task_ids: vec!["task_hero_1".to_string()],
        blender_file_hashes: blender_file_hashes(&blender_manifest(true)),
        unreal_asset_paths: ingest_shot_from_blender(
            "shot_01",
            &blender_manifest(true),
            CINEMATIC_CONTENT_ROOT,
        )
        .unwrap()
        .unreal_paths(),
        sequence_id: revision.sequence_id.clone(),
        sequence_revision: revision.revision,
        sequence_sha256: revision.sha256().unwrap(),
        shots,
        render_settings: settings,
        master_path: master.file_name().unwrap().to_string_lossy().to_string(),
        master_sha256: master_sha,
        master_duration_ms: expected_ms,
        asset_creations: 0,
        created_at_ms: 2,
    };
    manifest.verify_master(dir.path()).unwrap();
    manifest.verify_sequence(&revision).unwrap();
    assert!(manifest.recreated_no_paid_assets());
    assert_eq!(manifest.total_frames(), 105);

    println!(
        "[WP11] master {}ms / 1080p60 h264, {} clips, asset creations = 0",
        measured,
        sources.len()
    );
}
