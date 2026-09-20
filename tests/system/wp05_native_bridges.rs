//! WP05 — VS Code, Edge and desktop native bridge gate matrix.
//!
//! 1. `test_ac08_vscode_buffer_conflict_when_user_edits` — an external edit
//!    raises `BufferConflict` and the dirty buffer is never overwritten;
//! 2. `test_ac09_stale_window_target_rejected` — a changed PID/generation/HWND
//!    or workspace invalidates the old observation;
//! 3. `test_ac10_edge_persistent_profile_single_owner` — the profile session
//!    survives a restart, the second owner is refused, and expiry needs login;
//! 4. `test_browser_type_with_text_content_and_download_receipt` — `Type`
//!    carries its content and a download emits a verifiable receipt (FND-07);
//! 5. `test_observation_redacts_secrets` — no secret reaches an observation.

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::{json, Value};

use wind_integration_browser::{
    BrowserAdapter, DownloadPolicy, FixtureBrowser, SharedBrowser,
};
use wind_integration_desktop::{
    require_fresh_target, AppIdentity, BridgeError, DesktopAdapter, DesktopBridge,
    FixtureDesktopBridge, SharedDesktop, WindowIdentity,
};
use wind_integration_sdk::{AdapterCall, AdapterError, AdapterOutcome, IntegrationAdapter};
use wind_integration_vscode::{
    BufferConflict, Edit, FixtureVscodeBridge, Position, Range, VscodeBridge, VscodeError,
};
use wind_platform::database::sha256_hex;
use wind_platform::isolation::{ChannelKind, ChannelLayout};

fn call(tool: &str, arguments: Value) -> AdapterCall {
    AdapterCall {
        operation_id: format!("op_{tool}"),
        attempt_id: format!("att_{tool}"),
        tool: tool.to_string(),
        tool_version: 1,
        arguments,
    }
}

fn completed_payload(outcome: AdapterOutcome) -> Value {
    match outcome {
        AdapterOutcome::Completed { observation } => observation.payload,
        other => panic!("expected a completed outcome, got {other:?}"),
    }
}

/// AC08 — an external user edit makes the agent's revision stale; the edit and
/// the save are both refused and the dirty buffer is left untouched.
#[test]
fn test_ac08_vscode_buffer_conflict_when_user_edits() {
    let mut bridge = FixtureVscodeBridge::seed("D:/ws");
    let observed = bridge.open_file("src/main.rs").unwrap();

    // The user edits the file outside the agent.
    bridge
        .simulate_user_edit("src/main.rs", "fn main() {\n    // user change\n}\n")
        .unwrap();

    let edits = [Edit {
        range: Range::new(Position::new(0, 0), Position::new(0, 0)),
        new_text: "// agent header\n".to_string(),
    }];
    let error = bridge
        .apply_edits("src/main.rs", &edits, &observed.version())
        .unwrap_err();
    let conflict = match error {
        VscodeError::BufferConflict(conflict) => conflict,
        other => panic!("expected a BufferConflict, got {other:?}"),
    };
    assert_eq!(conflict.expected_version, observed.document_version);
    assert_ne!(conflict.expected_hash, conflict.found_hash);
    assert!(conflict.dirty, "the user's buffer is dirty");

    // A save against the stale revision is refused too.
    let save_error = bridge
        .save_document("src/main.rs", &observed.version())
        .unwrap_err();
    assert!(matches!(
        save_error,
        VscodeError::BufferConflict(BufferConflict { .. })
    ));

    // The user's content is intact and still dirty.
    let state = bridge.open_file("src/main.rs").unwrap();
    assert!(state.dirty);
    assert_ne!(state.content_hash, observed.content_hash);
    assert_eq!(bridge.applied_edits(), 0, "no edit was applied");

    // The adapter surfaces the same refusal as a blocked, needs-attention call.
    let mut adapter = wind_integration_vscode::VscodeAdapter::new(Box::new(bridge));
    let outcome = adapter
        .invoke(&call(
            "vscode.apply_edits",
            json!({
                "path": "src/main.rs",
                "expected_version": observed.document_version,
                "expected_hash": observed.content_hash,
                "edits": [{
                    "start_line": 0,
                    "start_character": 0,
                    "end_line": 0,
                    "end_character": 0,
                    "new_text": "// agent header\n"
                }]
            }),
        ))
        .unwrap();
    match outcome {
        AdapterOutcome::Blocked { reason } => {
            assert!(reason.starts_with("buffer_conflict:"), "{reason}")
        }
        other => panic!("expected a blocked outcome, got {other:?}"),
    }
}

