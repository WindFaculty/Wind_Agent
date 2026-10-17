//! Asset Library control-plane integration: the seven `assets_*` methods over
//! the real wire path (request encode → server decode → `RuntimeControl` →
//! `AssetLibrary` → response encode → client decode), with real SQLite storage
//! and real files. desktop/02-assets.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use tempfile::TempDir;
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{Clock, IdSource, PrincipalId};
use wind_runtime::control::{
    Backoff, ControlClient, ControlServer, LoopbackTransport, RuntimeControl,
};
use wind_runtime::{LoggingMode, RuntimeOptions, WindRuntime};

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

    fn client(&self) -> TestClient {
        let mut options = RuntimeOptions::new(self.workspace.path());
        options.env = Some(BTreeMap::new());
        options.principal_id = Some(PrincipalId::new("prn_assets").unwrap());
        options.clock = Some(Arc::new(FakeClock::at_epoch()) as Arc<dyn Clock>);
        options.id_source = Some(Arc::new(DeterministicIds::new()) as Arc<dyn IdSource>);
        options.logging_mode = LoggingMode::External;
        let runtime = Arc::new(WindRuntime::open(options).expect("runtime opens"));
        let control = RuntimeControl::new(runtime, self.workspace.path().to_path_buf(), 11);
        ControlClient::new(LoopbackTransport::new(Arc::new(ControlServer::new(
            control,
        ))))
        .with_backoff(Backoff {
            base: Duration::ZERO,
            max: Duration::ZERO,
            max_attempts: 2,
        })
    }

    fn source(&self) -> std::path::PathBuf {
        let path = self.workspace.path().join("hero_base_v2.fbx");
        std::fs::write(&path, b"hero-bytes-v2").unwrap();
        path
    }
}

#[test]
fn the_seven_asset_methods_round_trip_over_the_control_plane() {
    let harness = Harness::new();
    let mut client = harness.client();
    let source = harness.source();
    let source_text = source.display().to_string();

    // import
    let imported = client
        .assets_import(&source_text, None, &["hero".to_string()], "IMP-1")
        .unwrap();
    let id = imported["id"].as_str().expect("id").to_string();
    assert!(id.starts_with("asset-"));
    assert_eq!(imported["version"], 1);
    assert_eq!(imported["type"], "model3d");
    assert_eq!(
        imported["hash"],
        wind_platform::database::sha256_hex(b"hero-bytes-v2")
    );
    assert_eq!(imported["sizeBytes"], b"hero-bytes-v2".len());
    assert_eq!(imported["usedByCount"], 0);
    assert_eq!(imported["pins"].as_array().unwrap().len(), 0);

    // list
    let listed = client
        .assets_list(None, Some("model3d"), &[], Some("name"))
        .unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["id"], id);

    // get
    let detail = client.assets_get(&id).unwrap();
    assert_eq!(detail["name"], "hero_base_v2");
    assert_eq!(detail["tags"][0], "hero");
    assert_eq!(detail["format"]["mimeType"], "model/fbx");
    assert!(detail["format"]["dimensions"].is_null());

    // update (metadata-only)
    let updated = client
        .assets_update(
            &id,
            Some("Mika Base"),
            Some(&["hero".to_string(), "rig".to_string()]),
            "UPD-1",
        )
        .unwrap();
    assert_eq!(updated["name"], "Mika Base");
    assert_eq!(
        updated["version"], 1,
        "metadata update never bumps the version"
    );
    assert_eq!(updated["hash"], detail["hash"]);

    // usage and versions
    let usage = client.assets_usage(&id).unwrap();
    assert_eq!(usage.as_array().unwrap().len(), 0, "no consumers exist yet");
    let versions = client.assets_versions(&id).unwrap();
    assert_eq!(versions.as_array().unwrap().len(), 1);
    assert_eq!(versions[0]["version"], 1);

    // delete
    let deleted = client.assets_delete(&id, "DEL-1").unwrap();
    assert_eq!(deleted["deleted"], true);
    assert_eq!(deleted["filesRemoved"], true);
    let missing = client.assets_get(&id).unwrap_err();
    assert!(format!("{missing}").contains("not found"));
}

#[test]
fn import_replays_idempotently_and_a_changed_payload_conflicts() {
    let harness = Harness::new();
    let mut client = harness.client();
    let source = harness.source();
    let source_text = source.display().to_string();

    let first = client
        .assets_import(&source_text, None, &[], "IMP-REPLAY")
        .unwrap();
    let second = client
        .assets_import(&source_text, None, &[], "IMP-REPLAY")
        .unwrap();
    assert_eq!(first["id"], second["id"], "same key + same payload replays");

    let conflict = client
        .assets_import(&source_text, None, &["other".to_string()], "IMP-REPLAY")
        .unwrap_err();
    let message = format!("{conflict}");
    assert!(message.contains("idempotency"), "{message}");
}

#[test]
fn malformed_or_unknown_asset_requests_fail_closed() {
    let harness = Harness::new();
    let mut client = harness.client();

    // Unknown asset id is NOT_FOUND, not an empty detail.
    let error = client.assets_get("asset-nope").unwrap_err();
    assert!(format!("{error}").contains("not found"));

    // A blank source is refused before any file is touched.
    let blank = client
        .assets_import("   ", None, &[], "IMP-BLANK")
        .unwrap_err();
    assert!(format!("{blank}").contains("source_path"), "{blank}");

    // An update with nothing to change is invalid.
    let detail = client
        .assets_import(
            &harness.source().display().to_string(),
            None,
            &[],
            "IMP-EMPTY-UPD",
        )
        .unwrap();
    let id = detail["id"].as_str().unwrap();
    let empty = client
        .assets_update(id, None, None, "UPD-NONE")
        .unwrap_err();
    assert!(format!("{empty}").contains("name or a tags"), "{empty}");
}
