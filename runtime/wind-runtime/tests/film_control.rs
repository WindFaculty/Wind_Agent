//! Film Studio control-plane integration: `film_*` methods over the real wire
//! path (request encode → server decode → `RuntimeControl` → `FilmStudio` →
//! response encode → client decode), with real SQLite storage.
//!
//! desktop/03-film-core owns the core surface; desktop/11-film-unreal adds the
//! Shooting render path. The engine probe is always a fixture here: a test must
//! not depend on whether the machine has Unreal installed, and the real plugin
//! e2e is skipped when its binary has not been built.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tempfile::TempDir;
use wind_adapters::film::{
    EditBackend, EditLane, EditOutcome, EditProbe, EditSubmission, FilmError, RenderEngineProbe,
    RenderEngineStatus,
};
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{Clock, IdSource, PrincipalId};
use wind_runtime::control::{
    Backoff, ControlClient, ControlServer, LoopbackTransport, RuntimeControl,
};
use wind_runtime::{
    AgentSettings, CostRoutingSettings, GatewaySettings, IntegrationsConfig, LoggingMode,
    PluginConfig, ProviderConfig, ProviderInstanceSettings, RuntimeOptions, WindRuntime,
};

type TestClient = ControlClient<LoopbackTransport<RuntimeControl>>;

/// A probe the test controls, so no assertion depends on the host machine.
struct FixedEngine(RenderEngineStatus);

impl RenderEngineProbe for FixedEngine {
    fn probe(&self) -> RenderEngineStatus {
        self.0.clone()
    }
}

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

fn unwired_engine() -> RenderEngineStatus {
    RenderEngineStatus::unavailable(
        "Unreal render engine is not wired in this composition: desktop/11-film-unreal \
         owns the shooting backend (test fixture).",
    )
}

fn fixture_engine() -> RenderEngineStatus {
    RenderEngineStatus::available("unreal 5.8.2 (fixture)", "C:/pilot/Film.uproject")
}

struct Harness {
    workspace: TempDir,
}

/// The deterministic provider the Director runs stage turns against
/// (desktop/08-film-director); without it a `retry` could not re-run a stage.
fn scripted_config() -> ProviderConfig {
    let model = "scripted/main";
    ProviderConfig {
        config_version: 1,
        default_instance: Some("scripted-main".to_string()),
        instances: vec![ProviderInstanceSettings {
            id: "scripted-main".to_string(),
            provider: "scripted".to_string(),
            protocol: "scripted".to_string(),
            endpoint: None,
            credential_ref: None,
            model: model.to_string(),
            scenario: Some("text-basic".to_string()),
            fallback_models: Vec::new(),
            connect_timeout_ms: None,
            first_token_timeout_ms: None,
            idle_timeout_ms: None,
            overall_timeout_ms: None,
            max_output_tokens: None,
        }],
        gateway: GatewaySettings {
            max_concurrent_requests: 2,
            max_request_duration_ms: 5_000,
            retry_max_attempts: 1,
            retry_base_backoff_ms: 1,
            retry_max_backoff_ms: 2,
            fallback_enabled: false,
            buffer_events: 16,
            acquire_timeout_ms: 500,
            ..GatewaySettings::default()
        },
        agent: AgentSettings {
            model: Some(model.to_string()),
            reserved_output_tokens: 256,
            safety_reserve_tokens: 64,
            context_strategy: "reject".to_string(),
            model_route: "router".to_string(),
            product_instruction: None,
            workspace_instruction: None,
        },
        cost: CostRoutingSettings::default(),
        loaded_files: Vec::new(),
    }
}

impl Harness {
    fn new() -> Self {
        Self {
            workspace: tempfile::tempdir().unwrap(),
        }
    }

    fn client(&self) -> TestClient {
        self.client_with(unwired_engine(), None).0
    }

    /// `integrations = Some(...)` pins the capability set; `engine` is the
    /// Shooting surface's probe answer.
    fn client_with(
        &self,
        engine: RenderEngineStatus,
        integrations: Option<IntegrationsConfig>,
    ) -> (TestClient, Arc<WindRuntime>) {
        self.client_with_edit_backend(engine, integrations, Arc::new(NoResolveEdit))
    }

