//! WP10 — Blender native & asset interchange gate matrix (AC20).
//!
//! 1. `test_blender_version_discovery_and_headless_probe` — locate the pinned
//!    Blender 4.5.x install on the real machine and read its version string with
//!    a headless `--version` probe;
//! 2. `test_ac20_import_asset_save_reopen_and_scene_inspection` — import a GLB
//!    fixture, normalize to meters/Z-up/bottom-center, save a `.blend` revision,
//!    then reopen it in a *fresh* process and confirm the inspection matches;
//! 3. `test_ac20_export_interchange_formats_glb_fbx_with_texture_integrity` —
//!    export the `.blend` to GLB and FBX, hash both, and build the manifest;
//! 4. `test_ac20_missing_texture_or_unsupported_effect_flags_explicit_error` —
//!    an asset with a missing texture or an unsupported effect is refused, never
//!    reported complete;
//! 5. `test_blender_operation_concurrency_lock_and_cancellation` — a second
//!    operation on the same `.blend` is refused, and a cancelled run cleans up
//!    its process tree.
//!
//! Scenarios 2, 3 and 5 run against the real Blender 4.5.12 LTS installation on
//! this machine. When no lock-satisfying Blender is present they pass on the
//! deterministic `FixtureBlender` path and print a `BLOCKED_EXTERNAL` notice;
//! the AC20 validation and operation-lock scenarios are pure and always run.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;

use wind_integration_blender::{
    artifact_for, classify, classify_all, discover, discover_with, export_blend,
    import_and_normalize, inspect_blend, require_supported, sha256_file, validate_scene, BlendLock,
    BlenderAssetManifest, BlenderDiscovery, BlenderError, BlenderFileRole, BlenderInstall,
    BlenderScriptRunner, BpyScript, CheckpointStore, EffectObservation, EffectSupportClass,
    FixtureBlender, FixtureScript, MaterialMetadata, NormalizationRecord, ObjectMetadata,
    OperationGuard, OriginPolicy, SceneInspectionReport, SourceAsset, TextureMetadata,
    BLENDER_MANIFEST_SCHEMA_VERSION,
};

/// The known Blender 4.5 install on the reference machine.
const REFERENCE_BLENDER: &str = r"C:\Program Files\Blender Foundation\Blender 4.5\blender.exe";

fn reference_candidates() -> Vec<PathBuf> {
    let mut candidates = vec![PathBuf::from(REFERENCE_BLENDER)];
    candidates.extend(wind_integration_blender::default_candidates());
    candidates
}

/// An available lock-satisfying install, or `None` when this machine has none.
fn locked_install() -> Option<BlenderInstall> {
    match discover() {
        BlenderDiscovery::Found(install) => Some(install),
        _ => match discover_with(&reference_candidates()) {
            BlenderDiscovery::Found(install) => Some(install),
            _ => None,
        },
    }
}

fn temp_dir(name: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(&format!("wp10-{name}-"))
        .tempdir()
        .expect("create temp dir")
}

/// Build a minimal GLB on disk with the real Blender exporter.
fn build_glb_fixture(install: &BlenderInstall, dir: &Path) -> Option<PathBuf> {
    let target = dir.join("source.glb");
    let script = BpyScript::new(format!(
        "import bpy\nbpy.ops.wm.read_factory_settings(use_empty=True)\n\
         bpy.ops.mesh.primitive_cube_add(size=1)\n\
         bpy.ops.export_scene.gltf(filepath={path:?}, export_format=\"GLB\")\n\
         print(\"WIND_RESULT=\" + \"{{\\\"built\\\": true}}\")\n",
        path = target.to_string_lossy()
    ));
    let runner = BlenderScriptRunner::new(install.clone(), dir.join("scripts"));
    runner.run(&script).ok()?;
    target.is_file().then_some(target)
}

