//! Film Director end-to-end (desktop/08-film-director).
//!
//! Drives `film_pipeline_update` over the real control plane with the
//! deterministic scripted provider: the Director plans the crew, runs a stage's
//! agent turn, persists the draft as a story/script document, books failures on
//! the stage and re-opens it for a revision. No network.

#![allow(clippy::result_large_err)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tempfile::TempDir;
use wind_kernel::PrincipalId;
use wind_runtime::control::{
    Backoff, ControlClient, ControlServer, LoopbackTransport, RuntimeControl,
};
use wind_runtime::{
    AgentSettings, CostRoutingSettings, GatewaySettings, LoggingMode, ProviderConfig,
    ProviderInstanceSettings, RuntimeOptions, WindRuntime,
};
use wind_session::SessionState;

type TestClient = ControlClient<LoopbackTransport<RuntimeControl>>;

fn scripted_config(scenario: &str) -> ProviderConfig {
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
            scenario: Some(scenario.to_string()),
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

struct Harness {
    workspace: TempDir,
    /// The same runtime the control plane serves, so a test can read the
    /// runtime's own session records — the film workers' visibility surface.
    runtime: RefCell<Option<Arc<WindRuntime>>>,
}

impl Harness {
    fn new() -> Self {
        Self {
            workspace: tempfile::tempdir().unwrap(),
            runtime: RefCell::new(None),
        }
    }

    /// A client over a real runtime. `scenario = None` opens the runtime with
    /// no provider instance at all: the honest "agent cannot run" state.
    fn client(&self, scenario: Option<&str>) -> TestClient {
        let mut options = RuntimeOptions::new(self.workspace.path());
        options.env = Some(BTreeMap::new());
        options.principal_id = Some(PrincipalId::new("prn_director").unwrap());
        options.logging_mode = LoggingMode::External;
        if let Some(scenario) = scenario {
            options.provider_config = Some(scripted_config(scenario));
        }
        let runtime = Arc::new(WindRuntime::open(options).expect("runtime opens"));
        *self.runtime.borrow_mut() = Some(Arc::clone(&runtime));
        let control = RuntimeControl::new(runtime, self.workspace.path().to_path_buf(), 8);
        ControlClient::new(LoopbackTransport::new(Arc::new(ControlServer::new(
            control,
        ))))
        .with_backoff(Backoff {
            base: Duration::ZERO,
            max: Duration::ZERO,
            max_attempts: 2,
        })
    }

    fn runtime(&self) -> Arc<WindRuntime> {
        self.runtime
            .borrow()
            .clone()
            .expect("client() was called before runtime()")
    }

    fn create(&self, client: &mut TestClient) -> String {
        let film = client
            .film_project_create(
                "Orbital Tide — Episode 1",
                Some("S1E1"),
                Some(1200),
                Some("a salvage crew finds a door"),
                "DIR-CREATE",
            )
            .unwrap();
        film["id"].as_str().expect("film id").to_string()
    }
}

fn stage<'a>(pipeline: &'a Value, key: &str) -> &'a Value {
    pipeline
        .as_array()
        .unwrap()
        .iter()
        .find(|stage| stage["key"].as_str() == Some(key))
        .unwrap_or_else(|| panic!("stage {key} exists"))
}

fn stage_id(pipeline: &Value, key: &str) -> String {
    stage(pipeline, key)["id"].as_str().unwrap().to_string()
}

fn advance(client: &mut TestClient, film_id: &str, stage_id: &str, key: &str) -> Value {
    client
        .film_pipeline_update(
            film_id,
            &json!({"kind": "advance", "stageId": stage_id}),
            key,
        )
        .unwrap()
}

#[test]
fn create_builds_the_production_plan_with_the_canon_crew() {
    let harness = Harness::new();
    let mut client = harness.client(Some("text-basic"));
    let id = harness.create(&mut client);

    let film = client.film_project_get(&id).unwrap();
    assert_eq!(film["stageCount"], 14);
    assert_eq!(
        film["agentCount"], 4,
        "writer, storyboarder, wrangler, unreal"
    );

    let pipeline = client.film_pipeline_get(&id).unwrap();
    let expected = [
        ("idea", "sub-writer", "Writer"),
        ("story", "sub-writer", "Writer"),
        ("script", "sub-writer", "Writer"),
        ("storyboard", "sub-storyboard", "Storyboarder"),
        ("assets", "sub-asset", "Asset Wrangler"),
        ("scene_setup", "sub-unreal", "Unreal Tech"),
        ("character_acting", "sub-unreal", "Unreal Tech"),
    ];
    for (key, agent_id, agent_name) in expected {
        let stage = stage(&pipeline, key);
        assert_eq!(stage["agentId"], agent_id, "{key} agent");
        assert_eq!(stage["agentName"], agent_name, "{key} name");
    }
    assert!(stage(&pipeline, "lighting")["agentId"].is_null());
    assert!(stage(&pipeline, "shooting")["agentId"].is_null());
}

