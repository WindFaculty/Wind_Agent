//! WP13 — Unity native slice gate matrix (Milestone WP13).
//!
//! 1. `test_unity_hub_and_editor_discovery_probe` — locate Unity Hub and a
//!    supported editor on the real machine, parse versions, prove the headless
//!    `-batchmode -quit -nographics -projectPath <path> -executeMethod <method>`
//!    contract and the deterministic mock runner;
//! 2. `test_asset_import_from_blender_meshy_with_meta_preservation` — ingest a
//!    WP10 `BlenderAssetManifest` and a WP09 Meshy `AssetManifest` into
//!    `Assets/...`, then prove the `.meta` GUID is content-derived, survives a
//!    re-import unchanged and never duplicates the inventory;
//! 3. `test_scene_inspection_property_mutation_and_checkpoint` — inspect the
//!    hierarchy, mutate a property under the writer lease and roll back to a
//!    checkpoint;
//! 4. `test_domain_reload_recovery_via_operation_id` — a domain reload loses the
//!    response after the effect commits; the connector reconciles by operation
//!    id and never replays the mutation;
//! 5. `test_negative_outcomes_compile_error_and_test_failure` — structured C#
//!    `CS####` errors and Test Runner failures, never a fake success.
//!
//! Scenario 1 runs against the real Hub/editor when present; when only the Hub
//! is installed it prints `[WP13][BLOCKED_EXTERNAL]` and keeps the deterministic
//! contracts, never a fake pass.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde_json::json;

use wind_integration_blender::{
    BlenderArtifact, BlenderAssetManifest, BlenderFileRole, MaterialMetadata, ObjectMetadata,
    SceneInspectionReport, SourceAsset, TextureMetadata, BLENDER_MANIFEST_SCHEMA_VERSION,
};
use wind_integration_meshy::{
    AssetFile, AssetFileRole, AssetManifest, RevisionRecord, RightsEvidence,
    ASSET_MANIFEST_SCHEMA_VERSION,
};
use wind_integration_sdk::{AdapterCall, AdapterOutcome, IntegrationAdapter};
use wind_integration_unity::{
    classify_unity_run, discover, guid_from_content_hash, ingest_from_blender, ingest_from_meshy,
    parse_compile_output, parse_test_runner_json, sha256_hex, FixtureUnityBridge,
    FixtureUnityRunner, Revision, SceneEditor, SceneNode, SharedUnityBridge, UnityAdapter,
    UnityComponent, UnityDiscovery, UnityHeadlessRunner, UnityImporterKind, UnityInstall,
    UnityMetaFile, UnityOperationOutcome, UnityProjectManifest, UnityScene, UnityVersion,
    BLOCKED_EXTERNAL, UNITY_ASSET_ROOT,
};

fn temp_dir(name: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(&format!("wp13-{name}-"))
        .tempdir()
        .expect("create temp dir")
}

fn write_file(root: &Path, relative: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(relative.replace('/', std::path::MAIN_SEPARATOR_STR));
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, bytes).unwrap();
    path
}

// ---------------------------------------------------------------------------
// 1. Hub/editor discovery and headless probe.
// ---------------------------------------------------------------------------