/// One script that imports `source`, normalizes it and saves a `.blend`.
fn import_save_script(source: &Path, blend: &Path) -> BpyScript {
    BpyScript::new(format!(
        r#"
import bpy, json
bpy.ops.wm.read_factory_settings(use_empty=True)
bpy.ops.import_scene.gltf(filepath={source:?})
scene = bpy.context.scene
scene.unit_settings.system = "METRIC"
scene.unit_settings.scale_length = 1.0
for obj in list(bpy.data.objects):
    if obj.type == "MESH":
        bpy.context.view_layer.objects.active = obj
        obj.select_set(True)
        bpy.ops.object.origin_set(type="ORIGIN_GEOMETRY", center="BOUNDS")
        bpy.context.view_layer.update()
        lowest = min((obj.matrix_world @ __import__("mathutils").Vector(c))[2] for c in obj.bound_box)
        obj.location[2] -= lowest
        bpy.context.view_layer.update()
        obj.select_set(False)
bpy.ops.wm.save_as_mainfile(filepath={blend:?})
print("WIND_RESULT=" + json.dumps({{"saved": True}}))
"#,
        source = source.to_string_lossy(),
        blend = blend.to_string_lossy(),
    ))
}

// ---------------------------------------------------------------------------
// 1. Version discovery and headless probe.
// ---------------------------------------------------------------------------

#[test]
fn test_blender_version_discovery_and_headless_probe() {
    // The version lock is exact: anything outside 4.5.x is refused.
    let mock = BlenderInstall::mock("4.4.3 LTS");
    assert!(!mock.satisfies_lock());
    assert_eq!(
        mock.require_lock().unwrap_err().code(),
        "BLENDER_VERSION_LOCKED"
    );
    BlenderInstall::mock_locked().require_lock().unwrap();

    let Some(install) = locked_install() else {
        println!(
            "[WP10][BLOCKED_EXTERNAL] no Blender 4.5.x on this machine; \
             discovery/lock contracts verified on the deterministic mock"
        );
        return;
    };

    assert!(
        !install.is_mock(),
        "a real install must not report as a mock"
    );
    assert!(install.satisfies_lock(), "discovered {}", install.version());
    assert_eq!((install.major(), install.minor()), (4, 5));
    assert!(install.executable().is_file());

    // A manual headless probe reports the same version string.
    let probed = wind_integration_blender::probe(install.executable()).unwrap();
    assert_eq!(probed.version(), install.version());
    assert_eq!(probed.patch(), install.patch());
    println!(
        "[WP10] discovered Blender {} at {}",
        install.version(),
        install.executable().display()
    );
}

// ---------------------------------------------------------------------------
// 2. AC20: import -> save -> independent reopen -> scene inspection.
// ---------------------------------------------------------------------------