#[test]
fn advance_runs_the_writer_and_persists_story_until_done() {
    let harness = Harness::new();
    let mut client = harness.client(Some("text-basic"));
    let id = harness.create(&mut client);
    let story = stage_id(&client.film_pipeline_get(&id).unwrap(), "story");

    // Advance only moves the machine; no agent has run yet.
    let pipeline = advance(&mut client, &id, &story, "DIR-1");
    assert_eq!(stage(&pipeline, "story")["state"], "READY");
    assert!(client.film_story_get(&id).unwrap()["beats"]
        .as_array()
        .unwrap()
        .is_empty());

    // READY -> RUNNING runs the Writer turn and persists the draft.
    let pipeline = advance(&mut client, &id, &story, "DIR-2");
    assert_eq!(stage(&pipeline, "story")["state"], "RUNNING");
    let story_doc = client.film_story_get(&id).unwrap();
    let beats = story_doc["beats"].as_array().unwrap();
    assert_eq!(beats.len(), 1);
    assert_eq!(beats[0]["id"], "beat-story-1");
    assert_eq!(beats[0]["text"], "Hello from WindAgent");
    assert_eq!(beats[0]["state"], "draft");

    // RUNNING -> REVIEW -> DONE: the state machine declares the output.
    let pipeline = advance(&mut client, &id, &story, "DIR-3");
    assert_eq!(stage(&pipeline, "story")["state"], "REVIEW");
    assert_eq!(stage(&pipeline, "story")["review"]["status"], "requested");
    let pipeline = advance(&mut client, &id, &story, "DIR-4");
    let done = stage(&pipeline, "story");
    assert_eq!(done["state"], "DONE");
    assert_eq!(done["review"]["status"], "approved");
    assert_eq!(done["outputs"].as_array().unwrap().len(), 1);
    assert_eq!(done["outputs"][0]["kind"], "story");
    assert_eq!(done["outputs"][0]["version"], 1);
    assert_eq!(
        done["outputs"][0]["location"],
        format!("film://{id}/story/v1")
    );

    let artifacts = client.film_artifacts_list(&id, None).unwrap();
    assert_eq!(artifacts.as_array().unwrap().len(), 1);
}

#[test]
fn script_stage_runs_the_writer_into_the_script_document() {
    let harness = Harness::new();
    let mut client = harness.client(Some("text-basic"));
    let id = harness.create(&mut client);
    let script = stage_id(&client.film_pipeline_get(&id).unwrap(), "script");

    advance(&mut client, &id, &script, "DIR-S1");
    let pipeline = advance(&mut client, &id, &script, "DIR-S2");
    assert_eq!(stage(&pipeline, "script")["state"], "RUNNING");

    let doc = client.film_script_get(&id).unwrap();
    let scenes = doc["scenes"].as_array().unwrap();
    assert_eq!(scenes.len(), 1);
    assert_eq!(scenes[0]["id"], "scene-script-1");
    assert_eq!(scenes[0]["description"], "Hello from WindAgent");
    assert!(scenes[0]["lines"].as_array().unwrap().is_empty());
}

