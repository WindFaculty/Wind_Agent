//! Film Studio control-plane integration: `film_*` methods over the real wire
//! path (request encode → server decode → `RuntimeControl` → `FilmStudio` →
//! response encode → client decode), with real SQLite storage.
//! desktop/03-film-core.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tempfile::TempDir;
use wind_adapters::film::{
    EditBackend, EditLane, EditOutcome, EditProbe, EditSubmission, FilmError,
};
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{Clock, IdSource, PrincipalId};
use wind_runtime::control::{
    Backoff, ControlClient, ControlServer, LoopbackTransport, RuntimeControl,
};
use wind_runtime::{LoggingMode, RuntimeOptions, WindRuntime};

type TestClient = ControlClient<LoopbackTransport<RuntimeControl>>;

/// A deterministic Edit backend for the wire tests: the real probe reads the
/// machine (Resolve install, edition gate), which no CI machine guarantees.
struct NoResolveEdit;

impl EditBackend for NoResolveEdit {
    fn probe(&self) -> EditProbe {
        EditProbe {
            status: "unavailable",
            message: Some("fixture: no DaVinci Resolve installation found".to_string()),
            lane: None,
        }
    }

    fn run(&self, _lane: EditLane, _submission: &EditSubmission) -> Result<EditOutcome, FilmError> {
        Err(FilmError::Unavailable("fixture: no lane".to_string()))
    }
}

/// An available handoff lane, so the submit dispatch is exercised end to end
/// (the timeline itself is empty on a fresh film, which is the honest refusal).
struct HandoffEdit;

impl EditBackend for HandoffEdit {
    fn probe(&self) -> EditProbe {
        EditProbe {
            status: "available",
            message: Some("fixture: handoff lane is live".to_string()),
            lane: Some(EditLane::Handoff),
        }
    }

    fn run(&self, lane: EditLane, submission: &EditSubmission) -> Result<EditOutcome, FilmError> {
        Ok(EditOutcome {
            output_location: Some(format!("fixture://{}/{}", lane.as_str(), submission.job_id)),
            message: None,
        })
    }
}

struct Harness {
    workspace: TempDir,
}

impl Harness {
    fn new() -> Self {
        Self {
            workspace: tempfile::tempdir().unwrap(),
        }
    }

    fn client(&self) -> TestClient {
        self.client_with(Arc::new(NoResolveEdit))
    }

    fn client_with(&self, edit_backend: Arc<dyn EditBackend>) -> TestClient {
        let mut options = RuntimeOptions::new(self.workspace.path());
        options.env = Some(BTreeMap::new());
        options.principal_id = Some(PrincipalId::new("prn_film").unwrap());
        options.clock = Some(Arc::new(FakeClock::at_epoch()) as Arc<dyn Clock>);
        options.id_source = Some(Arc::new(DeterministicIds::new()) as Arc<dyn IdSource>);
        options.logging_mode = LoggingMode::External;
        let runtime = Arc::new(WindRuntime::open(options).expect("runtime opens"));
        let control = RuntimeControl::new(runtime, self.workspace.path().to_path_buf(), 12)
            .with_film_edit_backend(edit_backend);
        ControlClient::new(LoopbackTransport::new(Arc::new(ControlServer::new(control))))
            .with_backoff(Backoff {
                base: Duration::ZERO,
                max: Duration::ZERO,
                max_attempts: 2,
            })
    }

    fn create(&self, client: &mut TestClient) -> String {
        let film = client
            .film_project_create(
                "Orbital Tide — Episode 1",
                Some("S1E1"),
                Some(1200),
                Some("a salvage crew finds a door"),
                "FILM-CREATE-1",
            )
            .unwrap();
        film["id"].as_str().expect("film id").to_string()
    }
}