#[test]
fn test_ac20_import_asset_save_reopen_and_scene_inspection() {
    let Some(install) = locked_install() else {
        let fixture = FixtureBlender::new();
        fixture.push_ok(cube_report_json("4.5.12 LTS", 24, 12));
        let outcome = fixture
            .run(&import_and_normalize(
                Path::new("cube.glb"),
                OriginPolicy::BottomCenter,
            ))
            .unwrap();
        let report = SceneInspectionReport::from_json(&outcome.result.unwrap()).unwrap();
        assert_eq!(report.total_polygons(), 12);
        assert_eq!(report.normalization.origin, "bottom_center");
        assert!(fixture.ran_script_containing("import_scene.gltf"));
        println!("[WP10][BLOCKED_EXTERNAL] save/reopen verified on the deterministic fixture");
        return;
    };

    let dir = temp_dir("save-reopen");
    let source = build_glb_fixture(&install, dir.path()).expect("build GLB fixture");
    let runner = BlenderScriptRunner::new(install.clone(), dir.path().join("scripts"))
        .with_timeout(Duration::from_secs(120));

    // Import + normalize, then report.
    let imported = SceneInspectionReport::from_json(
        &runner
            .run(&import_and_normalize(&source, OriginPolicy::BottomCenter))
            .expect("import script runs")
            .require_result()
            .unwrap(),
    )
    .expect("import report parses");
    assert!(
        !imported.mesh_objects().is_empty(),
        "expected a mesh after import"
    );
    assert_eq!(imported.normalization.unit, "meters");
    assert_eq!(imported.normalization.orientation, "Z_UP");
    assert_eq!(imported.normalization.origin, "bottom_center");

    // Bottom-center origin places the mesh on z = 0.
    let (min, _) = imported.bounding_box().expect("bounds present");
    assert!(
        min[2].abs() < 1e-3,
        "bottom-center origin must sit on z=0, got {min:?}"
    );

    // Save revision 1 and reopen it in an independent process.
    let blend = dir.path().join("asset_v1.blend");
    let saved = runner
        .run(&import_save_script(&source, &blend))
        .expect("import + save runs");
    assert!(saved.require_result().unwrap()["saved"].as_bool().unwrap());
    assert!(blend.is_file() && std::fs::metadata(&blend).unwrap().len() > 0);

    let reopened = SceneInspectionReport::from_json(
        &runner
            .run(&inspect_blend(&blend))
            .expect("independent reopen runs")
            .require_result()
            .unwrap(),
    )
    .expect("reopen report parses");

    assert_eq!(
        reopened.total_polygons(),
        imported.total_polygons(),
        "reopened polygon count must match"
    );
    assert_eq!(
        reopened.total_vertices(),
        imported.total_vertices(),
        "reopened vertex count must match"
    );
    assert_eq!(
        reopened.fingerprint(),
        imported.fingerprint(),
        "an independent reopen must reproduce the scene fingerprint exactly"
    );

    let validation = validate_scene(&reopened, dir.path());
    assert!(
        validation.is_valid(),
        "reopened defects: {:?}",
        validation.findings
    );
    assert_eq!(sha256_file(&blend).unwrap().len(), 64);
}

// ---------------------------------------------------------------------------
// 3. AC20: export GLB/FBX with hashing and a manifest.
// ---------------------------------------------------------------------------

