//! Film Studio domain-core integration tests (desktop/03-film-core).
//!
//! These exercise the real migration, real SQLite rows and the real service:
//! project creation seeds the default pipeline, every one of the seven
//! `PipelineOperation` kinds round-trips and persists, story/script documents
//! survive a save, and the production surfaces stay honest (no fabricated
//! render/timeline).

use std::sync::Arc;

use serde_json::json;
use wind_adapters::film::{
    AttachArtifactRequest, CharacterRow, CreateFilmRequest, EditBackend, EditLane, EditOutcome,
    EditProbe, EditSubmission, FilmAgentRole, FilmError, FilmRepository, FilmRoleRegistry,
    FilmStudio, PanelRow, PipelineOperation, RenderEngineProbe, RenderEngineStatus, RenderOutcome,
    RoleCapability, SceneRow, ShotRow, StageProduction, StageWork, DEFAULT_STAGES,
};
use wind_fixtures::FakeClock;
use wind_kernel::Timestamp;
use wind_platform::database::{migration, OwnerInfo, Storage, StorageOptions, StoragePaths};

fn open() -> (tempfile::TempDir, Arc<Storage>) {
    let dir = tempfile::tempdir().unwrap();
    let paths = StoragePaths::from_workspace(dir.path(), ".wind").unwrap();
    let storage = Arc::new(
        Storage::open(
            paths,
            StorageOptions::default(),
            OwnerInfo::new("film-core-tests"),
        )
        .unwrap(),
    );
    (dir, storage)
}

fn open_studio(storage: &Arc<Storage>) -> FilmStudio {
    let clock = Arc::new(FakeClock::new(
        Timestamp::parse("2026-01-01T00:00:00Z").unwrap(),
    ));
    FilmStudio::new(Arc::clone(storage), clock).with_edit_backend(Arc::new(NoEditBackend))
}

struct NoEditBackend;

impl EditBackend for NoEditBackend {
    fn probe(&self) -> EditProbe {
        EditProbe {
            status: "unavailable",
            message: Some(
                "DaVinci Resolve is unavailable: desktop/12-film-davinci test fixture".to_string(),
            ),
            lane: None,
        }
    }

    fn run(&self, _lane: EditLane, _submission: &EditSubmission) -> Result<EditOutcome, FilmError> {
        Err(FilmError::Unavailable(
            "no edit lane in test fixture".to_string(),
        ))
    }
}

/// A probe whose answer the test chooses, so the render path never depends on
/// what is installed on the machine running the suite.
struct FixedEngine(RenderEngineStatus);

impl RenderEngineProbe for FixedEngine {
    fn probe(&self) -> RenderEngineStatus {
        self.0.clone()
    }
}

fn available_engine() -> RenderEngineStatus {
    RenderEngineStatus::available("unreal 5.8.2 (fixture)", "C:/pilot/Film.uproject")
}

fn open_studio_with_engine(storage: &Arc<Storage>, engine: RenderEngineStatus) -> FilmStudio {
    let clock = Arc::new(FakeClock::new(
        Timestamp::parse("2026-01-01T00:00:00Z").unwrap(),
    ));
    FilmStudio::with_render_engine(Arc::clone(storage), clock, Arc::new(FixedEngine(engine)))
        .with_edit_backend(Arc::new(NoEditBackend))
}

/// One scene + shot under a film, enough for the render path.
fn seed_shot(
    storage: &Arc<Storage>,
    film_id: &str,
    shot_id: &str,
    duration_sec: f64,
    fps: u32,
    resolution: &str,
) {
    let now = Timestamp::parse("2026-01-01T00:00:00Z").unwrap();
    let scene_id = format!("scene-{shot_id}");
    let film = film_id.to_string();
    let shot = shot_id.to_string();
    let scene = scene_id.clone();
    let resolution = resolution.to_string();
    storage
        .commit(move |tx| {
            FilmRepository.insert_scene(
                tx,
                &SceneRow {
                    scene_id: scene.clone(),
                    film_id: film.clone(),
                    position: 1,
                    slug: "set".to_string(),
                    title: "Set".to_string(),
                    description: String::new(),
                    location: "INT. STAGE".to_string(),
                    time_of_day: "NIGHT".to_string(),
                    status: "ready".to_string(),
                    asset_ids_json: "[]".to_string(),
                    thumbnail_url: None,
                    created_at: now,
                    updated_at: now,
                },
            )?;
            FilmRepository.insert_shot(
                tx,
                &ShotRow {
                    shot_id: shot,
                    film_id: film,
                    scene_id: scene,
                    position: 1,
                    label: "Fixture shot".to_string(),
                    description: String::new(),
                    camera_move: "dolly".to_string(),
                    lens_mm: 35,
                    frame_rate: fps,
                    resolution,
                    angle: "eye level".to_string(),
                    duration_sec,
                    take_count: 0,
                    selected_take: None,
                    status: "planned".to_string(),
                    render_url: None,
                    preview_url: None,
                    character_ids_json: "[]".to_string(),
                    environment_asset_id: None,
                    lighting_preset: None,
                    created_at: now,
                    updated_at: now,
                },
            )?;
            Ok(())
        })
        .unwrap();
}

fn create(studio: &FilmStudio, title: &str) -> wind_adapters::film::FilmProjectView {
    studio
        .create_project(CreateFilmRequest {
            title: title.to_string(),
            episode: Some("S1E1".to_string()),
            duration_target_sec: Some(1200),
            description: Some("a salvage crew finds a door".to_string()),
        })
        .unwrap()
}

fn op(value: serde_json::Value) -> PipelineOperation {
    serde_json::from_value(value).expect("pipeline operation decodes from the wire shape")
}

fn stage_id(stages: &[wind_adapters::film::PipelineStageView], key: &str) -> String {
    stages
        .iter()
        .find(|stage| stage.key == key)
        .unwrap_or_else(|| panic!("stage {key} exists"))
        .id
        .clone()
}