/// AC09 — a changed PID/generation/HWND or workspace invalidates the old
/// observation, and a stale coordinate click is refused.
#[test]
fn test_ac09_stale_window_target_rejected() {
    let fixture = Rc::new(RefCell::new(FixtureDesktopBridge::seed()));
    let mut adapter = DesktopAdapter::new(Box::new(SharedDesktop::new(fixture.clone())));

    let observed = completed_payload(
        adapter
            .invoke(&call("desktop.observe", json!({})))
            .unwrap(),
    );
    let window = &observed["window"];
    let identity = AppIdentity::of(
        &serde_json::from_value::<WindowIdentity>(window.clone()).expect("window identity"),
    );

    // A fresh observation still matches.
    let current = fixture.borrow_mut().observe().unwrap();
    require_fresh_target(&identity, &current.identity).expect("fresh target matches");

    // A different generation or workspace is stale even if the title is equal.
    let mut restarted = current.identity.clone();
    restarted.process_generation += 1;
    restarted.window_handle = "0xrestarted".to_string();
    assert!(matches!(
        require_fresh_target(&identity, &restarted),
        Err(BridgeError::StaleTarget { .. })
    ));
    let mut moved = current.identity.clone();
    moved.workspace = "D:/other-workspace".to_string();
    assert!(matches!(
        require_fresh_target(&identity, &moved),
        Err(BridgeError::StaleTarget { .. })
    ));

    let stale_click = json!({
        "control": "Body",
        "expected_revision": observed["revision"],
        "expected_layout_revision": observed["layout_revision"],
        "expected_window_handle": window["window_handle"],
        "expected_process_id": window["process_id"],
        "expected_process_generation": window["process_generation"],
        "expected_workspace": window["workspace"],
        "expected_dpi": window["dpi"],
        "expected_focus": observed["focused_control"],
    });

    // The pinned target still clicks.
    assert!(matches!(
        adapter
            .invoke(&call("desktop.click_coordinates", stale_click.clone()))
            .unwrap(),
        AdapterOutcome::Completed { .. }
    ));
    assert_eq!(fixture.borrow().coordinate_clicks(), 1);

    // The process restarts: the old target is refused and no click lands.
    fixture.borrow_mut().restart_process();
    match adapter
        .invoke(&call("desktop.click_coordinates", stale_click))
        .unwrap()
    {
        AdapterOutcome::Blocked { reason } => {
            assert!(reason.contains("identity") || reason.contains("stale"), "{reason}")
        }
        other => panic!("expected a blocked outcome, got {other:?}"),
    }
    assert_eq!(
        fixture.borrow().coordinate_clicks(),
        1,
        "a stale target must never be clicked"
    );
}