#[test]
fn agent_failure_marks_the_stage_failed_and_retry_runs_again() {
    let harness = Harness::new();
    let mut client = harness.client(None);
    let id = harness.create(&mut client);
    let story = stage_id(&client.film_pipeline_get(&id).unwrap(), "story");

    advance(&mut client, &id, &story, "DIR-F1");
    let pipeline = advance(&mut client, &id, &story, "DIR-F2");
    let failed = stage(&pipeline, "story");
    assert_eq!(failed["state"], "FAILED", "a failed agent run is persisted");
    assert_eq!(failed["retryCount"], 1);

    // Retry increments (03), runs the agent again, fails again, and the
    // failure books one more retry: 3 in total.
    let pipeline = client
        .film_pipeline_update(&id, &json!({"kind": "retry", "stageId": story}), "DIR-F3")
        .unwrap();
    let failed = stage(&pipeline, "story");
    assert_eq!(failed["state"], "FAILED");
    assert_eq!(failed["retryCount"], 3);
    assert!(client.film_story_get(&id).unwrap()["beats"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[test]
fn request_revision_reopens_the_stage_and_reruns_to_a_new_version() {
    let harness = Harness::new();
    let mut client = harness.client(Some("text-basic"));
    let id = harness.create(&mut client);
    let story = stage_id(&client.film_pipeline_get(&id).unwrap(), "story");
    // First cycle all the way to DONE: v1 is declared.
    let mut pipeline = Value::Null;
    for key in ["DIR-R1", "DIR-R2", "DIR-R3", "DIR-R4"] {
        pipeline = advance(&mut client, &id, &story, key);
    }
    assert_eq!(stage(&pipeline, "story")["state"], "DONE");
    assert_eq!(
        stage(&pipeline, "story")["outputs"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let pipeline = client
        .film_pipeline_update(
            &id,
            &json!({"kind": "request_revision", "stageId": story,
                    "note": "keep the key in frame"}),
            "DIR-R5",
        )
        .unwrap();
    let revised = stage(&pipeline, "story");
    assert_eq!(
        revised["state"], "RUNNING",
        "a revision re-opens the stage, it does not approve stale work"
    );
    assert_eq!(revised["review"]["status"], "revision_requested");
    assert_eq!(revised["review"]["note"], "keep the key in frame");
    assert_eq!(
        client.film_story_get(&id).unwrap()["beats"]
            .as_array()
            .unwrap()
            .len(),
        2,
        "the revision run appends a second draft"
    );

    let pipeline = advance(&mut client, &id, &story, "DIR-R6");
    assert_eq!(stage(&pipeline, "story")["state"], "REVIEW");
    assert_eq!(stage(&pipeline, "story")["review"]["status"], "requested");
    let pipeline = advance(&mut client, &id, &story, "DIR-R7");
    let done = stage(&pipeline, "story");
    assert_eq!(done["state"], "DONE");
    let outputs = done["outputs"].as_array().unwrap();
    assert_eq!(outputs.len(), 2, "a second review cycle declares v2");
    assert_eq!(outputs[1]["version"], 2);
    assert_eq!(outputs[1]["location"], format!("film://{id}/story/v2"));
    assert_eq!(
        client.film_artifacts_list(&id, None).unwrap()[1]["version"],
        2
    );
}

#[test]
fn a_producer_runs_in_a_real_worker_session_and_reuses_it_per_role() {
    let harness = Harness::new();
    let mut client = harness.client(Some("text-basic"));
    let id = harness.create(&mut client);
    let pipeline = client.film_pipeline_get(&id).unwrap();
    let story = stage_id(&pipeline, "story");
    let script = stage_id(&pipeline, "script");

    // Two advances take story READY then RUNNING; the Writer turn runs in a
    // real runtime session.
    advance(&mut client, &id, &story, "DIR-WS1");
    advance(&mut client, &id, &story, "DIR-WS2");
    let sessions = harness.runtime().sessions.list(false).unwrap();
    assert_eq!(sessions.len(), 1, "the Writer is one real runtime session");
    assert_eq!(sessions[0].state, SessionState::Active);

    // The script stage belongs to the same Writer role: it reuses that
    // session instead of opening a second, parallel worker.
    advance(&mut client, &id, &script, "DIR-WS3");
    advance(&mut client, &id, &script, "DIR-WS4");
    let after = harness.runtime().sessions.list(false).unwrap();
    assert_eq!(after.len(), 1, "one worker session per (film, role)");
    assert_eq!(after[0].session_id, sessions[0].session_id);
    assert_eq!(
        client.film_story_get(&id).unwrap()["beats"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        client.film_script_get(&id).unwrap()["scenes"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn a_non_producer_role_is_instantiated_on_demand_but_runs_no_agent() {
    let harness = Harness::new();
    let mut client = harness.client(Some("text-basic"));
    let id = harness.create(&mut client);
    let pipeline = client.film_pipeline_get(&id).unwrap();
    let lighting = stage_id(&pipeline, "lighting");
    assert!(
        stage(&pipeline, "lighting")["agentId"].is_null(),
        "the plan leaves lighting open"
    );

    // PENDING -> READY: the Director instantiates the stage's registry role
    // and persists it, even though the role cannot produce here.
    let pipeline = advance(&mut client, &id, &lighting, "DIR-NP1");
    let assigned = stage(&pipeline, "lighting");
    assert_eq!(assigned["state"], "READY");
    assert_eq!(assigned["agentId"], "sub-lighting");
    assert_eq!(assigned["agentName"], "Lighting Agent");

    // READY -> RUNNING: the stage walks 03's state machine, but no producer
    // exists, so no worker session and no agent turn are created.
    let pipeline = advance(&mut client, &id, &lighting, "DIR-NP2");
    assert_eq!(stage(&pipeline, "lighting")["state"], "RUNNING");
    assert!(
        harness.runtime().sessions.list(false).unwrap().is_empty(),
        "an unavailable role never runs an agent"
    );
}
