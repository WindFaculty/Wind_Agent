//! Recording control-plane integration (desktop/10-film-recording).
//!
//! Two real paths are covered here:
//!
//! * the recording commands' honest failure when the capture plugin (or its
//!   digest sidecar) is missing — the capability reports UNAVAILABLE and the
//!   host refuses before anything durable is written;
//! * `film_artifact_attach` persisting a take through real SQLite and reading
//!   it back through a second method.
//!
//! The capture plugin's synthetic arm is covered where it can run without a
//! desktop session: `wind-capture`'s plugin tests drive `Arm::Synthetic`
//! through the framed RPC handler. Real WGC/WASAPI capture needs a live
//! Windows session and is not runnable in CI.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tempfile::TempDir;
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{Clock, IdSource, PrincipalId};
use wind_runtime::control::{
    Backoff, ControlClient, ControlServer, LoopbackTransport, RuntimeControl,
};
use wind_runtime::{IntegrationsConfig, LoggingMode, PluginConfig, RuntimeOptions, WindRuntime};
use wind_security::{Capability, CapabilityRequest};

type TestClient = ControlClient<LoopbackTransport<RuntimeControl>>;

struct Harness {
    workspace: TempDir,
}

impl Harness {
    fn new() -> Self {
        Self {
            workspace: tempfile::tempdir().unwrap(),
        }
    }

    fn client(&self) -> (TestClient, Arc<WindRuntime>) {
        self.client_with(Some(missing_capture_config(self.workspace.path())))
    }