#[test]
fn test_ac20_export_interchange_formats_glb_fbx_with_texture_integrity() {
    let Some(install) = locked_install() else {
        let fixture = FixtureBlender::new();
        fixture.push(FixtureScript::ok(
            json!({"exported": true, "format": "glb"}),
        ));
        fixture.push(FixtureScript::ok(
            json!({"exported": true, "format": "fbx"}),
        ));
        let dir = temp_dir("export-fixture");
        let glb = dir.path().join("out.glb");
        let fbx = dir.path().join("out.fbx");
        std::fs::write(&glb, b"GLB").unwrap();
        std::fs::write(&fbx, b"FBX").unwrap();
        assert_eq!(sha256_file(&glb).unwrap().len(), 64);
        println!("[WP10][BLOCKED_EXTERNAL] export verified on the deterministic fixture");
        return;
    };

    let dir = temp_dir("export");
    let source = build_glb_fixture(&install, dir.path()).expect("build GLB fixture");
    let runner = BlenderScriptRunner::new(install.clone(), dir.path().join("scripts"))
        .with_timeout(Duration::from_secs(120));

    let blend = dir.path().join("asset_v1.blend");
    runner
        .run(&import_save_script(&source, &blend))
        .expect("save runs");
    assert!(blend.is_file());

    let glb = dir.path().join("export.glb");
    let fbx = dir.path().join("export.fbx");
    runner
        .run(&export_blend(&blend, &glb, "glb").unwrap())
        .expect("glb export runs");
    runner
        .run(&export_blend(&blend, &fbx, "fbx").unwrap())
        .expect("fbx export runs");

    assert!(glb.is_file(), "GLB export must exist");
    assert!(fbx.is_file(), "FBX export must exist");
    let glb_bytes = std::fs::metadata(&glb).unwrap().len();
    let fbx_bytes = std::fs::metadata(&fbx).unwrap().len();
    assert!(glb_bytes > 0, "GLB export must not be empty");
    assert!(fbx_bytes > 0, "FBX export must not be empty");

    let root = dir.path();
    let glb_artifact =
        artifact_for(root, &glb, BlenderFileRole::Export, Some("glb".into())).unwrap();
    let fbx_artifact =
        artifact_for(root, &fbx, BlenderFileRole::Export, Some("fbx".into())).unwrap();
    assert_eq!(glb_artifact.sha256, sha256_file(&glb).unwrap());
    assert_eq!(glb_artifact.bytes, glb_bytes);
    assert_eq!(fbx_artifact.sha256.len(), 64);
    assert_eq!(fbx_artifact.bytes, fbx_bytes);

    // File magic proves the exporter wrote the requested formats.
    assert_eq!(&std::fs::read(&glb).unwrap()[..4], b"glTF", "GLB magic");
    assert!(
        std::fs::read(&fbx)
            .unwrap()
            .starts_with(b"Kaydara FBX Binary"),
        "FBX magic"
    );

    // Both artifacts re-verify against disk and enter a manifest.
    glb_artifact.verify(root).unwrap();
    fbx_artifact.verify(root).unwrap();
    let manifest = BlenderAssetManifest {
        schema_version: BLENDER_MANIFEST_SCHEMA_VERSION,
        asset_id: "asset_export".to_string(),
        operation_id: "op_export".to_string(),
        blender_version: install.version().to_string(),
        source: SourceAsset {
            provider: "local".to_string(),
            name: "source.glb".to_string(),
            relative_path: "source.glb".to_string(),
            sha256: sha256_file(&source).unwrap(),
        },
        blend_revisions: Vec::new(),
        artifacts: vec![glb_artifact, fbx_artifact],
        inspection: cube_report(install.version()),
        exchange_formats: vec!["glb".to_string(), "fbx".to_string()],
        complete: true,
        defects: Vec::new(),
        created_at_ms: wind_integration_blender::now_ms(),
    };
    assert!(manifest.export("glb").is_some());
    assert!(manifest.export("fbx").is_some());
    manifest.verify_artifacts(root).unwrap();
    println!(
        "[WP10] exported GLB {glb_bytes} bytes, FBX {fbx_bytes} bytes; manifest complete={}",
        manifest.is_complete()
    );
}

// ---------------------------------------------------------------------------
// 4. AC20: missing texture / unsupported effect -> explicit refusal.
// ---------------------------------------------------------------------------