#[test]
fn migration_creates_the_film_tables_and_a_fresh_studio_is_empty() {
    let (dir, storage) = open();
    assert_eq!(storage.schema_version(), migration::latest_version());
    assert!(
        migration::migration(18).is_some(),
        "0018 must be embedded (0017 belongs to desktop/02-assets)"
    );
    assert!(
        migration::migration(19).is_some(),
        "0019 must be embedded (render queue/takes, desktop/11-film-unreal)"
    );

    let tables = storage
        .read(|conn| {
            let count: i64 = conn
                .raw()
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN (
                       'film_projects', 'production_stages', 'stage_artifacts', 'scenes', 'shots',
                       'characters', 'storyboard_panels', 'film_documents', 'render_jobs',
                       'render_takes')",
                    [],
                    |row| row.get(0),
                )
                .map_err(wind_platform::database::StorageError::from)?;
            Ok(count)
        })
        .unwrap();
    assert_eq!(tables, 10, "0018 + 0019 must create the ten film tables");

    let studio = open_studio(&storage);
    assert!(studio.list_projects().unwrap().is_empty());
    drop(storage);
    drop(dir);
}

#[test]
fn create_seeds_the_default_fourteen_stage_pipeline_and_persists() {
    let (dir, storage) = open();
    let studio = open_studio(&storage);
    let film = create(&studio, "Orbital Tide — Episode 1");

    assert!(film.summary.id.starts_with("film-"), "{}", film.summary.id);
    assert_eq!(film.summary.title, "Orbital Tide — Episode 1");
    assert_eq!(film.summary.episode.as_deref(), Some("S1E1"));
    assert_eq!(film.summary.duration_target_sec, 1200);
    assert_eq!(film.description, "a salvage crew finds a door");
    assert_eq!(film.stage_count, 14);
    assert_eq!(film.done_stage_count, 0);
    assert_eq!(film.summary.current_stage, "idea");
    assert_eq!(film.summary.progress_pct, 0);

    let pipeline = studio.pipeline(&film.summary.id).unwrap();
    assert_eq!(pipeline.len(), 14);
    let keys: Vec<&str> = pipeline.iter().map(|stage| stage.key.as_str()).collect();
    let expected: Vec<&str> = DEFAULT_STAGES.iter().map(|(key, _)| *key).collect();
    assert_eq!(keys, expected);
    assert_eq!(pipeline[0].dependencies, Vec::<String>::new());
    assert_eq!(pipeline[1].dependencies, vec!["idea".to_string()]);
    assert_eq!(pipeline[13].dependencies, vec!["review".to_string()]);
    assert!(pipeline.iter().all(|stage| stage.state == "PENDING"));
    assert!(pipeline.iter().all(|stage| stage.agent_id.is_none()));

    // A fresh service on the same database reads the same persisted rows.
    let reopened = open_studio(&storage);
    let persisted = reopened.pipeline(&film.summary.id).unwrap();
    assert_eq!(
        persisted, pipeline,
        "the pipeline is persisted, not in-memory"
    );
    drop(storage);
    drop(dir);
}

#[test]
fn add_remove_and_reorder_round_trip_and_persist() {
    let (dir, storage) = open();
    let studio = open_studio(&storage);
    let film = create(&studio, "Orbital Tide");
    let id = film.summary.id.clone();

    // add after storyboard: dependencies name the anchor stage key
    let storyboard = stage_id(&studio.pipeline(&id).unwrap(), "storyboard");
    let pipeline = studio
        .update_pipeline(
            &id,
            op(json!({"kind": "add", "afterId": storyboard,
                      "stage": {"key": "color_grade", "label": "Color grade"}})),
        )
        .unwrap();
    assert_eq!(pipeline.len(), 15);
    let added = pipeline
        .iter()
        .find(|stage| stage.key == "color_grade")
        .expect("custom stage exists");
    assert_eq!(added.state, "PENDING");
    assert_eq!(added.dependencies, vec!["storyboard".to_string()]);
    let custom_id = added.id.clone();
    assert_eq!(
        pipeline.iter().position(|stage| stage.id == custom_id),
        Some(4),
        "inserted directly after the anchor stage"
    );

    // add at the front when afterId is null
    let pipeline = studio
        .update_pipeline(
            &id,
            op(json!({"kind": "add", "afterId": null,
                      "stage": {"key": "cold_open", "label": "Cold open"}})),
        )
        .unwrap();
    assert_eq!(pipeline[0].key, "cold_open");
    assert!(pipeline[0].dependencies.is_empty());

    // reorder the custom stage to the front
    let pipeline = studio
        .update_pipeline(
            &id,
            op(json!({"kind": "reorder", "stageId": custom_id, "afterId": null})),
        )
        .unwrap();
    assert_eq!(pipeline[0].id, custom_id);

    // remove it; artifacts-free stage just disappears
    let pipeline = studio
        .update_pipeline(&id, op(json!({"kind": "remove", "stageId": custom_id})))
        .unwrap();
    assert!(!pipeline.iter().any(|stage| stage.id == custom_id));

    let reopened = open_studio(&storage);
    let persisted = reopened.pipeline(&id).unwrap();
    assert_eq!(persisted, pipeline, "add/remove/reorder persisted");
    assert_eq!(persisted.len(), 15, "the front add survived the reopen");
    drop(storage);
    drop(dir);
}