#[test]
fn test_unity_hub_and_editor_discovery_probe() {
    // Version parsing is exact: anything before 2021.3 is refused.
    let supported = UnityVersion::parse("2021.3.42f1").unwrap();
    assert_eq!(
        (supported.major, supported.minor, supported.patch),
        (2021, 3, 42)
    );
    assert!(supported.satisfies_minimum());
    let old = UnityVersion::parse("2020.3.10f1").unwrap();
    assert!(!old.satisfies_minimum());
    assert_eq!(
        UnityInstall::mock("2020.3.10f1")
            .require_minimum()
            .unwrap_err()
            .code(),
        "UNITY_VERSION_LOCKED"
    );
    UnityInstall::mock_supported().require_minimum().unwrap();

    // The headless batchmode argument builder.
    let install = UnityInstall::mock_supported();
    let project = Path::new("C:/pilot/UnityProject");
    let command = install.batchmode_command(project, "WindAgent.Editor.RunTests");
    assert!(command.iter().any(|arg| arg == "-batchmode"));
    assert!(command.iter().any(|arg| arg == "-quit"));
    assert!(command.iter().any(|arg| arg == "-nographics"));
    assert_eq!(
        command
            .windows(2)
            .find(|pair| pair[0] == "-projectPath")
            .unwrap()[1],
        "C:/pilot/UnityProject"
    );
    assert_eq!(
        command
            .windows(2)
            .find(|pair| pair[0] == "-executeMethod")
            .unwrap()[1],
        "WindAgent.Editor.RunTests"
    );

    // The capability support matrix is probed from the editor version.
    let matrix = install.support();
    assert!(matrix.supports("unity.inspect_scene"));
    assert!(matrix.supports("unity.run_tests"));
    let legacy = UnityInstall::mock("2020.3.10f1").support();
    assert!(legacy.gap("unity.run_tests").is_some());

    // The real host: Hub at C:\Program Files\Unity Hub\Unity Hub.exe, editor
    // under C:\Program Files\Unity\Hub\Editor.
    match discover() {
        UnityDiscovery::Found(editor) => {
            assert!(!editor.is_mock(), "a real editor must not report as a mock");
            assert!(
                editor.satisfies_minimum(),
                "discovered {}",
                editor.version_label()
            );
            assert!(editor.executable().is_file());
            println!(
                "[WP13] discovered Unity {} at {}",
                editor.version_label(),
                editor.executable().display()
            );
        }
        UnityDiscovery::HubOnly(hub) => {
            assert!(!hub.is_mock());
            println!(
                "{BLOCKED_EXTERNAL} Unity Hub found at {} but no supported Editor binary is installed; \
                 discovery/version/batchmode contracts verified on the deterministic mock",
                hub.executable().display()
            );
        }
        UnityDiscovery::Missing => {
            println!(
                "{BLOCKED_EXTERNAL} no Unity Hub or Editor on this machine; \
                 discovery/version/batchmode contracts verified on the deterministic mock"
            );
        }
    }

    // The deterministic runner never spawns an editor and is auditable.
    let mut runner = FixtureUnityRunner::new();
    runner.push(json!({"status": "ok"}));
    let outcome = runner
        .run_batchmode(&install, project, "WindAgent.Editor.RunTests", &[])
        .unwrap();
    assert!(outcome.succeeded());
    assert_eq!(outcome.result.unwrap()["status"], "ok");
    assert_eq!(runner.call_count(), 1);
    assert_eq!(
        runner.calls()[0].execute_method,
        "WindAgent.Editor.RunTests"
    );
}

// ---------------------------------------------------------------------------
// 2. Asset ingest from Blender/Meshy with .meta preservation.
// ---------------------------------------------------------------------------