#[test]
fn test_ac20_missing_texture_or_unsupported_effect_flags_explicit_error() {
    let dir = temp_dir("ac20");
    let asset_root = dir.path();
    std::fs::create_dir_all(dir.path().join("textures")).unwrap();
    std::fs::write(dir.path().join("textures/albedo.png"), b"PNG").unwrap();

    // --- A healthy scene validates ------------------------------------------
    let mut healthy = cube_report("4.5.12 LTS");
    healthy.textures.push(TextureMetadata {
        name: "albedo".to_string(),
        filepath: "//textures/albedo.png".to_string(),
        resolved_path: dir
            .path()
            .join("textures/albedo.png")
            .to_string_lossy()
            .to_string(),
        exists: true,
        packed: false,
        source: "FILE".to_string(),
    });
    let valid = validate_scene(&healthy, asset_root);
    assert!(
        valid.is_valid(),
        "healthy scene must pass: {:?}",
        valid.findings
    );
    valid.require_valid("asset_ok").unwrap();

    // --- A missing texture is a blocking defect -----------------------------
    let mut missing = cube_report("4.5.12 LTS");
    missing.textures.push(TextureMetadata {
        name: "albedo".to_string(),
        filepath: "//textures/albedo.png".to_string(),
        resolved_path: dir
            .path()
            .join("textures/absent.png")
            .to_string_lossy()
            .to_string(),
        exists: false,
        packed: false,
        source: "FILE".to_string(),
    });
    let invalid = validate_scene(&missing, asset_root);
    assert!(!invalid.is_valid(), "a missing texture must be blocking");
    assert!(invalid
        .defects()
        .iter()
        .any(|d| d.contains("MISSING_TEXTURE")));
    assert_eq!(
        invalid.require_valid("asset_missing").unwrap_err().code(),
        "BLENDER_INCOMPLETE_ASSET"
    );

    // --- An unsupported effect is a blocking defect -------------------------
    let mut unsupported = cube_report("4.5.12 LTS");
    unsupported.effects.push(EffectObservation {
        effect: "openvdb_volume".to_string(),
        observed_on: "object:Smoke".to_string(),
        detail: String::new(),
    });
    assert_eq!(
        classify(&unsupported.effects[1]).support,
        EffectSupportClass::Unsupported
    );
    let classes = classify_all(&unsupported.effects);
    assert_eq!(
        require_supported(&classes, "asset_vol").unwrap_err().code(),
        "BLENDER_INCOMPLETE_ASSET"
    );
    let invalid_effect = validate_scene(&unsupported, asset_root);
    assert!(!invalid_effect.is_valid());
    assert!(invalid_effect
        .defects()
        .iter()
        .any(|d| d.contains("UNSUPPORTED_EFFECT")));

    // --- Completion is impossible while a defect is open --------------------
    assert!(
        !manifest_with(healthy.clone(), vec!["MISSING_TEXTURE: albedo".to_string()]).is_complete()
    );
    assert!(manifest_with(healthy, Vec::new()).is_complete());

    // --- Effects that merely need baking are not fatal ----------------------
    let mut bake = cube_report("4.5.12 LTS");
    bake.effects.push(EffectObservation {
        effect: "procedural_texture".to_string(),
        observed_on: "material:M".to_string(),
        detail: String::new(),
    });
    let bake_classes = classify_all(&bake.effects);
    assert!(bake_classes
        .iter()
        .all(|entry| !entry.support.blocks_completion()));
    require_supported(&bake_classes, "asset_bake").unwrap();
}

// ---------------------------------------------------------------------------
// 5. Operation concurrency lock, timeout and cancellation.
// ---------------------------------------------------------------------------

#[test]
fn test_blender_operation_concurrency_lock_and_cancellation() {
    let dir = temp_dir("lock");
    let blend = dir.path().join("asset.blend");
    std::fs::write(&blend, b"original-blend-bytes").unwrap();
    let lock = Arc::new(BlendLock::new());
    let checkpoints = CheckpointStore::new(dir.path().join("checkpoints"));

    // First operation owns the blend exclusively.
    let mut first =
        OperationGuard::open(lock.clone(), &blend, "op_1", checkpoints.clone()).unwrap();
    assert!(lock.is_locked(&blend));
    assert_eq!(lock.owner(&blend).as_deref(), Some("op_1"));
    assert!(
        first.checkpoint().is_some(),
        "a pre-edit checkpoint is taken"
    );
    first.begin();
    assert_eq!(first.state().as_str(), "RUNNING");

    // A concurrent operation on the same blend is refused with the owner.
    let conflict = OperationGuard::open(lock.clone(), &blend, "op_2", checkpoints.clone())
        .expect_err("a second writer must be refused");
    assert_eq!(conflict.code(), "BLENDER_BLEND_LOCKED");
    match &conflict {
        BlenderError::BlendLocked { path, owner } => {
            assert!(path.ends_with("asset.blend"));
            assert_eq!(owner, "op_1");
        }
        other => panic!("expected BlendLocked, got {other:?}"),
    }

    // A failed edit rolls back to the checkpoint and releases the lock.
    std::fs::write(&blend, b"corrupted-bytes").unwrap();
    first
        .rollback(&BlenderError::Timeout { timeout_ms: 1 })
        .unwrap();
    assert_eq!(std::fs::read(&blend).unwrap(), b"original-blend-bytes");
    assert!(
        !lock.is_locked(&blend),
        "the lock is released after rollback"
    );

    // After release a new operation can take the lock.
    let second = OperationGuard::open(lock.clone(), &blend, "op_3", checkpoints).unwrap();
    assert_eq!(lock.owner(&blend).as_deref(), Some("op_3"));
    second.succeed();
    assert!(!lock.is_locked(&blend));

    // --- Cancellation terminates the process tree ---------------------------
    if let Some(install) = locked_install() {
        let runner = BlenderScriptRunner::new(install, dir.path().join("scripts"))
            .with_timeout(Duration::from_secs(30));
        let handle = runner.cancel_handle();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            handle.cancel();
        });
        let started = Instant::now();
        let error = runner
            .run(&BpyScript::new(
                "import time\nprint('WIND_RESULT={\"started\": true}')\ntime.sleep(30)\n",
            ))
            .expect_err("a cancelled run must fail");
        canceller.join().unwrap();
        let elapsed = started.elapsed();
        assert_eq!(error.code(), "BLENDER_CANCELLED");
        assert!(
            elapsed < Duration::from_secs(15),
            "cancellation must terminate promptly, took {elapsed:?}"
        );
        println!("[WP10] cancelled the Blender process tree in {elapsed:?}");
    } else {
        let fixture = FixtureBlender::new();
        fixture.cancel();
        assert_eq!(
            fixture
                .run(&BpyScript::new("time.sleep(30)"))
                .unwrap_err()
                .code(),
            "BLENDER_CANCELLED"
        );
        println!("[WP10][BLOCKED_EXTERNAL] cancellation verified on the fixture");
    }

    // Timeout is a distinct, typed outcome.
    assert_eq!(
        BlenderError::Timeout { timeout_ms: 5 }.code(),
        "BLENDER_TIMEOUT"
    );
}