#[test]
fn assign_retry_and_request_revision_round_trip() {
    let (dir, storage) = open();
    let studio = open_studio(&storage);
    let film = create(&studio, "Orbital Tide");
    let id = film.summary.id.clone();
    let story = stage_id(&studio.pipeline(&id).unwrap(), "story");

    let pipeline = studio
        .update_pipeline(
            &id,
            op(json!({"kind": "assign", "stageId": story, "agentId": "sub-writer"})),
        )
        .unwrap();
    let stage = pipeline.iter().find(|stage| stage.id == story).unwrap();
    assert_eq!(stage.agent_id.as_deref(), Some("sub-writer"));
    assert_eq!(
        stage.agent_name.as_deref(),
        Some("Writer"),
        "the Director registry names the canon crew"
    );

    let pipeline = studio
        .update_pipeline(&id, op(json!({"kind": "retry", "stageId": story})))
        .unwrap();
    let stage = pipeline.iter().find(|stage| stage.id == story).unwrap();
    assert_eq!(stage.retry_count, 1);
    assert_eq!(stage.state, "RUNNING");

    let pipeline = studio
        .update_pipeline(
            &id,
            op(json!({"kind": "request_revision", "stageId": story,
                      "note": "the key must stay visible in frame"})),
        )
        .unwrap();
    let stage = pipeline.iter().find(|stage| stage.id == story).unwrap();
    assert_eq!(stage.review.status, "revision_requested");
    assert_eq!(stage.review.reviewer.as_deref(), Some("Film Director"));
    assert_eq!(
        stage.review.note.as_deref(),
        Some("the key must stay visible in frame")
    );
    assert!(stage.review.at.is_some());

    // Unassign clears both columns.
    let pipeline = studio
        .update_pipeline(
            &id,
            op(json!({"kind": "assign", "stageId": story, "agentId": null})),
        )
        .unwrap();
    let stage = pipeline.iter().find(|stage| stage.id == story).unwrap();
    assert!(stage.agent_id.is_none() && stage.agent_name.is_none());

    let reopened = open_studio(&storage);
    let pipeline = reopened.pipeline(&id).unwrap();
    let stage = pipeline.iter().find(|stage| stage.id == story).unwrap();
    assert_eq!(stage.retry_count, 1);
    assert_eq!(stage.review.status, "revision_requested");
    drop(storage);
    drop(dir);
}

#[test]
fn advance_walks_the_state_machine_declares_one_output_and_reaches_done() {
    let (dir, storage) = open();
    let studio = open_studio(&storage);
    let film = create(&studio, "Orbital Tide");
    let id = film.summary.id.clone();
    let story = stage_id(&studio.pipeline(&id).unwrap(), "story");

    let expect = |state: &str| {
        let pipeline = studio
            .update_pipeline(&id, op(json!({"kind": "advance", "stageId": story})))
            .unwrap();
        let stage = pipeline.iter().find(|stage| stage.id == story).unwrap();
        assert_eq!(stage.state, state);
        pipeline
    };

    expect("READY");
    expect("RUNNING");
    let pipeline = expect("REVIEW");
    let stage = pipeline.iter().find(|stage| stage.id == story).unwrap();
    assert_eq!(stage.review.status, "requested");
    let pipeline = expect("DONE");
    let stage = pipeline.iter().find(|stage| stage.id == story).unwrap();
    assert_eq!(stage.review.status, "approved");
    assert_eq!(stage.outputs.len(), 1, "DONE declares exactly one output");
    assert_eq!(stage.outputs[0].kind, "story");
    assert_eq!(stage.outputs[0].version, 1);
    assert_eq!(stage.outputs[0].location, format!("film://{id}/story/v1"));
    assert!(
        stage.outputs[0].size_bytes.is_none(),
        "no file was produced"
    );

    // DONE is a fixpoint: a replayed advance changes nothing and declares no
    // second artifact.
    let pipeline = expect("DONE");
    let stage = pipeline.iter().find(|stage| stage.id == story).unwrap();
    assert_eq!(stage.outputs.len(), 1);

    // The project projection follows the persisted state.
    let film = studio.project(&id).unwrap();
    assert_eq!(film.done_stage_count, 1);
    assert_eq!(film.summary.progress_pct, 7, "1/14 rounded down");
    assert_eq!(
        film.summary.current_stage, "story",
        "the last DONE stage until a later stage becomes READY"
    );

    // The artifact list is a real read, filterable by stage.
    let artifacts = studio.artifacts(&id, None).unwrap();
    assert_eq!(artifacts.len(), 1);
    assert_eq!(artifacts[0].id, stage.outputs[0].id);
    let scoped = studio.artifacts(&id, Some(&story)).unwrap();
    assert_eq!(scoped.len(), 1);
    let other = stage_id(&studio.pipeline(&id).unwrap(), "script");
    assert!(studio.artifacts(&id, Some(&other)).unwrap().is_empty());

    // A retry/re-advance cycle declares v2, not a duplicate v1.
    studio
        .update_pipeline(&id, op(json!({"kind": "retry", "stageId": story})))
        .unwrap();
    expect("REVIEW");
    let pipeline = expect("DONE");
    let stage = pipeline.iter().find(|stage| stage.id == story).unwrap();
    assert_eq!(stage.outputs.len(), 2);
    assert_eq!(stage.outputs[1].version, 2);
    drop(storage);
    drop(dir);
}

#[test]
fn story_and_script_documents_round_trip_per_film() {
    let (dir, storage) = open();
    let studio = open_studio(&storage);
    let film_a = create(&studio, "A");
    let film_b = create(&studio, "B");
    let a = film_a.summary.id.clone();
    let b = film_b.summary.id.clone();

    // A film with no document row reads an honest empty document.
    let empty = studio.story(&a).unwrap();
    assert!(empty.beats.is_empty() && empty.logline.is_empty());
    assert_eq!(empty.updated_at, film_a.created_at);

    let doc = wind_adapters::film::StoryDocView {
        logline: "A salvage crew wakes a tide gate.".to_string(),
        synopsis: String::new(),
        themes: vec!["Trust".to_string()],
        beats: vec![wind_adapters::film::StoryBeatView {
            id: "beat-1".to_string(),
            at: 1,
            title: "Cold open".to_string(),
            text: "The drone drifts.".to_string(),
            state: "draft".to_string(),
        }],
        updated_at: 0,
    };
    let saved = studio.save_story(&a, doc).unwrap();
    assert_eq!(
        saved.updated_at, 1_767_225_600_000,
        "server clock overwrites"
    );
    let read = studio.story(&a).unwrap();
    assert_eq!(read, saved);
    assert!(
        studio.story(&b).unwrap().beats.is_empty(),
        "documents are per film"
    );

    let script = wind_adapters::film::ScriptDocView {
        scenes: vec![wind_adapters::film::ScriptSceneView {
            id: "scene-1".to_string(),
            heading: "INT. COCKPIT — NIGHT".to_string(),
            description: "Frost on the canopy.".to_string(),
            lines: vec![wind_adapters::film::ScriptLineView {
                id: "line-1".to_string(),
                speaker: "MIKA".to_string(),
                parenthetical: Some("V.O.".to_string()),
                text: "Tide gate cycle is wrong.".to_string(),
            }],
            updated_at: 0,
        }],
        updated_at: 0,
    };
    let saved = studio.save_script(&a, script).unwrap();
    assert_eq!(studio.script(&a).unwrap(), saved);
    assert!(studio.script(&b).unwrap().scenes.is_empty());

    // Garbage is refused, not stored.
    let bad = serde_json::from_value::<wind_adapters::film::StoryDocView>(json!({
        "logline": "x", "synopsis": "", "themes": [],
        "beats": [{"id": "b", "at": 0, "title": "t", "text": "", "state": "published"}],
        "updatedAt": 0
    }))
    .unwrap();
    assert!(matches!(
        studio.save_story(&a, bad),
        Err(FilmError::Invalid(_))
    ));

    // A reopened service sees the saved documents (persisted, not cached).
    let reopened = open_studio(&storage);
    assert_eq!(reopened.story(&a).unwrap(), read);
    drop(storage);
    drop(dir);
}

