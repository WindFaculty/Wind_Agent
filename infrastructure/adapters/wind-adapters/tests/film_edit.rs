//! Edit-stage lanes and durable state (desktop/12-film-davinci).
//!
//! Lane selection and the full submission path run against a fixture
//! [`EditBackend`], so no test ever spawns `fuscript`, opens a socket or looks
//! at a real Resolve install. The one real end-to-end lane exercised here is
//! the EDL handoff: it writes and re-reads an actual file.

use std::sync::{Arc, Mutex};

use wind_adapters::film::{
    build_edit_submission, CreateFilmRequest, EditBackend, EditLane, EditOutcome, EditProbe,
    EditRepository, FilmError, FilmRepository, FilmStudio, ResolveBackend, SceneRow, ShotRow,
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
            OwnerInfo::new("film-edit-tests"),
        )
        .unwrap(),
    );
    (dir, storage)
}

fn now() -> Timestamp {
    Timestamp::parse("2026-01-01T00:00:00Z").unwrap()
}

/// A deterministic lane runner. It records the lanes it was asked to run, so
/// selection and fallback are asserted from evidence, not from the job row
/// alone.
struct FixtureEdit {
    probe: EditProbe,
    fail: Vec<EditLane>,
    runs: Mutex<Vec<EditLane>>,
}

impl FixtureEdit {
    fn available(lane: EditLane) -> Self {
        Self {
            probe: EditProbe {
                status: "available",
                message: Some(format!("fixture: {} lane is live", lane.as_str())),
                lane: Some(lane),
            },
            fail: Vec::new(),
            runs: Mutex::new(Vec::new()),
        }
    }

    fn unavailable() -> Self {
        Self {
            probe: EditProbe {
                status: "unavailable",
                message: Some("fixture: no DaVinci Resolve installation found".to_string()),
                lane: None,
            },
            fail: Vec::new(),
            runs: Mutex::new(Vec::new()),
        }
    }

    fn failing(self, lane: EditLane) -> Self {
        let mut fail = self.fail;
        fail.push(lane);
        Self { fail, ..self }
    }

    fn runs(&self) -> Vec<EditLane> {
        self.runs.lock().unwrap().clone()
    }
}

impl EditBackend for FixtureEdit {
    fn probe(&self) -> EditProbe {
        self.probe.clone()
    }

    fn run(
        &self,
        lane: EditLane,
        submission: &wind_adapters::film::EditSubmission,
    ) -> Result<EditOutcome, FilmError> {
        self.runs.lock().unwrap().push(lane);
        if self.fail.contains(&lane) {
            return Err(FilmError::Edit(format!(
                "fixture lane {} refused",
                lane.as_str()
            )));
        }
        Ok(EditOutcome {
            output_location: Some(format!("fixture://{}/{}", lane.as_str(), submission.job_id)),
            message: Some(format!(
                "fixture {} ran {} clips",
                lane.as_str(),
                submission.clips.len()
            )),
        })
    }
}

fn create(studio: &FilmStudio, title: &str) -> String {
    studio
        .create_project(CreateFilmRequest {
            title: title.to_string(),
            episode: Some("S1E1".to_string()),
            duration_target_sec: Some(1200),
            description: None,
        })
        .unwrap()
        .summary
        .id
}

fn scene(scene_id: &str, position: u32) -> SceneRow {
    SceneRow {
        scene_id: scene_id.to_string(),
        film_id: "film-test".to_string(),
        position,
        slug: scene_id.to_string(),
        title: scene_id.to_string(),
        description: String::new(),
        location: String::new(),
        time_of_day: String::new(),
        status: "shooting".to_string(),
        asset_ids_json: "[]".to_string(),
        thumbnail_url: None,
        created_at: now(),
        updated_at: now(),
    }
}

fn shot(
    shot_id: &str,
    scene_id: &str,
    position: u32,
    duration_sec: f64,
    render_url: Option<&str>,
) -> ShotRow {
    ShotRow {
        shot_id: shot_id.to_string(),
        film_id: "film-test".to_string(),
        scene_id: scene_id.to_string(),
        position,
        label: format!("{shot_id} label"),
        description: String::new(),
        camera_move: "static".to_string(),
        lens_mm: 35,
        frame_rate: 24,
        resolution: "4096x2160".to_string(),
        angle: "eye level".to_string(),
        duration_sec,
        take_count: 1,
        selected_take: Some(1),
        status: "rendered".to_string(),
        render_url: render_url.map(str::to_string),
        preview_url: None,
        character_ids_json: "[]".to_string(),
        environment_asset_id: None,
        lighting_preset: None,
        created_at: now(),
        updated_at: now(),
    }
}