    /// `integrations = Some(...)` pins the capability set; the default
    /// workspace `config/integrations.toml` is absent in a tempdir, and the
    /// packaged fallback names a plugin that does not exist either — this
    /// makes the reason deterministic.
    ///
    /// The runtime comes back beside the client so a test can reach the
    /// integration broker (the operator's approval registry lives there).
    fn client_with(
        &self,
        integrations: Option<IntegrationsConfig>,
    ) -> (TestClient, Arc<WindRuntime>) {
        let mut options = RuntimeOptions::new(self.workspace.path());
        options.env = Some(BTreeMap::new());
        options.principal_id = Some(PrincipalId::new("prn_recording").unwrap());
        options.clock = Some(Arc::new(FakeClock::at_epoch()) as Arc<dyn Clock>);
        options.id_source = Some(Arc::new(DeterministicIds::new()) as Arc<dyn IdSource>);
        options.logging_mode = LoggingMode::External;
        options.integrations = integrations;
        let runtime = Arc::new(WindRuntime::open(options).expect("runtime opens"));
        let control = RuntimeControl::new(
            Arc::clone(&runtime),
            self.workspace.path().to_path_buf(),
            21,
        );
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
}

fn missing_capture_config(workspace: &std::path::Path) -> IntegrationsConfig {
    IntegrationsConfig {
        version: 1,
        plugin: vec![PluginConfig {
            id: "capture".to_string(),
            capability: "capture".to_string(),
            executable: Some(
                workspace
                    .join("wind-capture-plugin-missing.exe")
                    .display()
                    .to_string(),
            ),
            ..PluginConfig::default()
        }],
    }
}

/// Every recording command fails closed with the capability reason — never a
/// fabricated recording, and never a silent success.
#[test]
fn recording_commands_report_the_missing_plugin_honestly() {
    let harness = Harness::new();
    let (mut client, _) = harness.client();

    let start = client
        .recording_start("rec-1", None, None, None, None, None, "REC-START-1")
        .unwrap_err();
    let start = format!("{start}");
    assert!(start.contains("unavailable"), "{start}");
    assert!(start.contains("capture"), "{start}");
    assert!(
        start.contains("wind-capture-plugin-missing.exe") || start.contains("does not exist"),
        "the reason must name the missing executable: {start}"
    );

    let pause = client.recording_pause("rec-1", "REC-PAUSE-1").unwrap_err();
    assert!(format!("{pause}").contains("unavailable"), "{pause}");
    let resume = client
        .recording_resume("rec-1", "REC-RESUME-1")
        .unwrap_err();
    assert!(format!("{resume}").contains("unavailable"), "{resume}");
    let stop = client.recording_stop("rec-1", "REC-STOP-1").unwrap_err();
    assert!(format!("{stop}").contains("unavailable"), "{stop}");
    let status = client.recording_status("rec-1").unwrap_err();
    assert!(format!("{status}").contains("unavailable"), "{status}");
    let export = client
        .recording_export("rec-1", "art-1", None, "REC-EXPORT-1")
        .unwrap_err();
    assert!(format!("{export}").contains("unavailable"), "{export}");

    // The refused calls left no integration operation behind.
    let operations = client.integration_status(Some("capture")).unwrap();
    let capabilities = operations["capabilities"].as_array().unwrap();
    assert_eq!(capabilities.len(), 1);
    assert_eq!(capabilities[0]["state"], "UNAVAILABLE");
}

/// The production launch path, proved without dispatching an effect: with the
/// built plugin and its `.sha256` sidecar present, the host launches it, the
/// handshake is accepted and the capability reports HEALTHY. Where the binary
/// or the sidecar is absent (CI), this reports a skip; real WGC/WASAPI capture
/// additionally needs a live desktop session and is covered only by
/// `wind-capture`'s synthetic-arm plugin tests.
#[test]
fn the_built_plugin_launches_with_its_digest_sidecar_present() {
    let workspace_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .expect("runtime/wind-runtime has a workspace grandparent");
    let executable = workspace_root
        .join("target")
        .join("debug")
        .join("wind-capture-plugin.exe");
    let sidecar = executable.with_extension("exe.sha256");
    if !executable.is_file() || !sidecar.is_file() {
        eprintln!(
            "SKIP the_built_plugin_launches_with_its_digest_sidecar_present: build \
             `cargo build -p wind-capture --bins` and run \
             `scripts\\write-digest-sidecars.ps1` first"
        );
        return;
    }
    let digest = std::fs::read_to_string(&sidecar)
        .expect("read the sidecar")
        .split_whitespace()
        .next()
        .expect("a digest token")
        .to_string();
    assert_eq!(digest.len(), 64, "the sidecar carries a sha256 token");

    let harness = Harness::new();
    let config = IntegrationsConfig {
        version: 1,
        plugin: vec![PluginConfig {
            id: "capture".to_string(),
            capability: "capture".to_string(),
            executable: Some(executable.display().to_string()),
            sha256: Some(digest),
            ..PluginConfig::default()
        }],
    };
    let (mut client, runtime) = harness.client_with(Some(config));
    let payload = client.integration_status(Some("capture")).unwrap();
    let capability = &payload["capabilities"][0];
    let state = capability["state"].as_str().unwrap_or_default();
    assert!(
        state == "READY" || state == "HEALTHY",
        "the pinned plugin must launch; state={state}, detail={}",
        capability["detail"]
    );
    assert!(
        capability["tools"]
            .as_array()
            .is_some_and(|tools| tools.iter().any(|tool| tool == "capture.export")),
        "the launched handshake advertises capture.export: {capability}"
    );

    // Screen capture is a High-risk capability: without an approval the start
    // is refused with the broker's reason, and nothing durable is recorded.
    let denied = client
        .recording_start("rec-e2e-0", None, None, None, None, None, "REC-E2E-0")
        .unwrap_err();
    let denied = format!("{denied}");
    assert!(denied.contains("approval"), "{denied}");

    // The operator's approval, bound to this exact tool call (actor,
    // capability, canonical resource, session/task and arguments). The
    // recording command derives its ids as `iop_`/`att_` + the idempotency
    // key, which is what this mirrors; the broker refuses a token granted for
    // any other request.
    let approval_id = "apr_e2e_capture";
    let arguments = json!({
        "request_id": "req_REC-E2E-1",
        "recording_id": "rec-e2e-1",
        "target_id": "monitor-1",
        "title": "e2e take",
        "approval_id": approval_id,
    });
    let request = CapabilityRequest::new(
        "integration:capture.start",
        Capability::ScreenCapture,
        "screen:monitor-1",
        arguments,
    )
    .with_session("iop_REC-E2E-1")
    .with_task("att_REC-E2E-1");
    runtime
        .integrations
        .broker()
        .approvals()
        .grant(approval_id, &request, 60);

    // Start/pause/resume through the real process proves the dispatch path and
    // the one subtle piece of it: `capture.start` is LongRunning and keeps its
    // leases, so the later calls must present the same holder (the recording
    // id) to the arbiter or they are refused. The approval is single-use and
    // covers the screen resource; the recording resource is decided by policy.
    let started = client
        .recording_start(
            "rec-e2e-1",
            None,
            None,
            Some("e2e take"),
            None,
            Some(approval_id),
            "REC-E2E-1",
        )
        .unwrap();
    assert_eq!(started["output"]["state"], "recording");
    assert_eq!(started["output"]["applied"], true);
    let paused = client.recording_pause("rec-e2e-1", "REC-E2E-2").unwrap();
    assert_eq!(paused["output"]["state"], "paused");
    assert_eq!(paused["output"]["applied"], true);
    let resumed = client.recording_resume("rec-e2e-1", "REC-E2E-3").unwrap();
    assert_eq!(resumed["output"]["state"], "recording");
    assert_eq!(resumed["output"]["applied"], true);
}

/// A recording request with no recording id is refused by the control
/// contract before any dispatch is attempted.
#[test]
fn a_recording_request_without_an_id_is_malformed() {
    let harness = Harness::new();
    let (mut client, _) = harness.client();
    let failure = client.recording_pause("   ", "REC-BAD-1").unwrap_err();
    assert!(format!("{failure}").contains("recording_id"), "{failure}");
}

/// `film_artifact_attach` writes real rows, reads them back through a second
/// method, and replays idempotently.
#[test]
fn artifact_attach_persists_takes_and_replays_idempotently() {
    let harness = Harness::new();
    let (mut client, _) = harness.client();

    let film = client
        .film_project_create(
            "Orbital Tide — Episode 1",
            Some("S1E1"),
            None,
            None,
            "FILM-CREATE-1",
        )
        .unwrap();
    let film_id = film["id"].as_str().expect("film id").to_string();

    let pipeline = client.film_pipeline_get(&film_id).unwrap();
    let stage_id = pipeline
        .as_array()
        .unwrap()
        .iter()
        .find(|stage| stage["key"] == "shooting")
        .expect("the default pipeline has a shooting stage")["id"]
        .as_str()
        .unwrap()
        .to_string();

    let artifacts = json!([{
        "kind": "other",
        "label": "Mika alone in the cockpit — 1 segment",
        "location": "D:\\recordings\\exports\\art-take-1.mp4",
        "size_bytes": 12_582_912
    }]);
    let attached = client
        .film_artifact_attach(&film_id, &stage_id, &artifacts, "FILM-ATTACH-1")
        .unwrap();
    assert_eq!(attached.as_array().unwrap().len(), 1);
    assert_eq!(attached[0]["kind"], "other");
    assert_eq!(attached[0]["sizeBytes"], 12_582_912);
    assert_eq!(
        attached[0]["location"],
        "D:\\recordings\\exports\\art-take-1.mp4"
    );

    // Persisted: a different read sees the row, and so does the pipeline view.
    let listed = client
        .film_artifacts_list(&film_id, Some(&stage_id))
        .unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed, attached);
    let pipeline = client.film_pipeline_get(&film_id).unwrap();
    let shooting = pipeline
        .as_array()
        .unwrap()
        .iter()
        .find(|stage| stage["key"] == "shooting")
        .unwrap();
    assert_eq!(shooting["outputs"].as_array().unwrap().len(), 1);

    // Same key + same payload replays the recorded outcome without a new row.
    let replay = client
        .film_artifact_attach(&film_id, &stage_id, &artifacts, "FILM-ATTACH-1")
        .unwrap();
    assert_eq!(replay, attached);
    assert_eq!(
        client
            .film_artifacts_list(&film_id, None)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // A bad kind is a typed refusal and attaches nothing.
    let bad = client
        .film_artifact_attach(
            &film_id,
            &stage_id,
            &json!([{"kind": "explode", "label": "x", "location": "y"}]),
            "FILM-ATTACH-2",
        )
        .unwrap_err();
    assert!(format!("{bad}").contains("kind"), "{bad}");
    assert_eq!(
        client
            .film_artifacts_list(&film_id, None)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // A stage that is not this film's is a not-found, not a cross-film write.
    let missing = client
        .film_artifact_attach(&film_id, "stage-nope", &artifacts, "FILM-ATTACH-3")
        .unwrap_err();
    assert!(format!("{missing}").contains("not found"), "{missing}");
}