#[test]
fn director_plan_failure_reopen_and_draft_persistence() {
    let (dir, storage) = open();
    let studio = open_studio(&storage);
    let film = create(&studio, "Orbital Tide");
    let id = film.summary.id.clone();
    let story = stage_id(&studio.pipeline(&id).unwrap(), "story");

    // The operator assigns the orchestrator to story before the plan runs; the
    // plan must never overwrite an existing assignment.
    studio
        .update_pipeline(
            &id,
            op(json!({"kind": "assign", "stageId": story, "agentId": "sess-a1b2c3"})),
        )
        .unwrap();
    let assigned = studio.assign_default_agents(&id).unwrap();
    assert_eq!(
        assigned, 6,
        "idea/script/storyboard/assets/scene_setup/acting"
    );
    let pipeline = studio.pipeline(&id).unwrap();
    let by_key = |key: &str| {
        pipeline
            .iter()
            .find(|stage| stage.key == key)
            .unwrap_or_else(|| panic!("stage {key} exists"))
            .clone()
    };
    assert_eq!(by_key("story").agent_id.as_deref(), Some("sess-a1b2c3"));
    assert_eq!(by_key("story").agent_name.as_deref(), Some("Film Director"));
    assert_eq!(
        by_key("storyboard").agent_id.as_deref(),
        Some("sub-storyboard")
    );
    assert_eq!(
        by_key("storyboard").agent_name.as_deref(),
        Some("Storyboarder")
    );
    assert_eq!(by_key("assets").agent_id.as_deref(), Some("sub-asset"));
    assert_eq!(
        by_key("scene_setup").agent_id.as_deref(),
        Some("sub-unreal")
    );
    assert_eq!(
        by_key("character_acting").agent_id.as_deref(),
        Some("sub-unreal")
    );
    assert!(by_key("lighting").agent_id.is_none(), "no default crew");
    assert!(by_key("shooting").agent_id.is_none(), "no default crew");

    // A stage detail names the canonical product role, not the stage key.
    let detail = studio.stage(&id, &story).unwrap();
    assert_eq!(detail.agent.as_ref().unwrap().role, "Orchestrator");
    let storyboard = stage_id(&pipeline, "storyboard");
    let detail = studio.stage(&id, &storyboard).unwrap();
    assert_eq!(detail.agent.as_ref().unwrap().role, "Storyboard · Panels");

    // A failed run is booked on the stage; reopening sends it back to RUNNING.
    studio.mark_stage_failed(&id, &story).unwrap();
    let stage = studio
        .pipeline(&id)
        .unwrap()
        .into_iter()
        .find(|stage| stage.id == story)
        .unwrap();
    assert_eq!(stage.state, "FAILED");
    assert_eq!(stage.retry_count, 1);
    studio.reopen_stage(&id, &story).unwrap();
    let stage = studio
        .pipeline(&id)
        .unwrap()
        .into_iter()
        .find(|stage| stage.id == story)
        .unwrap();
    assert_eq!(stage.state, "RUNNING");

    // Drafts merge into the document and version deterministically per stage.
    let first = studio
        .append_story_draft(&id, "story", "The drone drifts.")
        .unwrap();
    assert_eq!(first.beats.len(), 1);
    assert_eq!(first.beats[0].id, "beat-story-1");
    assert_eq!(first.beats[0].text, "The drone drifts.");
    assert_eq!(first.beats[0].state, "draft");
    let second = studio
        .append_story_draft(&id, "story", "The gate opens.")
        .unwrap();
    assert_eq!(second.beats.len(), 2);
    assert_eq!(second.beats[1].id, "beat-story-2");
    assert_eq!(
        second.beats[0].text, "The drone drifts.",
        "the draft is appended"
    );

    let script = studio
        .append_script_draft(&id, "script", "INT. COCKPIT — NIGHT")
        .unwrap();
    assert_eq!(script.scenes.len(), 1);
    assert_eq!(script.scenes[0].id, "scene-script-1");
    assert_eq!(script.scenes[0].description, "INT. COCKPIT — NIGHT");
    assert!(script.scenes[0].lines.is_empty(), "no fabricated dialogue");

    // Everything persisted: a fresh service reads the same rows.
    let reopened = open_studio(&storage);
    assert_eq!(reopened.story(&id).unwrap(), second);
    assert_eq!(reopened.script(&id).unwrap(), script);
    assert_eq!(
        reopened
            .pipeline(&id)
            .unwrap()
            .into_iter()
            .find(|stage| stage.id == storyboard)
            .unwrap()
            .agent_name
            .as_deref(),
        Some("Storyboarder")
    );
    drop(storage);
    drop(dir);
}

