//! Final-output catalog control-plane integration: `projects_*` over the real
//! wire path (request encode → server decode → `RuntimeControl` →
//! `OutputCatalog` → response encode → client decode), with real SQLite storage.
//! desktop/04-projects.
//!
//! No producer registers outputs yet (the render/edit pipeline is Wave B), so
//! this test seeds rows through a second SQLite connection on the same WAL
//! database and then reads them back over the control plane.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tempfile::TempDir;
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{Clock, IdSource, PrincipalId};
use wind_platform::database::StoragePaths;
use wind_runtime::control::{
    Backoff, ControlClient, ControlServer, LoopbackTransport, RuntimeControl,
};
use wind_runtime::{LoggingMode, RuntimeOptions, WindRuntime};

type TestClient = ControlClient<LoopbackTransport<RuntimeControl>>;

fn harness() -> (TempDir, TestClient) {
    let workspace = tempfile::tempdir().unwrap();
    let mut options = RuntimeOptions::new(workspace.path());
    options.env = Some(BTreeMap::new());
    options.principal_id = Some(PrincipalId::new("prn_projects").unwrap());
    options.clock = Some(Arc::new(FakeClock::at_epoch()) as Arc<dyn Clock>);
    options.id_source = Some(Arc::new(DeterministicIds::new()) as Arc<dyn IdSource>);
    options.logging_mode = LoggingMode::External;
    let runtime = Arc::new(WindRuntime::open(options).expect("runtime opens"));
    let control = RuntimeControl::new(runtime, workspace.path().to_path_buf(), 12);
    let client = ControlClient::new(LoopbackTransport::new(Arc::new(ControlServer::new(
        control,
    ))))
    .with_backoff(Backoff {
        base: Duration::ZERO,
        max: Duration::ZERO,
        max_attempts: 2,
    });
    (workspace, client)
}

/// Seed one catalog row through a second WAL connection, the way the Wave B
/// producer will (it owns the row; the catalog owns the reads).
fn seed_output(
    workspace: &Path,
    output_id: &str,
    status: &str,
    rendered_at: &str,
    size_bytes: Option<i64>,
) {
    let paths = StoragePaths::from_workspace(workspace, ".wind").unwrap();
    let connection = rusqlite::Connection::open(paths.database_path()).unwrap();
    connection.busy_timeout(Duration::from_secs(5)).unwrap();
    let output_location = workspace.join(format!("{output_id}.mp4"));
    connection
        .execute(
            "INSERT INTO projects_outputs(output_id, title, episode, film_id, poster_path,
                                          video_path, duration_sec, width, height, fps, container,
                                          status, version, size_bytes, rendered_at, created_at,
                                          output_location, metadata_json)
             VALUES (?1, ?2, 'S1E1', 'film-otr-001', NULL, NULL, 420.0, 1920, 1080, 24.0, 'mp4',
                     ?3, 3, ?4, ?5, ?5, ?6, '{\"codec\":\"H.264 High\"}')",
            rusqlite::params![
                output_id,
                format!("Orbital Tide — {output_id}"),
                status,
                size_bytes,
                rendered_at,
                output_location.display().to_string(),
            ],
        )
        .unwrap();
}

#[test]
fn outputs_list_and_get_round_trip_over_the_control_plane() {
    let (workspace, mut client) = harness();

    let empty = client.projects_outputs_list().unwrap();
    assert_eq!(
        empty.as_array().unwrap().len(),
        0,
        "no producer exists yet: the control plane reports an honest empty catalog"
    );

    seed_output(
        workspace.path(),
        "out-e1-v2",
        "READY",
        "2026-01-01T00:00:00Z",
        Some(1_180_000_000),
    );
    seed_output(
        workspace.path(),
        "out-e1-v3",
        "READY",
        "2026-01-03T00:00:00Z",
        Some(1_288_490_188),
    );
    seed_output(
        workspace.path(),
        "out-e2-v1",
        "EXPORTING",
        "2026-01-02T00:00:00Z",
        None,
    );

    let listed = client.projects_outputs_list().unwrap();
    let items = listed.as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["id"], "out-e1-v3", "newest render first");
    assert_eq!(items[1]["id"], "out-e2-v1");
    assert_eq!(items[2]["id"], "out-e1-v2");
    assert_eq!(
        items[0]["status"], "ready",
        "stored uppercase, serialized lowercase"
    );
    assert_eq!(items[1]["status"], "exporting");
    assert!(
        items[1]["sizeBytes"].is_null(),
        "unknown size is null, never 0"
    );
    assert_eq!(items[0]["filmId"], "film-otr-001");
    assert_eq!(items[0]["renderedAt"], 1_767_398_400_000i64);
    assert!(
        items[0].get("outputLocation").is_none(),
        "the summary must not leak detail-only fields"
    );

    let detail = client.projects_output_get("out-e1-v3").unwrap();
    assert_eq!(detail["version"], 3);
    assert_eq!(detail["container"], "mp4");
    assert_eq!(detail["metadata"]["codec"], "H.264 High");
    assert!(
        detail["filmSourceTitle"].is_null(),
        "no films table exists yet"
    );
    assert!(detail["videoUrl"].is_null(), "no render available is null");
    assert!(detail["outputLocation"]
        .as_str()
        .unwrap()
        .ends_with("out-e1-v3.mp4"));
}

#[test]
fn missing_outputs_and_transcode_fail_closed_with_typed_errors() {
    let (workspace, mut client) = harness();
    seed_output(
        workspace.path(),
        "out-e1-v3",
        "READY",
        "2026-01-03T00:00:00Z",
        Some(3),
    );

    let get = client.projects_output_get("out-nope").unwrap_err();
    assert!(format!("{get}").contains("not found"), "{get}");
    let open = client.projects_open_folder("out-nope").unwrap_err();
    assert!(format!("{open}").contains("not found"), "{open}");
    let export = client
        .projects_export("out-nope", "copy", "EXP-MISSING")
        .unwrap_err();
    assert!(format!("{export}").contains("not found"), "{export}");

    // A well-formed request for the one target this branch does not implement
    // is an honest capability error, not a fake job.
    let transcode = client
        .projects_export("out-e1-v3", "transcode", "EXP-TRANSCODE")
        .unwrap_err();
    let message = format!("{transcode}");
    assert!(message.contains("transcode"), "{message}");
}