/// AC10 — the persistent Edge profile keeps the login across a restart, a
/// second owner is refused, and an expired session reports needs_login. Stable
/// and beta never share a profile root.
#[test]
fn test_ac10_edge_persistent_profile_single_owner() {
    // WP01 channel layouts give each channel its own Edge profile namespace.
    let stable = ChannelLayout::for_channel(ChannelKind::Stable, "D:/wind");
    let beta = ChannelLayout::for_channel(ChannelKind::Beta, "D:/wind");
    assert_ne!(stable.browser_profile_root, beta.browser_profile_root);
    assert!(stable.separation_from(&beta).separated);

    let dir = tempfile::tempdir().unwrap();
    {
        let profile = wind_integration_browser::EdgeProfile::open(dir.path(), "task-1").unwrap();
        profile.login(Some(10_000)).unwrap();

        // A second task cannot steal the same persistent profile.
        match wind_integration_browser::EdgeProfile::open(dir.path(), "task-2") {
            Err(wind_integration_browser::ProfileError::Busy { owner, .. }) => {
                assert_eq!(owner, "task-1")
            }
            other => panic!("expected a busy profile, got {other:?}"),
        }
    }

    // Restart: the lock is released and the session survives in the profile.
    let reopened = wind_integration_browser::EdgeProfile::open(dir.path(), "task-2").unwrap();
    assert!(!reopened.needs_login(9_000).unwrap());
    reopened.expire().unwrap();
    assert!(reopened.needs_login(9_000).unwrap());
    // Re-login restores the session within the same profile.
    reopened.login(None).unwrap();
    assert!(!reopened.needs_login(9_000).unwrap());
}

/// FND-07 — `Type` carries its content, and a download validates its path and
/// produces a receipt whose digest matches the bytes on disk.
#[test]
fn test_browser_type_with_text_content_and_download_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = Rc::new(RefCell::new(FixtureBrowser::seed()));
    let mut adapter =
        BrowserAdapter::new(Box::new(SharedBrowser::new(fixture.clone())))
            .with_download_policy(DownloadPolicy::scoped(dir.path(), &["json"]));

    let observed = completed_payload(
        adapter
            .invoke(&call("browser.observe", json!({})))
            .unwrap(),
    );
    let revision = observed["document_revision"].clone();
    let frame = observed["frame_id"].clone();

    // Type carries the exact content to enter.
    let typed = adapter
        .invoke(&call(
            "browser.interact",
            json!({
                "request_id": "req-type",
                "selector": "#name",
                "frame_id": frame,
                "document_revision": revision,
                "action": "type",
                "text": "Wind Agent"
            }),
        ))
        .unwrap();
    assert!(matches!(typed, AdapterOutcome::Completed { .. }));
    assert_eq!(fixture.borrow().typed_text("#name"), Some("Wind Agent"));

    // A download inside the scoped root yields a real receipt.
    let downloaded = completed_payload(
        adapter
            .invoke(&call(
                "browser.download",
                json!({"url": "https://fixture.local/report.json", "dest": "report.json"}),
            ))
            .unwrap(),
    );
    let receipt = &downloaded["download_receipt"];
    assert_eq!(receipt["status"], "COMPLETED");
    let dest = dir.path().join("report.json");
    let bytes = std::fs::read(&dest).expect("the download wrote a real file");
    assert_eq!(receipt["bytes"].as_u64().unwrap(), bytes.len() as u64);
    assert_eq!(receipt["sha256"].as_str().unwrap(), sha256_hex(&bytes));
    assert_eq!(receipt["dest"].as_str().unwrap(), dest.to_string_lossy().as_ref());

    // A path outside the scoped root is refused before any write.
    let error = adapter
        .invoke(&call(
            "browser.download",
            json!({"url": "https://fixture.local/escape.json", "dest": "../escape.json"}),
        ))
        .unwrap_err();
    assert!(matches!(error, AdapterError::Invalid(_)));
    assert!(!dir.path().parent().unwrap().join("escape.json").exists());
}

/// Secrets (cookies, session tokens) never reach an observation payload.
#[test]
fn test_observation_redacts_secrets() {
    let mut adapter = BrowserAdapter::new(Box::new(FixtureBrowser::seed()));
    let payload = completed_payload(
        adapter
            .invoke(&call("browser.observe", json!({})))
            .unwrap(),
    );
    let serialized = payload.to_string();
    assert!(!serialized.contains("SECRET123"), "{serialized}");
    assert!(!serialized.contains("COOKIE456"), "{serialized}");
    assert_eq!(payload["trust"], "UNTRUSTED");
    assert_eq!(payload["contains_untrusted_instructions"], json!(true));
}