#[test]
fn scenes_shots_characters_and_panels_are_real_reads() {
    let (dir, storage) = open();
    let studio = open_studio(&storage);
    let film = create(&studio, "Orbital Tide");
    let id = film.summary.id.clone();
    let now = Timestamp::parse("2026-01-01T00:00:00Z").unwrap();

    let repo = FilmRepository;
    let seed_id = id.clone();
    storage
        .commit(move |tx| {
            repo.insert_scene(
                tx,
                &SceneRow {
                    scene_id: "scene-001".to_string(),
                    film_id: seed_id.clone(),
                    position: 1,
                    slug: "cockpit-wake".to_string(),
                    title: "Cockpit wake".to_string(),
                    description: String::new(),
                    location: "INT. CERES STATION — COCKPIT".to_string(),
                    time_of_day: "NIGHT".to_string(),
                    status: "done".to_string(),
                    asset_ids_json: r#"["asset-hero-mika","asset-model-ceres-cockpit"]"#
                        .to_string(),
                    thumbnail_url: None,
                    created_at: now,
                    updated_at: now,
                },
            )?;
            repo.insert_shot(
                tx,
                &ShotRow {
                    shot_id: "shot-001".to_string(),
                    film_id: seed_id.clone(),
                    scene_id: "scene-001".to_string(),
                    position: 1,
                    label: "Mika alone in the cockpit".to_string(),
                    description: String::new(),
                    camera_move: "dolly".to_string(),
                    lens_mm: 35,
                    frame_rate: 24,
                    resolution: "4096x2160".to_string(),
                    angle: "eye level".to_string(),
                    duration_sec: 6.5,
                    take_count: 3,
                    selected_take: Some(3),
                    status: "rendered".to_string(),
                    render_url: None,
                    preview_url: None,
                    character_ids_json: r#"["char-mika"]"#.to_string(),
                    environment_asset_id: Some("asset-model-ceres-cockpit".to_string()),
                    lighting_preset: Some("HUD cyan key".to_string()),
                    created_at: now,
                    updated_at: now,
                },
            )?;
            repo.insert_shot(
                tx,
                &ShotRow {
                    shot_id: "shot-002".to_string(),
                    film_id: seed_id.clone(),
                    scene_id: "scene-001".to_string(),
                    position: 2,
                    label: "TYCHO readout".to_string(),
                    description: String::new(),
                    camera_move: "static".to_string(),
                    lens_mm: 24,
                    frame_rate: 24,
                    resolution: "4096x2160".to_string(),
                    angle: "low angle".to_string(),
                    duration_sec: 3.2,
                    take_count: 0,
                    selected_take: None,
                    status: "planned".to_string(),
                    render_url: None,
                    preview_url: None,
                    character_ids_json: "[]".to_string(),
                    environment_asset_id: None,
                    lighting_preset: None,
                    created_at: now,
                    updated_at: now,
                },
            )?;
            repo.insert_character(
                tx,
                &CharacterRow {
                    character_id: "char-mika".to_string(),
                    film_id: seed_id.clone(),
                    name: "Mika Reyes".to_string(),
                    role: "lead".to_string(),
                    description: String::new(),
                    asset_id: Some("asset-hero-mika".to_string()),
                    thumbnail_url: None,
                    voice: Some("Nova-1".to_string()),
                    scenes_json: r#"["Cockpit Wake"]"#.to_string(),
                    created_at: now,
                    updated_at: now,
                },
            )?;
            repo.insert_panel(
                tx,
                &PanelRow {
                    panel_id: "panel-001".to_string(),
                    film_id: seed_id.clone(),
                    scene_id: "scene-001".to_string(),
                    shot_id: Some("shot-001".to_string()),
                    position: 1,
                    caption: "Mika alone".to_string(),
                    camera: "35mm · slow dolly in".to_string(),
                    notes: String::new(),
                    image_url: None,
                    state: "draft".to_string(),
                    created_at: now,
                    updated_at: now,
                },
            )?;
            Ok(())
        })
        .unwrap();

    let scenes = studio.scenes(&id).unwrap();
    assert_eq!(scenes.len(), 1);
    assert_eq!(
        scenes[0].shots, 2,
        "shot count is derived from the shots table"
    );
    assert_eq!(scenes[0].asset_ids.len(), 2);

    let shots = studio.shots(&id, None).unwrap();
    assert_eq!(shots.len(), 2);
    assert_eq!(shots[0].camera.movement, "dolly");
    assert_eq!(shots[0].selected_take, Some(3));
    assert_eq!(shots[0].character_ids, vec!["char-mika".to_string()]);
    assert_eq!(studio.shots(&id, Some("scene-001")).unwrap().len(), 2);
    assert!(studio.shots(&id, Some("scene-404")).unwrap().is_empty());

    let characters = studio.characters(&id).unwrap();
    assert_eq!(characters.len(), 1);
    assert_eq!(characters[0].asset_id.as_deref(), Some("asset-hero-mika"));

    let panels = studio.storyboard(&id).unwrap();
    assert_eq!(panels.len(), 1);
    assert_eq!(panels[0].shot_id.as_deref(), Some("shot-001"));

    // The summary counts are real reads over those rows.
    let film = studio.project(&id).unwrap();
    assert_eq!(film.summary.scene_count, 1);
    assert_eq!(film.summary.shot_count, 2);
    assert_eq!(
        film.summary.asset_ref_count, 2,
        "distinct asset ids across scenes/shots/characters"
    );
    drop(storage);
    drop(dir);
}