    fn client_with_edit_backend(
        &self,
        engine: RenderEngineStatus,
        integrations: Option<IntegrationsConfig>,
        edit_backend: Arc<dyn EditBackend>,
    ) -> (TestClient, Arc<WindRuntime>) {
        let mut options = RuntimeOptions::new(self.workspace.path());
        options.env = Some(BTreeMap::new());
        options.principal_id = Some(PrincipalId::new("prn_film").unwrap());
        options.clock = Some(Arc::new(FakeClock::at_epoch()) as Arc<dyn Clock>);
        options.id_source = Some(Arc::new(DeterministicIds::new()) as Arc<dyn IdSource>);
        options.logging_mode = LoggingMode::External;
        options.provider_config = Some(scripted_config());
        options.integrations = integrations;
        let runtime = Arc::new(WindRuntime::open(options).expect("runtime opens"));
        let control = RuntimeControl::new(
            Arc::clone(&runtime),
            self.workspace.path().to_path_buf(),
            12,
        )
        .with_render_engine(Arc::new(FixedEngine(engine)))
        .with_film_edit_backend(edit_backend);
        let client = ControlClient::new(LoopbackTransport::new(Arc::new(ControlServer::new(
            control,
        ))))
        .with_backoff(Backoff {
            base: Duration::ZERO,
            max: Duration::ZERO,
            max_attempts: 2,
        });
        (client, runtime)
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

    /// Seed one scene + shot directly in the runtime's SQLite (the V1 surface
    /// has no shot-create command yet). WAL lets a second connection write
    /// while the runtime owns the writer; foreign keys stay on.
    fn seed_shot(&self, film_id: &str, shot_id: &str, duration_sec: f64, fps: u32) {
        let paths =
            wind_platform::database::StoragePaths::from_workspace(self.workspace.path(), ".wind")
                .unwrap();
        let connection = rusqlite::Connection::open(paths.database_path()).unwrap();
        connection
            .pragma_update(None, "foreign_keys", "ON")
            .unwrap();
        connection
            .execute(
                "INSERT INTO scenes(scene_id, film_id, position, slug, title, description,
                                    location, time_of_day, status, asset_ids_json, thumbnail_url,
                                    created_at, updated_at)
                 VALUES (?1, ?2, 1, 'set', 'Set', '', 'INT. STAGE', 'NIGHT', 'ready', '[]', NULL,
                         '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                rusqlite::params![format!("scene-{shot_id}"), film_id],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO shots(shot_id, film_id, scene_id, position, label, description,
                                   camera_move, lens_mm, frame_rate, resolution, angle, duration_sec,
                                   take_count, selected_take, status, render_url, preview_url,
                                   character_ids_json, environment_asset_id, lighting_preset,
                                   created_at, updated_at)
                 VALUES (?1, ?2, ?3, 1, 'Fixture shot', '', 'dolly', 35, ?4, '4096x2160',
                         'eye level', ?5, 0, NULL, 'planned', NULL, NULL, '[]', NULL, NULL,
                         '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                rusqlite::params![
                    shot_id,
                    film_id,
                    format!("scene-{shot_id}"),
                    fps as i64,
                    duration_sec,
                ],
            )
            .unwrap();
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
    assert_eq!(
        assigned[1]["agentName"], "Writer",
        "the Director registry resolves the canon name"
    );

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
    assert!(edit["toolMessage"]
        .as_str()
        .unwrap_or_default()
        .contains("no DaVinci Resolve installation"));

    let review = client.film_review_get(&id).unwrap();
    assert_eq!(review["status"], "changes_requested");
    assert_eq!(review["items"][0]["stageKey"], "story");

    // Scenes/shots/characters/artifacts are real (empty) reads.
    assert!(client
        .film_scenes_list(&id)
        .unwrap()
        .as_array()
        .unwrap()
        .is_empty());
    assert!(client
        .film_shots_list(&id, Some("scene-001"))
        .unwrap()
        .as_array()
        .unwrap()
        .is_empty());
    assert!(client
        .film_characters_list(&id)
        .unwrap()
        .as_array()
        .unwrap()
        .is_empty());
    assert!(client
        .film_storyboard_list(&id)
        .unwrap()
        .as_array()
        .unwrap()
        .is_empty());
    assert!(client
        .film_artifacts_list(&id, None)
        .unwrap()
        .as_array()
        .unwrap()
        .is_empty());
}

#[test]
fn create_replays_idempotently_and_a_changed_payload_conflicts() {
    let harness = Harness::new();
    let mut client = harness.client();
    let first = harness.create(&mut client);
    let second = client
        .film_project_create(
            "Orbital Tide — Episode 1",
            Some("S1E1"),
            Some(1200),
            Some("a salvage crew finds a door"),
            "FILM-CREATE-1",
        )
        .unwrap();
    assert_eq!(second["id"], first, "same key + same payload replays");

    let conflict = client
        .film_project_create("Another film", None, None, None, "FILM-CREATE-1")
        .unwrap_err();
    assert!(format!("{conflict}").contains("idempotency"), "{conflict}");
    assert_eq!(
        client
            .film_projects_list()
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        1
    );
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
    assert!(
        format!("{missing_stage}").contains("not found"),
        "{missing_stage}"
    );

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
fn film_edit_submit_refuses_without_a_lane_and_preserves_not_found() {
    let harness = Harness::new();
    let (mut client, _runtime) =
        harness.client_with_edit_backend(unwired_engine(), None, Arc::new(NoResolveEdit));
    let id = harness.create(&mut client);

    let failure = client.film_edit_submit(&id, "FILM-EDIT-1").unwrap_err();
    assert!(
        format!("{failure}").contains("no DaVinci Resolve installation"),
        "{failure}"
    );
    assert!(client.film_edit_get(&id).unwrap()["renderJob"].is_null());

    let missing = client
        .film_edit_submit("film-nope", "FILM-EDIT-2")
        .unwrap_err();
    assert!(format!("{missing}").contains("not found"), "{missing}");
}

#[test]
fn film_edit_submit_requires_a_cut_with_rendered_takes() {
    let harness = Harness::new();
    let (mut client, _runtime) =
        harness.client_with_edit_backend(unwired_engine(), None, Arc::new(HandoffEdit));
    let id = harness.create(&mut client);

    let failure = client.film_edit_submit(&id, "FILM-EDIT-1").unwrap_err();
    assert!(format!("{failure}").contains("rendered takes"), "{failure}");
}

/* ------------------------------------------------- shooting render (11) -- */

/// The built plugin and its digest, or `None` when the binary is absent (CI
/// builds the workspace, not every plugin bin). The test skips rather than
/// fails: the plugin's own synthetic-arm tests cover the mechanics.
///
/// `sidecar` is the `<exe>.sha256` file `scripts\write-digest-sidecars.ps1`
/// writes; when it exists the launch spec must read the pin from it (the
/// production path), otherwise the test pins the digest explicitly.
fn built_plugin() -> Option<(PathBuf, Option<String>)> {
    let workspace_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())?;
    let executable = workspace_root
        .join("target")
        .join("debug")
        .join("wind-unreal-plugin.exe");
    if !executable.is_file() {
        return None;
    }
    if executable.with_extension("exe.sha256").is_file() {
        return Some((executable, None));
    }
    let digest = wind_integration_unreal::sha256_file(&executable).ok()?;
    Some((executable, Some(digest)))
}

#[test]
fn film_shooting_render_refuses_without_an_engine_before_anything_durable() {
    let harness = Harness::new();
    let mut client = harness.client();
    let id = harness.create(&mut client);

    let refused = client
        .film_shooting_render(&id, "shot-001", "RENDER-NO-1")
        .unwrap_err();
    let message = format!("{refused}");
    assert!(message.contains("desktop/11-film-unreal"), "{message}");

    // Nothing durable was written by a render that could never run.
    let shooting = client.film_shooting_get(&id).unwrap();
    assert_eq!(shooting["engineStatus"], "unavailable");
    assert!(shooting["renderQueue"].as_array().unwrap().is_empty());
    assert!(shooting["takes"].as_array().unwrap().is_empty());
}

#[test]
fn film_shooting_render_validates_the_shot_before_dispatch() {
    let harness = Harness::new();
    // Engine available, but no unreal plugin configured: the shot check must
    // fail before the integration runtime is ever asked to dispatch.
    let (mut client, _runtime) = harness.client_with(fixture_engine(), None);
    let id = harness.create(&mut client);

    let missing = client
        .film_shooting_render(&id, "shot-nope", "RENDER-X-1")
        .unwrap_err();
    assert!(format!("{missing}").contains("not found"), "{missing}");
}

/// An engine on the machine is not enough: with no launchable `unreal` plugin
/// the Shooting view must not advertise a renderer the host cannot dispatch to.
#[test]
fn shooting_get_reports_unavailable_when_the_plugin_is_not_configured() {
    let harness = Harness::new();
    let (mut client, _runtime) = harness.client_with(fixture_engine(), None);
    let id = harness.create(&mut client);

    let view = client.film_shooting_get(&id).unwrap();
    assert_eq!(view["engineStatus"], "unavailable");
    let message = view["engineMessage"].as_str().unwrap_or_default();
    assert!(message.contains("plugin"), "{message}");
}

/// The full path with the real plugin binary in its synthetic arm: engine
/// probe → enqueue → dispatch → frames on disk → take + artifact read back.
/// Skipped when `cargo build -p wind-integration-unreal --bins` has not run.
#[test]
fn film_shooting_render_dispatches_to_the_plugin_and_records_a_take() {
    let Some((executable, sha256)) = built_plugin() else {
        eprintln!(
            "SKIP film_shooting_render_dispatches_to_the_plugin_and_records_a_take: \
             build `cargo build -p wind-integration-unreal --bins` first"
        );
        return;
    };
    let config = IntegrationsConfig {
        version: 1,
        plugin: vec![PluginConfig {
            id: "unreal".to_string(),
            capability: "unreal".to_string(),
            executable: Some(executable.display().to_string()),
            arguments: vec!["--synthetic".to_string()],
            sha256,
            protocol_version: Some(1),
            identity: Some("ins_unreal".to_string()),
            ..PluginConfig::default()
        }],
    };
    let harness = Harness::new();
    let (mut client, _runtime) = harness.client_with(fixture_engine(), Some(config));
    let id = harness.create(&mut client);
    harness.seed_shot(&id, "shot-001", 2.0, 24);

    // The pinned plugin launched and advertises its one production tool.
    let capability = client.integration_status(Some("unreal")).unwrap();
    let capability = &capability["capabilities"][0];
    let state = capability["state"].as_str().unwrap_or_default();
    assert!(
        state == "READY" || state == "HEALTHY",
        "the pinned plugin must launch; state={state}, detail={}",
        capability["detail"]
    );
    assert!(capability["tools"]
        .as_array()
        .is_some_and(|tools| tools.iter().any(|tool| tool == "unreal.render_shot")));

    let view = client
        .film_shooting_render(&id, "shot-001", "RENDER-E2E-1")
        .unwrap();
    assert_eq!(view["engineStatus"], "available");
    assert_eq!(view["renderQueue"][0]["state"], "done");
    assert_eq!(view["renderQueue"][0]["progressPct"], 100);
    assert_eq!(view["renderQueue"][0]["label"], "Fixture shot");
    assert_eq!(view["takes"][0]["take"], 1);
    assert!(view["takes"][0]["ok"].as_bool().unwrap());
    let note = view["takes"][0]["note"].as_str().unwrap_or_default();
    assert!(note.contains("Movie Render Queue"), "{note}");

    // The artifact location is a real workspace path and the frames exist.
    let artifacts = client.film_artifacts_list(&id, None).unwrap();
    assert_eq!(artifacts.as_array().unwrap().len(), 1);
    assert_eq!(artifacts[0]["kind"], "render");
    let location = artifacts[0]["location"].as_str().unwrap();
    assert!(location.contains("renders"), "real render path: {location}");
    let frames = std::fs::read_dir(location)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "png"))
        .count();
    assert_eq!(frames, 48, "the plugin wrote the whole 1..=48 range");

    // Idempotent replay: same key, same outcome, no second take.
    let replay = client
        .film_shooting_render(&id, "shot-001", "RENDER-E2E-1")
        .unwrap();
    assert_eq!(replay["takes"].as_array().unwrap().len(), 1);

    // Durable: a fresh read sees the completed queue row and the take.
    let shooting = client.film_shooting_get(&id).unwrap();
    assert_eq!(shooting["renderQueue"][0]["state"], "done");
    assert_eq!(shooting["takes"].as_array().unwrap().len(), 1);

    // The shot itself carries the render bookkeeping.
    let shots = client.film_shots_list(&id, None).unwrap();
    assert_eq!(shots[0]["takeCount"], 1);
    assert_eq!(shots[0]["status"], "rendered");
    assert_eq!(shots[0]["renderUrl"].as_str(), Some(location));
}