#[test]
fn create_list_get_and_pipeline_round_trip_over_the_control_plane() {
    let harness = Harness::new();
    let mut client = harness.client();
    let id = harness.create(&mut client);

    let film = client.film_project_get(&id).unwrap();
    assert_eq!(film["id"], id);
    assert_eq!(film["title"], "Orbital Tide — Episode 1");
    assert_eq!(film["episode"], "S1E1");
    assert_eq!(film["durationTargetSec"], 1200);
    assert_eq!(film["stageCount"], 14);
    assert_eq!(film["doneStageCount"], 0);
    assert_eq!(film["currentStage"], "idea");
    assert_eq!(film["progressPct"], 0);
    assert_eq!(film["createdAt"], film["updatedAt"]);
    assert!(film["posterUrl"].is_null());
    assert!(film["directorAgent"].is_null());

    let listed = client.film_projects_list().unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["id"], id);

    let pipeline = client.film_pipeline_get(&id).unwrap();
    let stages = pipeline.as_array().unwrap();
    assert_eq!(stages.len(), 14);
    assert_eq!(stages[0]["key"], "idea");
    assert_eq!(stages[13]["key"], "final");
    assert_eq!(stages[1]["dependencies"][0], "idea");
    assert_eq!(stages[0]["state"], "PENDING");
    assert_eq!(stages[0]["review"]["status"], "none");
    assert!(stages[0]["inputs"].as_array().unwrap().is_empty());
    let story_id = stages[1]["id"].as_str().unwrap().to_string();

    // Every pipeline operation kind goes over the wire.
    let assigned = client
        .film_pipeline_update(
            &id,
            &json!({"kind": "assign", "stageId": story_id, "agentId": "sub-writer"}),
            "FILM-OP-1",
        )
        .unwrap();
    assert_eq!(assigned[1]["agentId"], "sub-writer");
    assert_eq!(assigned[1]["agentName"], "sub-writer");

    let retried = client
        .film_pipeline_update(
            &id,
            &json!({"kind": "retry", "stageId": story_id}),
            "FILM-OP-2",
        )
        .unwrap();
    assert_eq!(retried[1]["retryCount"], 1);
    assert_eq!(retried[1]["state"], "RUNNING");

    let revised = client
        .film_pipeline_update(
            &id,
            &json!({"kind": "request_revision", "stageId": story_id, "note": "keep the key in frame"}),
            "FILM-OP-3",
        )
        .unwrap();
    assert_eq!(revised[1]["review"]["status"], "revision_requested");

    let added = client
        .film_pipeline_update(
            &id,
            &json!({"kind": "add", "afterId": null, "stage": {"key": "cold_open", "label": "Cold open"}}),
            "FILM-OP-4",
        )
        .unwrap();
    assert_eq!(added[0]["key"], "cold_open");

    let reordered = client
        .film_pipeline_update(
            &id,
            &json!({"kind": "reorder", "stageId": story_id, "afterId": null}),
            "FILM-OP-5",
        )
        .unwrap();
    assert_eq!(reordered[0]["id"], story_id);

    let removed = client
        .film_pipeline_update(
            &id,
            &json!({"kind": "remove", "stageId": added[0]["id"]}),
            "FILM-OP-6",
        )
        .unwrap();
    assert_eq!(removed.as_array().unwrap().len(), 14);

    // Read back through a fresh request: the mutations persisted.
    let pipeline = client.film_pipeline_get(&id).unwrap();
    assert_eq!(pipeline[0]["id"], story_id);
    assert_eq!(pipeline[0]["review"]["status"], "revision_requested");

    // story/document save + honest production surfaces
    let doc = json!({
        "logline": "A salvage crew wakes a tide gate.",
        "synopsis": "",
        "themes": ["Trust"],
        "beats": [{"id": "beat-1", "at": 1, "title": "Cold open", "text": "The drone drifts.",
                   "state": "draft"}],
        "updatedAt": 0
    });
    let saved = client.film_story_save(&id, &doc, "FILM-STORY-1").unwrap();
    assert!(saved["updatedAt"].as_i64().unwrap() > 0);
    assert_eq!(client.film_story_get(&id).unwrap(), saved);
    assert!(client.film_script_get(&id).unwrap()["scenes"]
        .as_array()
        .unwrap()
        .is_empty());

    let shooting = client.film_shooting_get(&id).unwrap();
    assert_eq!(shooting["renderEngine"], "unreal");
    assert_eq!(shooting["engineStatus"], "unavailable");
    assert!(shooting["renderQueue"].as_array().unwrap().is_empty());
    let message = shooting["engineMessage"].as_str().unwrap_or_default();
    assert!(message.contains("desktop/11-film-unreal"), "{message}");

    let edit = client.film_edit_get(&id).unwrap();
    assert_eq!(edit["tool"], "davinci");
    assert_eq!(edit["toolStatus"], "unavailable");
    assert!(edit["timeline"].as_array().unwrap().is_empty());
    assert!(edit["renderJob"].is_null());
    assert!(edit["toolMessage"]
        .as_str()
        .unwrap_or_default()
        .contains("no DaVinci Resolve installation"));

    let review = client.film_review_get(&id).unwrap();
    assert_eq!(review["status"], "changes_requested");
    assert_eq!(review["items"][0]["stageKey"], "story");

    // Scenes/shots/characters/artifacts are real (empty) reads.
    assert!(client.film_scenes_list(&id).unwrap().as_array().unwrap().is_empty());
    assert!(client
        .film_shots_list(&id, Some("scene-001"))
        .unwrap()
        .as_array()
        .unwrap()
        .is_empty());
    assert!(client.film_characters_list(&id).unwrap().as_array().unwrap().is_empty());
    assert!(client.film_storyboard_list(&id).unwrap().as_array().unwrap().is_empty());
    assert!(client.film_artifacts_list(&id, None).unwrap().as_array().unwrap().is_empty());
}