#[test]
fn review_view_reflects_persisted_stage_review_state() {
    let (dir, storage) = open();
    let studio = open_studio(&storage);
    let film = create(&studio, "Orbital Tide");
    let id = film.summary.id.clone();
    let story = stage_id(&studio.pipeline(&id).unwrap(), "story");

    let fresh = studio.review(&id).unwrap();
    assert_eq!(fresh.status, "not_started");
    assert!(fresh.items.is_empty() && fresh.reviewers.is_empty());

    // RUNNING -> REVIEW sets a requested review.
    for _ in 0..3 {
        studio
            .update_pipeline(&id, op(json!({"kind": "advance", "stageId": story})))
            .unwrap();
    }
    let review = studio.review(&id).unwrap();
    assert_eq!(review.status, "in_review");
    assert_eq!(review.items.len(), 1);
    assert_eq!(review.items[0].state, "open");
    assert_eq!(review.reviewers[0].name, "Film Director");
    assert_eq!(review.reviewers[0].state, "pending");

    // A revision request flips the item and the reviewer.
    studio
        .update_pipeline(
            &id,
            op(json!({"kind": "request_revision", "stageId": story, "note": "keep the key in frame"})),
        )
        .unwrap();
    let review = studio.review(&id).unwrap();
    assert_eq!(review.status, "changes_requested");
    assert_eq!(review.items[0].state, "changes_requested");
    assert_eq!(
        review.items[0].note.as_deref(),
        Some("keep the key in frame")
    );
    assert_eq!(review.reviewers[0].state, "changes_requested");

    // REVIEW -> DONE approves it.
    studio
        .update_pipeline(&id, op(json!({"kind": "advance", "stageId": story})))
        .unwrap();
    let review = studio.review(&id).unwrap();
    assert_eq!(review.status, "approved");
    assert_eq!(review.items[0].state, "resolved");
    assert_eq!(review.reviewers[0].state, "approved");
    drop(storage);
    drop(dir);
}

#[test]
fn shooting_and_edit_are_honest_unavailable_views() {
    let (dir, storage) = open();
    let studio = open_studio(&storage);
    let film = create(&studio, "Orbital Tide");
    let id = film.summary.id.clone();

    let shooting = studio.shooting(&id).unwrap();
    assert_eq!(shooting.render_engine, "unreal");
    assert_eq!(shooting.engine_status, "unavailable");
    assert!(shooting.render_queue.is_empty());
    assert!(shooting.takes.is_empty());
    let message = shooting.engine_message.unwrap_or_default();
    assert!(
        message.contains("desktop/11-film-unreal"),
        "the message names the owning branch: {message}"
    );

    let edit = studio.edit(&id).unwrap();
    assert_eq!(edit.tool, "davinci");
    assert_eq!(edit.tool_status, "unavailable");
    assert!(edit.timeline.is_empty() && edit.transitions.is_empty() && edit.subtitles.is_empty());
    assert!(edit.render_job.is_none());
    let message = edit.tool_message.unwrap_or_default();
    assert!(
        message.contains("desktop/12-film-davinci"),
        "the message names the owning branch: {message}"
    );
    drop(storage);
    drop(dir);
}

/// Recorded takes become durable stage artifacts (`film_artifact_attach`,
/// desktop/10-film-recording). Every row is validated before a transaction
/// opens, and the list comes back read from the database.
#[test]
fn attaching_recorded_segments_persists_validated_artifacts() {
    let (dir, storage) = open();
    let studio = open_studio(&storage);
    let film = create(&studio, "Orbital Tide");
    let id = film.summary.id.clone();
    let shooting = stage_id(&studio.pipeline(&id).unwrap(), "shooting");

    let attached = studio
        .attach_artifacts(
            &id,
            &shooting,
            vec![
                AttachArtifactRequest {
                    kind: "other".to_string(),
                    label: "Mika alone in the cockpit — 1 segment".to_string(),
                    location: "D:\\recordings\\exports\\art-take-1.mp4".to_string(),
                    version: Some(1),
                    size_bytes: Some(12_582_912),
                },
                AttachArtifactRequest {
                    kind: "render".to_string(),
                    label: "proxy".to_string(),
                    location: "D:\\recordings\\exports\\art-take-1-proxy.mp4".to_string(),
                    version: None,
                    size_bytes: None,
                },
            ],
        )
        .unwrap();
    assert_eq!(attached.len(), 2);
    // The read-back order is `(created_at, artifact_id)`, so the rows are
    // looked up by label rather than by insertion position.
    let take = attached
        .iter()
        .find(|artifact| artifact.kind == "other")
        .expect("the take is attached");
    assert_eq!(take.version, 1);
    assert_eq!(take.size_bytes, Some(12_582_912));
    let proxy = attached
        .iter()
        .find(|artifact| artifact.kind == "render")
        .expect("the proxy is attached");
    assert_eq!(proxy.version, 1, "version defaults to 1");

    // A fresh studio over the same storage reads the same rows.
    let reopened = open_studio(&storage);
    let listed = reopened.artifacts(&id, Some(&shooting)).unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed, attached);

    // Every validation failure attaches nothing.
    let before = reopened.artifacts(&id, None).unwrap().len();
    for bad in [
        AttachArtifactRequest {
            kind: "explode".to_string(),
            label: "x".to_string(),
            location: "y".to_string(),
            version: None,
            size_bytes: None,
        },
        AttachArtifactRequest {
            kind: "other".to_string(),
            label: "  ".to_string(),
            location: "y".to_string(),
            version: None,
            size_bytes: None,
        },
        AttachArtifactRequest {
            kind: "other".to_string(),
            label: "x".to_string(),
            location: " ".to_string(),
            version: None,
            size_bytes: None,
        },
        AttachArtifactRequest {
            kind: "other".to_string(),
            label: "x".to_string(),
            location: "y".to_string(),
            version: Some(0),
            size_bytes: None,
        },
        AttachArtifactRequest {
            kind: "other".to_string(),
            label: "x".to_string(),
            location: "y".to_string(),
            version: None,
            size_bytes: Some(-1),
        },
    ] {
        assert!(matches!(
            studio.attach_artifacts(&id, &shooting, vec![bad]),
            Err(FilmError::Invalid(_))
        ));
    }
    assert_eq!(reopened.artifacts(&id, None).unwrap().len(), before);

    // A whitespace-only list is refused too.
    assert!(matches!(
        studio.attach_artifacts(&id, &shooting, Vec::new()),
        Err(FilmError::Invalid(_))
    ));

    drop(storage);
    drop(dir);
}