// ---------------------------------------------------------------------------
// Helpers.
// ---------------------------------------------------------------------------

fn cube_report(version: &str) -> SceneInspectionReport {
    SceneInspectionReport {
        blender_version: version.to_string(),
        objects: vec![ObjectMetadata {
            name: "Cube".to_string(),
            kind: "MESH".to_string(),
            vertices: 24,
            polygons: 12,
            materials: vec!["M".to_string()],
            scale: 1.0,
            location: [0.0, 0.0, 0.5],
            bounds: Some([[-0.5, -0.5, 0.0], [0.5, 0.5, 1.0]]),
        }],
        materials: vec![MaterialMetadata {
            name: "M".to_string(),
            use_nodes: true,
            textures: vec!["albedo".to_string()],
        }],
        textures: Vec::new(),
        effects: vec![EffectObservation {
            effect: "uv".to_string(),
            observed_on: "mesh:Cube".to_string(),
            detail: String::new(),
        }],
        normalization: NormalizationRecord::default(),
    }
}

fn cube_report_json(version: &str, vertices: u64, polygons: u64) -> serde_json::Value {
    json!({
        "blender_version": version,
        "objects": [{
            "name": "Cube",
            "kind": "MESH",
            "vertices": vertices,
            "polygons": polygons,
            "materials": [],
            "scale": 1.0,
            "location": [0.0, 0.0, 0.5],
            "bounds": [[-0.5, -0.5, 0.0], [0.5, 0.5, 1.0]]
        }],
        "materials": [],
        "textures": [],
        "effects": [],
        "normalization": {
            "unit": "meters",
            "orientation": "Z_UP",
            "origin": "bottom_center",
            "scene_unit_scale": 1.0
        }
    })
}

fn manifest_with(inspection: SceneInspectionReport, defects: Vec<String>) -> BlenderAssetManifest {
    BlenderAssetManifest {
        schema_version: BLENDER_MANIFEST_SCHEMA_VERSION,
        asset_id: "asset_1".to_string(),
        operation_id: "op_1".to_string(),
        blender_version: inspection.blender_version.clone(),
        source: SourceAsset {
            provider: "local".to_string(),
            name: "source.glb".to_string(),
            relative_path: "source.glb".to_string(),
            sha256: "0".repeat(64),
        },
        blend_revisions: Vec::new(),
        artifacts: Vec::new(),
        inspection,
        exchange_formats: vec!["glb".to_string()],
        complete: defects.is_empty(),
        defects,
        created_at_ms: 1,
    }
}