#[test]
fn create_replays_idempotently_and_a_changed_payload_conflicts() {
    let harness = Harness::new();
    let mut client = harness.client();
    let first = harness.create(&mut client);
    let second = client
        .film_project_create("Orbital Tide — Episode 1", Some("S1E1"), Some(1200), Some("a salvage crew finds a door"), "FILM-CREATE-1")
        .unwrap();
    assert_eq!(second["id"], first, "same key + same payload replays");

    let conflict = client
        .film_project_create("Another film", None, None, None, "FILM-CREATE-1")
        .unwrap_err();
    assert!(
        format!("{conflict}").contains("idempotency"),
        "{conflict}"
    );
    assert_eq!(client.film_projects_list().unwrap().as_array().unwrap().len(), 1);
}

#[test]
fn malformed_film_requests_fail_closed() {
    let harness = Harness::new();
    let mut client = harness.client();
    let id = harness.create(&mut client);

    let missing = client.film_project_get("film-nope").unwrap_err();
    assert!(format!("{missing}").contains("not found"), "{missing}");

    let missing_stage = client
        .film_pipeline_update(
            &id,
            &json!({"kind": "retry", "stageId": "stage-nope"}),
            "FILM-BAD-1",
        )
        .unwrap_err();
    assert!(format!("{missing_stage}").contains("not found"), "{missing_stage}");

    let bad_operation = client
        .film_pipeline_update(&id, &json!({"kind": "explode"}), "FILM-BAD-2")
        .unwrap_err();
    assert!(
        format!("{bad_operation}").contains("valid pipeline operation"),
        "{bad_operation}"
    );

    let blank_add = client
        .film_pipeline_update(
            &id,
            &json!({"kind": "add", "afterId": null, "stage": {"key": " ", "label": " "}}),
            "FILM-BAD-3",
        )
        .unwrap_err();
    assert!(format!("{blank_add}").contains("non-empty"), "{blank_add}");

    let blank_title = client
        .film_project_create("   ", None, None, None, "FILM-BAD-4")
        .unwrap_err();
    assert!(format!("{blank_title}").contains("title"), "{blank_title}");
}


#[test]
fn film_edit_submit_is_mutating_and_refuses_without_a_lane() {
    let harness = Harness::new();
    let mut client = harness.client();
    let id = harness.create(&mut client);

    // The fixture probe measured no lane: a typed unavailable failure, and no
    // job is written.
    let failure = client.film_edit_submit(&id, "FILM-EDIT-1").unwrap_err();
    assert!(
        format!("{failure}").contains("no DaVinci Resolve installation"),
        "{failure}"
    );

    // An unknown film stays NotFound, not Unavailable.
    let missing = client
        .film_edit_submit("film-nope", "FILM-EDIT-2")
        .unwrap_err();
    assert!(format!("{missing}").contains("not found"), "{missing}");
}

#[test]
fn an_available_lane_refuses_a_cut_with_no_rendered_takes() {
    let harness = Harness::new();
    let mut client = harness.client_with(Arc::new(HandoffEdit));
    let id = harness.create(&mut client);

    // The command is registered and dispatchable; the film has no shots with
    // media, so the submission is refused before any lane runs.
    let failure = client.film_edit_submit(&id, "FILM-EDIT-1").unwrap_err();
    assert!(format!("{failure}").contains("rendered takes"), "{failure}");
}