#[test]
fn attach_rejects_an_unknown_film_or_stage() {
    let (dir, storage) = open();
    let studio = open_studio(&storage);
    let film = create(&studio, "Orbital Tide");
    let id = film.summary.id.clone();
    let take = AttachArtifactRequest {
        kind: "other".to_string(),
        label: "take".to_string(),
        location: "D:\\take.mp4".to_string(),
        version: None,
        size_bytes: None,
    };

    assert!(matches!(
        studio.attach_artifacts("film-nope", "stage-nope", vec![take.clone()]),
        Err(FilmError::NotFound(_))
    ));
    assert!(matches!(
        studio.attach_artifacts(&id, "stage-nope", vec![take]),
        Err(FilmError::StageNotFound { .. })
    ));
    drop(storage);
    drop(dir);
}

#[test]
fn role_registry_shape_and_typed_availability() {
    let registry = FilmRoleRegistry::canon();
    assert_eq!(registry.roles().len(), 11, "eleven canon specialist roles");

    let writer = registry.role("writer").expect("writer is canon");
    assert_eq!((writer.worker_id, writer.label), ("sub-writer", "Writer"));
    assert_eq!(writer.capability, RoleCapability::Text);

    // The UI canon keeps its ids; the registry names the product roles.
    assert_eq!(
        wind_adapters::film::roles::agent_name("sub-writer"),
        "Writer"
    );
    assert_eq!(
        wind_adapters::film::roles::agent_name("sub-lighting"),
        "Lighting Agent"
    );
    assert_eq!(
        wind_adapters::film::roles::role_of_agent("sub-unreal"),
        Some("Scene setup · Shooting"),
        "the UI canon role text wins where it exists"
    );

    // Producer: text role + a real sink.
    assert_eq!(
        registry.production_for("story", Some("sub-writer")),
        StageProduction::Producible(StageWork::Story)
    );
    assert_eq!(
        registry.production_for("script", None),
        StageProduction::Producible(StageWork::Script),
        "the stage owner is the fallback when no worker is assigned"
    );

    // Non-producer: assignable, but the typed path names the owning branch.
    match registry.production_for("shooting", Some("sub-unreal")) {
        StageProduction::Unavailable { role, branch } => {
            assert_eq!(role, "unreal");
            assert_eq!(branch, "desktop/11-film-unreal");
        }
        other => panic!("expected an unavailable shooting path, got {other:?}"),
    }
    match registry.production_for("edit", None) {
        StageProduction::Unavailable { role, branch } => {
            assert_eq!(role, "editor");
            assert_eq!(branch, "desktop/12-film-davinci");
        }
        other => panic!("expected an unavailable edit path, got {other:?}"),
    }
    // `character_acting` is owned by the Character Agent, not the Unreal Tech
    // the UI canon assigns it to by default.
    assert_eq!(
        registry.for_stage("character_acting").map(|role| role.key),
        Some("character")
    );
    // `final` belongs to the Director's approval, not to a role.
    assert_eq!(
        registry.production_for("final", None),
        StageProduction::Unassigned
    );
}

#[test]
fn custom_role_addition_joins_the_registry() {
    let mut registry = FilmRoleRegistry::canon();
    let narrator = FilmAgentRole {
        key: "narrator",
        worker_id: "sub-narrator",
        label: "Narrator",
        display_role: "Narration",
        description: "Writes the voice-over narration.",
        prompt: "Write the narration for the stage.",
        stages: &["story"],
        capability: RoleCapability::Text,
        owner_branch: "desktop/09-film-subagents",
    };
    registry.register(narrator);

    assert_eq!(registry.roles().len(), 12, "a custom role is added");
    assert_eq!(
        registry.role("narrator").map(|role| role.label),
        Some("Narrator")
    );
    assert_eq!(
        registry.by_worker_id("sub-narrator").map(|role| role.key),
        Some("narrator")
    );
    assert_eq!(
        registry.production_for("story", Some("sub-narrator")),
        StageProduction::Producible(StageWork::Story),
        "a registered text role produces where the sink exists"
    );

    // Re-registering the same key replaces it instead of duplicating.
    registry.register(FilmAgentRole {
        label: "Series Narrator",
        ..narrator
    });
    assert_eq!(registry.roles().len(), 12);
    assert_eq!(
        registry.role("narrator").map(|role| role.label),
        Some("Series Narrator")
    );

    // A worker id nobody registered keeps the stage owner's production path.
    assert_eq!(
        registry.production_for("story", Some("operator-bot")),
        StageProduction::Producible(StageWork::Story)
    );
}

#[test]
fn assign_worker_persists_the_on_demand_instantiation() {
    let (dir, storage) = open();
    let studio = open_studio(&storage);
    let film = create(&studio, "Orbital Tide");
    let id = film.summary.id.clone();
    let lighting = stage_id(&studio.pipeline(&id).unwrap(), "lighting");

    studio
        .assign_worker(&id, &lighting, "sub-lighting", "Lighting Agent")
        .unwrap();
    let pipeline = studio.pipeline(&id).unwrap();
    let stage = pipeline.iter().find(|stage| stage.id == lighting).unwrap();
    assert_eq!(stage.agent_id.as_deref(), Some("sub-lighting"));
    assert_eq!(stage.agent_name.as_deref(), Some("Lighting Agent"));

    // A fresh service reads the persisted instantiation.
    let reopened = open_studio(&storage);
    let stage = reopened
        .pipeline(&id)
        .unwrap()
        .into_iter()
        .find(|stage| stage.id == lighting)
        .unwrap();
    assert_eq!(stage.agent_name.as_deref(), Some("Lighting Agent"));
    drop(storage);
    drop(dir);
}