/// Seed a two-scene cut directly, out of insertion order, with one shot that
/// has no render.
fn seed_cut(storage: &Arc<Storage>, film_id: &str) {
    let repo = FilmRepository;
    let film = film_id.to_string();
    storage
        .commit(move |tx| {
            repo.insert_scene(
                tx,
                &SceneRow {
                    film_id: film.clone(),
                    ..scene("scene-2", 2)
                },
            )?;
            repo.insert_scene(
                tx,
                &SceneRow {
                    film_id: film.clone(),
                    ..scene("scene-1", 1)
                },
            )?;
            repo.insert_shot(
                tx,
                &ShotRow {
                    film_id: film.clone(),
                    ..shot("shot-b", "scene-2", 1, 5.0, Some(r"D:\renders\b.mp4"))
                },
            )?;
            repo.insert_shot(
                tx,
                &ShotRow {
                    film_id: film.clone(),
                    ..shot("shot-c", "scene-1", 3, 2.0, None)
                },
            )?;
            repo.insert_shot(
                tx,
                &ShotRow {
                    film_id: film.clone(),
                    ..shot("shot-a", "scene-1", 1, 6.5, Some(r"D:\renders\a.mov"))
                },
            )?;
            Ok(())
        })
        .unwrap();
}

fn studio(storage: &Arc<Storage>, backend: Arc<FixtureEdit>) -> FilmStudio {
    FilmStudio::new(Arc::clone(storage), Arc::new(FakeClock::new(now()))).with_edit_backend(backend)
}

fn jobs(storage: &Arc<Storage>, film_id: &str) -> Vec<wind_adapters::film::EditJobRow> {
    let id = film_id.to_string();
    storage
        .read(move |conn| EditRepository.list_jobs(conn, &id))
        .unwrap()
}

#[test]
fn migration_creates_the_edit_tables() {
    let (dir, storage) = open();
    let count: i64 = storage
        .read(|conn| {
            let count: i64 = conn
                .raw()
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN (
                       'film_edit_jobs', 'film_edit_transitions', 'film_edit_subtitles',
                       'film_edit_color')",
                    [],
                    |row| row.get(0),
                )
                .map_err(wind_platform::database::StorageError::from)?;
            Ok(count)
        })
        .unwrap();
    assert_eq!(count, 4, "0019 must create the four edit tables");
    assert!(migration::migration(19).is_some(), "0019 must be embedded");
    assert_eq!(storage.schema_version(), migration::latest_version());
    drop(storage);
    drop(dir);
}

#[test]
fn the_cut_is_built_scene_then_shot_and_skips_unrendered_shots() {
    let scenes = vec![scene("scene-1", 1), scene("scene-2", 2)];
    let shots = vec![
        shot("shot-b", "scene-2", 1, 5.0, Some(r"D:\renders\b.mp4")),
        shot("shot-c", "scene-1", 3, 2.0, None),
        shot("shot-a", "scene-1", 1, 6.5, Some(r"D:\renders\a.mov")),
    ];
    let submission =
        build_edit_submission("film-1", "Orbital Tide", "edit-1", &scenes, &shots).unwrap();
    let ids: Vec<&str> = submission
        .clips
        .iter()
        .map(|clip| clip.clip_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["shot-a", "shot-b"],
        "scene order, then shot position; no render = skipped"
    );
    assert_eq!(submission.clips[0].duration_frames, 156, "6.5s at 24fps");
    assert_eq!(submission.clips[1].duration_frames, 120);
    assert_eq!(submission.clips[1].start_sec, 6.5);
    assert_eq!(submission.duration_frames(), 276);
    assert_eq!(submission.frame_rate, 24.0);
    assert_eq!(submission.resolution, (4096, 2160));
    assert_eq!(submission.timeline.len(), 1);
    assert_eq!(submission.timeline[0].clips.len(), 2);
    assert_eq!(
        submission.timeline[0].clips[0].shot_id.as_deref(),
        Some("shot-a")
    );
}