fn blender_manifest(source_root: &Path) -> BlenderAssetManifest {
    let texture = write_file(source_root, "textures/albedo.png", b"PNG-ALBEDO-BYTES");
    BlenderAssetManifest {
        schema_version: BLENDER_MANIFEST_SCHEMA_VERSION,
        asset_id: "asset_hero".to_string(),
        operation_id: "op_hero".to_string(),
        blender_version: "4.5.12 LTS".to_string(),
        source: SourceAsset {
            provider: "meshy".to_string(),
            name: "hero.glb".to_string(),
            relative_path: "hero.glb".to_string(),
            sha256: sha256_hex(b"HERO-GLB-BYTES"),
        },
        blend_revisions: Vec::new(),
        artifacts: vec![BlenderArtifact {
            role: BlenderFileRole::Export,
            relative_path: "hero.glb".to_string(),
            sha256: sha256_hex(b"HERO-GLB-BYTES"),
            bytes: b"HERO-GLB-BYTES".len() as u64,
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
                resolved_path: texture.to_string_lossy().to_string(),
                exists: true,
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

fn meshy_manifest(source_root: &Path) -> AssetManifest {
    write_file(source_root, "model.glb", b"MESHY-MODEL-BYTES");
    write_file(source_root, "texture.png", b"MESHY-TEXTURE-BYTES");
    AssetManifest {
        schema_version: ASSET_MANIFEST_SCHEMA_VERSION,
        asset_id: "asset_villain".to_string(),
        provider: "meshy".to_string(),
        brief_digest: "brief".to_string(),
        request_digest: "request".to_string(),
        external_task_id: "task_villain_1".to_string(),
        model_version: "meshy-4".to_string(),
        api_version: "v2".to_string(),
        files: vec![
            AssetFile {
                role: AssetFileRole::Model,
                relative_path: "model.glb".to_string(),
                sha256: sha256_hex(b"MESHY-MODEL-BYTES"),
                bytes: b"MESHY-MODEL-BYTES".len() as u64,
            },
            AssetFile {
                role: AssetFileRole::Texture,
                relative_path: "texture.png".to_string(),
                sha256: sha256_hex(b"MESHY-TEXTURE-BYTES"),
                bytes: b"MESHY-TEXTURE-BYTES".len() as u64,
            },
        ],
        total_bytes: (b"MESHY-MODEL-BYTES".len() + b"MESHY-TEXTURE-BYTES".len()) as u64,
        credits_spent: 20,
        rights: RightsEvidence::meshy("khoa", "receipt:villain"),
        revisions: vec![RevisionRecord::first("task_villain_1", 1)],
        created_at_ms: 1,
    }
}

#[test]
fn test_asset_import_from_blender_meshy_with_meta_preservation() {
    let project = temp_dir("ingest-project");
    let source = temp_dir("ingest-source");
    write_file(source.path(), "hero.glb", b"HERO-GLB-BYTES");

    let manifest = blender_manifest(source.path());
    let first =
        ingest_from_blender(project.path(), source.path(), &manifest, UNITY_ASSET_ROOT).unwrap();
    assert!(first.complete, "ingest defects: {:?}", first.defects);
    assert_eq!(first.assets_of(UnityImporterKind::Model).len(), 1);
    assert_eq!(first.assets_of(UnityImporterKind::Texture).len(), 1);

    for asset in &first.assets {
        assert!(asset.project_path.starts_with("Assets/WindImported/"));
        let absolute = project.path().join(
            asset
                .project_path
                .replace('/', std::path::MAIN_SEPARATOR_STR),
        );
        assert!(absolute.is_file(), "asset missing: {}", absolute.display());
        let meta = absolute.with_extension(format!(
            "{}meta",
            absolute
                .extension()
                .map(|extension| format!("{}.", extension.to_string_lossy()))
                .unwrap_or_default()
        ));
        assert!(meta.is_file(), "meta missing: {}", meta.display());
        assert!(!asset.preserved, "first import cannot be preserved");
        assert_eq!(asset.guid.len(), 32);
    }

    // The GUID is derived from the asset's SHA-256 content hash.
    let model = &first.assets_of(UnityImporterKind::Model)[0];
    assert_eq!(model.guid, guid_from_content_hash(&model.sha256));
    let meta_text =
        std::fs::read_to_string(project.path().join(
            format!("{}.meta", model.project_path).replace('/', std::path::MAIN_SEPARATOR_STR),
        ))
        .unwrap();
    let parsed_meta = UnityMetaFile::parse(&meta_text).unwrap();
    assert_eq!(parsed_meta.guid, model.guid);
    assert_eq!(parsed_meta.importer, UnityImporterKind::Model);

    // Re-import preserves every GUID and adds no duplicate inventory row.
    let second =
        ingest_from_blender(project.path(), source.path(), &manifest, UNITY_ASSET_ROOT).unwrap();
    assert!(second.assets.iter().all(|asset| asset.preserved));
    assert_eq!(
        second
            .assets
            .iter()
            .map(|asset| asset.guid.clone())
            .collect::<Vec<_>>(),
        first
            .assets
            .iter()
            .map(|asset| asset.guid.clone())
            .collect::<Vec<_>>()
    );

    let mut inventory =
        UnityProjectManifest::from_ingest("PilotProject", "2021.3.42f1", &first.assets);
    assert_eq!(inventory.asset_count(), 2);
    let added = inventory.upsert_assets(&second.assets);
    assert_eq!(added, 0, "a reload must not duplicate assets");
    assert_eq!(inventory.asset_count(), 2);
    assert!(!inventory.has_duplicates());
    inventory.verify_unique().unwrap();
    assert!(inventory.asset_by_guid(&model.guid).is_some());

    // The WP09 Meshy manifest ingests through the same layout.
    let meshy = meshy_manifest(source.path());
    let meshy_ingest =
        ingest_from_meshy(project.path(), source.path(), &meshy, UNITY_ASSET_ROOT).unwrap();
    assert!(
        meshy_ingest.complete,
        "meshy defects: {:?}",
        meshy_ingest.defects
    );
    assert_eq!(meshy_ingest.assets_of(UnityImporterKind::Model).len(), 1);
    assert_eq!(meshy_ingest.assets_of(UnityImporterKind::Texture).len(), 1);
    let meshy_added = inventory.upsert_assets(&meshy_ingest.assets);
    assert_eq!(meshy_added, 2);
    inventory.verify_unique().unwrap();
    assert_eq!(inventory.asset_count(), 4);

    // A missing export is a blocking defect, never a silent success.
    let mut broken = manifest.clone();
    broken.artifacts.clear();
    broken.source.relative_path = "does-not-exist.glb".to_string();
    let missing =
        ingest_from_blender(project.path(), source.path(), &broken, UNITY_ASSET_ROOT).unwrap();
    assert!(!missing.complete);
    assert!(missing
        .defects
        .iter()
        .any(|defect| defect.contains("MISSING_EXPORT")));
    assert_eq!(
        missing.require_complete().unwrap_err().code(),
        "UNITY_INGEST_INCOMPLETE"
    );
}

// ---------------------------------------------------------------------------
// 3. Scene inspection, mutation and checkpoint.
// ---------------------------------------------------------------------------

fn pilot_scene() -> UnityScene {
    let mut scene = UnityScene::new("Main");
    scene.add_root(
        SceneNode::new("WorldLight", "WorldLight")
            .with_component(UnityComponent::new("Light").with("intensity", "1.0")),
    );
    scene.add_root(
        SceneNode::new("Player", "Player")
            .with_component(UnityComponent::new("Transform"))
            .with_component(UnityComponent::new("HealthBehaviour").with("health", "100")),
    );
    scene
}

#[test]
fn test_scene_inspection_property_mutation_and_checkpoint() {
    let mut editor = SceneEditor::new(pilot_scene(), "agent", "PilotProject").unwrap();
    assert_eq!(editor.ledger().writer().unwrap().holder, "agent");

    let hierarchy = editor.inspect();
    assert_eq!(hierarchy.scene_id, "Main");
    assert_eq!(hierarchy.revision, 1);
    assert_eq!(hierarchy.nodes.len(), 2);
    let player = hierarchy
        .nodes
        .iter()
        .find(|node| node.id == "Player")
        .unwrap();
    assert!(player.components.contains(&"Transform".to_string()));
    assert!(player.components.contains(&"HealthBehaviour".to_string()));

    let initial = editor.scene().revision;
    let before = editor
        .property("Player", "HealthBehaviour", "health")
        .unwrap()
        .to_string();
    assert_eq!(before, "100");

    let checkpoint = editor.checkpoint("before-health-change");
    editor
        .lock_scene_asset("Assets/Scenes/Main.unity", Revision::new(initial))
        .unwrap();

    let change = editor
        .set_property("Player", "HealthBehaviour", "health", "75")
        .unwrap();
    assert_eq!(change.previous.as_deref(), Some("100"));
    assert_eq!(change.value, "75");
    assert_eq!(
        editor.property("Player", "HealthBehaviour", "health"),
        Some("75")
    );
    assert_eq!(editor.scene().revision, initial + 1);
    assert_eq!(editor.inspect().revision, initial + 1);

    // The ledger tracks the mutation revision.
    assert_eq!(editor.ledger().revision("scene:Main").value, initial + 1);

    // Rollback restores the checkpointed state and revision.
    editor.rollback(&checkpoint.checkpoint_id).unwrap();
    assert_eq!(
        editor.property("Player", "HealthBehaviour", "health"),
        Some("100")
    );
    assert_eq!(editor.scene().revision, initial);
    assert_eq!(editor.ledger().revision("scene:Main").value, initial);
    assert_eq!(
        editor.rollback("ckpt_unknown").unwrap_err().code(),
        "UNITY_SCENE"
    );
}

// ---------------------------------------------------------------------------
// 4. Domain reload recovery via operation id.
// ---------------------------------------------------------------------------

#[test]
fn test_domain_reload_recovery_via_operation_id() {
    let fixture = Rc::new(RefCell::new(
        FixtureUnityBridge::seed().with_domain_reload_after_effect(true),
    ));
    let shared = SharedUnityBridge::new(Rc::clone(&fixture));
    let mut adapter = UnityAdapter::new(Box::new(shared));

    let call = AdapterCall {
        operation_id: "op_wp13_set_health".to_string(),
        attempt_id: "att_wp13_1".to_string(),
        tool: "unity.set_property".to_string(),
        tool_version: 1,
        arguments: json!({
            "scene": "Main",
            "target": "Player",
            "property": "health",
            "value": 75,
            "expected_revision": 1,
        }),
    };

    // The domain reload drops the response after the effect committed.
    let outcome = adapter.invoke(&call).unwrap();
    assert!(matches!(outcome, AdapterOutcome::Reconcile { .. }));
    assert_eq!(
        fixture.borrow().apply_count(),
        1,
        "the effect committed once"
    );
    assert_eq!(
        fixture.borrow().scene_property("Main", "Player", "health"),
        Some("75")
    );

    // Recovery queries by operation id instead of replaying blindly.
    let reconciled = adapter
        .reconcile("op_wp13_set_health")
        .expect("the committed operation is found by external id");
    match reconciled {
        AdapterOutcome::Completed { observation } => {
            assert_eq!(
                observation.external_operation_id.as_deref(),
                Some("op_wp13_set_health")
            );
            assert_eq!(observation.payload["reconciled"], true);
        }
        other => panic!("unexpected outcome {other:?}"),
    }
    assert_eq!(
        fixture.borrow().apply_count(),
        1,
        "reconciliation must not re-execute the mutation"
    );

    // An operation that never committed cannot be reconciled.
    assert!(adapter.reconcile("op_never_committed").is_err());
}

// ---------------------------------------------------------------------------
// 5. Negative outcomes: compile errors and test failures.
// ---------------------------------------------------------------------------

#[test]
fn test_negative_outcomes_compile_error_and_test_failure() {
    let compile_output = "Assets/Scripts/Player.cs(12,34): error CS1002: ; expected\n\
                          Assets/Scripts/Player.cs(20,5): warning CS0219: variable assigned but never used\n";
    let diagnostics = parse_compile_output(compile_output);
    assert_eq!(diagnostics.len(), 2);
    let error = diagnostics.iter().find(|d| d.code == "CS1002").unwrap();
    assert_eq!(error.file, "Assets/Scripts/Player.cs");
    assert_eq!(error.line, 12);
    assert_eq!(error.column, 34);
    assert_eq!(error.message, "; expected");

    let compile_outcome = classify_unity_run(1, compile_output, "");
    match &compile_outcome {
        UnityOperationOutcome::CompileFailed { diagnostics } => {
            assert!(diagnostics.iter().any(|d| d.code == "CS1002"));
        }
        other => panic!("expected a compile failure, got {other:?}"),
    }
    assert!(
        !compile_outcome.succeeded(),
        "a compile error is never success"
    );

    let json_report = r#"{"testCount":4,"testPassCount":3,"testFailCount":1,"testSkipCount":0,
        "results":[{"name":"WindAgent.Tests.PlayerTests.HealthClamps","result":"Failed",
        "message":"Expected 0 but was -5","stackTrace":"at Player.TakeDamage","duration":0.012}]}"#;
    let report = parse_test_runner_json(json_report).unwrap();
    assert_eq!(report.total, 4);
    assert_eq!(report.failed, 1);
    assert!(!report.succeeded());
    assert_eq!(
        report.failures[0].test_name,
        "WindAgent.Tests.PlayerTests.HealthClamps"
    );
    assert_eq!(report.failures[0].message, "Expected 0 but was -5");

    let test_outcome = classify_unity_run(2, json_report, "");
    match &test_outcome {
        UnityOperationOutcome::TestsFailed { report } => {
            assert_eq!(report.failed, 1);
            assert_eq!(
                report.failures[0].test_name,
                "WindAgent.Tests.PlayerTests.HealthClamps"
            );
        }
        other => panic!("expected a test failure, got {other:?}"),
    }
    assert!(!test_outcome.succeeded(), "a failing test is never success");

    // Only a provably clean run reports success.
    let clean = classify_unity_run(
        0,
        r#"{"testCount":3,"testPassCount":3,"testFailCount":0}"#,
        "",
    );
    assert!(matches!(clean, UnityOperationOutcome::Succeeded { .. }));
    assert!(clean.succeeded());
}