#[test]
fn unknown_films_and_stages_fail_closed() {
    let (dir, storage) = open();
    let studio = open_studio(&storage);
    let film = create(&studio, "Orbital Tide");
    let id = film.summary.id.clone();

    assert!(matches!(
        studio.project("film-nope"),
        Err(FilmError::NotFound(_))
    ));
    assert!(matches!(
        studio.pipeline("film-nope"),
        Err(FilmError::NotFound(_))
    ));
    assert!(matches!(
        studio.review("film-nope"),
        Err(FilmError::NotFound(_))
    ));

    let missing_stage =
        studio.update_pipeline(&id, op(json!({"kind": "retry", "stageId": "stage-nope"})));
    assert!(matches!(
        missing_stage,
        Err(FilmError::StageNotFound { .. })
    ));

    let blank_add = studio.update_pipeline(
        &id,
        op(json!({"kind": "add", "afterId": null, "stage": {"key": " ", "label": "x"}})),
    );
    assert!(matches!(blank_add, Err(FilmError::Invalid(_))));

    let bad_anchor = studio.update_pipeline(
        &id,
        op(json!({"kind": "add", "afterId": "stage-nope", "stage": {"key": "k", "label": "L"}})),
    );
    assert!(matches!(bad_anchor, Err(FilmError::Invalid(_))));

    let blank_note = studio.update_pipeline(
        &id,
        op(json!({"kind": "request_revision", "stageId": stage_id(&studio.pipeline(&id).unwrap(), "story"), "note": "  "})),
    );
    assert!(matches!(blank_note, Err(FilmError::Invalid(_))));

    let blank_title = studio.create_project(CreateFilmRequest {
        title: "   ".to_string(),
        episode: None,
        duration_target_sec: None,
        description: None,
    });
    assert!(matches!(blank_title, Err(FilmError::Invalid(_))));
    drop(storage);
    drop(dir);
}

#[test]
fn a_render_is_a_durable_job_a_take_and_a_stage_artifact() {
    let (dir, storage) = open();
    let studio = open_studio_with_engine(&storage, available_engine());
    let film = create(&studio, "Orbital Tide");
    let id = film.summary.id.clone();
    seed_shot(&storage, &id, "shot-001", 2.0, 24, "4096x2160");

    // The spec is derived from the persisted shot row, not from the request.
    let spec = studio.render_spec(&id, "shot-001").unwrap();
    assert_eq!(spec.frame_start, 1);
    assert_eq!(spec.frame_end, 48);
    assert_eq!(spec.fps, 24);
    assert_eq!((spec.width, spec.height), (4096, 2160));
    assert_eq!(spec.revision, 1);

    // Enqueue persists before any dispatch.
    let job = studio.enqueue_render(&spec, Some("iop_k1")).unwrap();
    let queued = studio.shooting(&id).unwrap();
    assert_eq!(queued.engine_status, "available");
    assert_eq!(queued.render_queue.len(), 1);
    assert_eq!(queued.render_queue[0].state, "queued");
    assert_eq!(queued.render_queue[0].label, "Fixture shot");
    assert!(queued.takes.is_empty());

    // Completion writes take + artifact + shot bookkeeping in one transaction.
    let view = studio
        .complete_render(
            &job,
            1,
            RenderOutcome {
                frames: 48,
                location: "C:/renders/shot-001".to_string(),
                size_bytes: Some(4096),
                note: Some("rendered 48 frames".to_string()),
            },
        )
        .unwrap();
    assert_eq!(view.render_queue[0].state, "done");
    assert_eq!(view.render_queue[0].progress_pct, 100);
    assert_eq!(view.takes.len(), 1);
    assert_eq!(view.takes[0].take, 1);
    assert!(view.takes[0].ok);

    let artifacts = studio.artifacts(&id, None).unwrap();
    assert_eq!(artifacts.len(), 1);
    assert_eq!(artifacts[0].kind, "render");
    assert_eq!(artifacts[0].location, "C:/renders/shot-001");
    assert_eq!(artifacts[0].version, 1);

    let shots = studio.shots(&id, None).unwrap();
    assert_eq!(shots[0].take_count, 1);
    assert_eq!(shots[0].status, "rendered");
    assert_eq!(shots[0].render_url.as_deref(), Some("C:/renders/shot-001"));

    // Durable: a fresh studio on the same storage reads the same state, and the
    // next render becomes take 2.
    let reopened = open_studio_with_engine(&storage, available_engine());
    let reread = reopened.shooting(&id).unwrap();
    assert_eq!(reread.takes.len(), 1);
    let second = reopened.render_spec(&id, "shot-001").unwrap();
    assert_eq!(second.revision, 2);
    let second_job = reopened.enqueue_render(&second, Some("iop_k2")).unwrap();
    let view = reopened
        .complete_render(
            &second_job,
            2,
            RenderOutcome {
                frames: 48,
                location: "C:/renders/shot-001-rev2".to_string(),
                size_bytes: None,
                note: None,
            },
        )
        .unwrap();
    assert_eq!(view.takes.len(), 2);
    assert_eq!(view.takes[1].take, 2);
    drop(storage);
    drop(dir);
}

#[test]
fn a_failed_render_leaves_a_failed_job_and_no_take() {
    let (dir, storage) = open();
    let studio = open_studio_with_engine(&storage, available_engine());
    let film = create(&studio, "Orbital Tide");
    let id = film.summary.id.clone();
    seed_shot(&storage, &id, "shot-001", 1.0, 24, "1920x1080");

    let spec = studio.render_spec(&id, "shot-001").unwrap();
    let job = studio.enqueue_render(&spec, None).unwrap();
    studio
        .fail_render(&job, "plugin refused: no editor")
        .unwrap();

    let view = studio.shooting(&id).unwrap();
    assert_eq!(view.render_queue.len(), 1);
    assert_eq!(view.render_queue[0].state, "failed");
    assert!(view.takes.is_empty());
    assert!(studio.artifacts(&id, None).unwrap().is_empty());
    // The shot keeps its pre-render state: a failure produced no take.
    assert_eq!(studio.shots(&id, None).unwrap()[0].status, "planned");
    drop(storage);
    drop(dir);
}

#[test]
fn render_specs_fail_closed_for_unknown_shots_and_foreign_films() {
    let (dir, storage) = open();
    let studio = open_studio_with_engine(&storage, available_engine());
    let film = create(&studio, "Orbital Tide");
    let id = film.summary.id.clone();

    assert!(matches!(
        studio.render_spec(&id, "shot-nope"),
        Err(FilmError::NotFound(_))
    ));
    assert!(matches!(
        studio.render_spec("film-nope", "shot-001"),
        Err(FilmError::NotFound(_))
    ));
    drop(storage);
    drop(dir);
}