#[test]
fn a_submission_persists_and_film_edit_get_serves_it() {
    let (dir, storage) = open();
    let first = studio(
        &storage,
        Arc::new(FixtureEdit::available(EditLane::Handoff)),
    );
    let film_id = create(&first, "Orbital Tide");
    seed_cut(&storage, &film_id);

    let view = first.submit(&film_id).unwrap();
    assert_eq!(view.tool_status, "available");
    assert_eq!(view.timeline.len(), 1);
    assert_eq!(view.timeline[0].clips.len(), 2);
    let job = view
        .render_job
        .as_ref()
        .expect("a submitted job is a render job");
    assert_eq!(job.state, "done");
    assert_eq!(job.progress_pct, 100);
    assert!(job
        .output_location
        .as_deref()
        .unwrap_or_default()
        .starts_with("fixture://handoff/"));

    // A fresh service on the same database reads the same durable state.
    let reopened = studio(
        &storage,
        Arc::new(FixtureEdit::available(EditLane::Handoff)),
    );
    let persisted = reopened.edit(&film_id).unwrap();
    assert_eq!(persisted.timeline, view.timeline);
    assert_eq!(persisted.render_job, view.render_job);
    assert_eq!(persisted.color_status, "not_started");

    let rows = jobs(&storage, &film_id);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].lane, "handoff");
    assert_eq!(rows[0].state, "done");
    assert!(rows[0]
        .message
        .as_deref()
        .unwrap_or_default()
        .contains("2 clips"));
    drop(storage);
    drop(dir);
}

#[test]
fn scripting_is_preferred_and_recorded() {
    let (dir, storage) = open();
    let backend = Arc::new(FixtureEdit::available(EditLane::Scripting));
    let studio = studio(&storage, Arc::clone(&backend));
    let film_id = create(&studio, "Orbital Tide");
    seed_cut(&storage, &film_id);

    let view = studio.submit(&film_id).unwrap();
    assert!(view
        .render_job
        .unwrap()
        .output_location
        .unwrap()
        .starts_with("fixture://scripting/"));
    assert_eq!(jobs(&storage, &film_id)[0].lane, "scripting");
    assert_eq!(
        backend.runs(),
        vec![EditLane::Scripting],
        "the preferred lane runs exactly once"
    );
    drop(storage);
    drop(dir);
}

#[test]
fn a_gated_edition_uses_the_in_app_bridge() {
    let (dir, storage) = open();
    let studio = studio(&storage, Arc::new(FixtureEdit::available(EditLane::InApp)));
    let film_id = create(&studio, "Orbital Tide");
    seed_cut(&storage, &film_id);

    studio.submit(&film_id).unwrap();
    let rows = jobs(&storage, &film_id);
    assert_eq!(rows[0].lane, "inapp");
    assert_eq!(rows[0].state, "done");
    drop(storage);
    drop(dir);
}

#[test]
fn a_failed_preferred_lane_falls_back_to_the_handoff() {
    let (dir, storage) = open();
    let backend =
        Arc::new(FixtureEdit::available(EditLane::Scripting).failing(EditLane::Scripting));
    let studio = studio(&storage, Arc::clone(&backend));
    let film_id = create(&studio, "Orbital Tide");
    seed_cut(&storage, &film_id);

    let view = studio.submit(&film_id).unwrap();
    assert!(view
        .render_job
        .unwrap()
        .output_location
        .unwrap()
        .starts_with("fixture://handoff/"));
    let rows = jobs(&storage, &film_id);
    assert_eq!(
        rows[0].lane, "handoff",
        "the lane that actually delivered is recorded"
    );
    assert_eq!(rows[0].state, "done");
    assert_eq!(
        backend.runs(),
        vec![EditLane::Scripting, EditLane::Handoff],
        "a failed preferred lane falls back to the ungated handoff"
    );
    drop(storage);
    drop(dir);
}

#[test]
fn no_usable_lane_refuses_without_writing_a_job() {
    let (dir, storage) = open();
    let studio = studio(&storage, Arc::new(FixtureEdit::unavailable()));
    let film_id = create(&studio, "Orbital Tide");
    seed_cut(&storage, &film_id);

    let view = studio.edit(&film_id).unwrap();
    assert_eq!(view.tool_status, "unavailable");
    assert!(view.timeline.is_empty());
    let message = view.tool_message.unwrap_or_default();
    assert!(
        message.contains("no DaVinci Resolve installation"),
        "{message}"
    );

    let error = studio.submit(&film_id).unwrap_err();
    match error {
        FilmError::Unavailable(message) => {
            assert!(
                message.contains("no DaVinci Resolve installation"),
                "{message}"
            )
        }
        other => panic!("expected a typed unavailable failure, got {other:?}"),
    }
    assert!(
        jobs(&storage, &film_id).is_empty(),
        "no job is written without a lane"
    );
    drop(storage);
    drop(dir);
}

#[test]
fn a_cut_with_no_rendered_shots_is_refused() {
    let (dir, storage) = open();
    let studio = studio(
        &storage,
        Arc::new(FixtureEdit::available(EditLane::Handoff)),
    );
    let film_id = create(&studio, "Orbital Tide");

    let error = studio.submit(&film_id).unwrap_err();
    match error {
        FilmError::Invalid(message) => assert!(message.contains("rendered takes"), "{message}"),
        other => panic!("expected an invalid submission, got {other:?}"),
    }
    assert!(
        jobs(&storage, &film_id).is_empty(),
        "a refused cut writes no job"
    );
    drop(storage);
    drop(dir);
}

#[test]
fn transitions_subtitles_and_color_are_served_from_durable_rows() {
    let (dir, storage) = open();
    let studio = studio(
        &storage,
        Arc::new(FixtureEdit::available(EditLane::Handoff)),
    );
    let film_id = create(&studio, "Orbital Tide");
    let id = film_id.clone();
    storage
        .commit(move |tx| {
            tx.raw()
                .execute(
                    "INSERT INTO film_edit_transitions(transition_id, film_id, label, at_sec)
                     VALUES ('tr-1', ?1, 'Cross dissolve', 6.5)",
                    rusqlite::params![id],
                )
                .map_err(wind_platform::database::StorageError::from)?;
            tx.raw()
                .execute(
                    "INSERT INTO film_edit_subtitles(track_id, film_id, language, lines, done)
                     VALUES ('sub-en', ?1, 'EN', 42, 0)",
                    rusqlite::params![id],
                )
                .map_err(wind_platform::database::StorageError::from)?;
            tx.raw()
                .execute(
                    "INSERT INTO film_edit_color(film_id, status, updated_at)
                     VALUES (?1, 'in_progress', '2026-01-01T00:00:00Z')",
                    rusqlite::params![id],
                )
                .map_err(wind_platform::database::StorageError::from)?;
            Ok(())
        })
        .unwrap();

    let view = studio.edit(&film_id).unwrap();
    assert_eq!(view.color_status, "in_progress");
    assert_eq!(view.transitions.len(), 1);
    assert_eq!(view.transitions[0].label, "Cross dissolve");
    assert_eq!(view.transitions[0].at_sec, 6.5);
    assert_eq!(view.subtitles.len(), 1);
    assert_eq!(view.subtitles[0].language, "EN");
    assert_eq!(view.subtitles[0].lines, 42);
    assert!(!view.subtitles[0].done);
    drop(storage);
    drop(dir);
}

#[test]
fn the_handoff_lane_writes_a_verified_edl_file() {
    let dir = tempfile::tempdir().unwrap();
    let scenes = vec![scene("scene-1", 1)];
    let shots = vec![shot("shot-a", "scene-1", 1, 6.5, Some(r"D:\renders\a.mov"))];
    let submission =
        build_edit_submission("film-1", "Orbital Tide", "edit-1", &scenes, &shots).unwrap();

    let backend = ResolveBackend::new(dir.path());
    let outcome = backend.run(EditLane::Handoff, &submission).unwrap();
    let path = outcome.output_location.expect("handoff records its file");
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(raw.starts_with("TITLE: Orbital Tide cut "), "{raw}");
    assert!(raw.contains("001  A        V     C"), "{raw}");
    assert!(raw.contains("00:00:06:12"), "{raw}");
}
