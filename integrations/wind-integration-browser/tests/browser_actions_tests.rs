//! FX07-W2: browser actions and safe navigation, exercised through the public
//! `wind-integration-browser` surface only.
//!
//! 1. `test_safe_navigation_advances_document_revision` — an allowed navigation
//!    advances the document revision and updates the observed URL/title, while
//!    invalid schemes and broken targets fail closed without moving the tab;
//! 2. `test_interact_click_and_fill_text_with_selector_validation` — typing and
//!    clicking succeed for present selectors, a stale scope returns
//!    `BrowserError::StaleSelector`, and an unknown selector returns
//!    `BrowserError::SelectorNotFound`;
//! 3. `test_idempotent_vs_non_idempotent_form_submit_reconciliation` — reads are
//!    idempotent, a non-idempotent submit that loses its response is reconciled
//!    through the oracle without a duplicate submit;
//! 4. `test_controlled_download_policy_blocks_traversal` — the download policy
//!    accepts in-root filenames and refuses `../` traversal, foreign absolute
//!    paths, disallowed extensions, and empty destinations.

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::{json, Value};

use wind_integration_browser::{
    reconcile_submit, BrowserAdapter, BrowserBackend, BrowserError, DownloadPolicy,
    DownloadPolicyError, FixtureBrowser, InteractAction, OracleState, Selector, SharedBrowser,
};
use wind_integration_sdk::{AdapterCall, AdapterError, AdapterOutcome, IntegrationAdapter};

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

#[test]
fn test_safe_navigation_advances_document_revision() {
    let fixture = Rc::new(RefCell::new(FixtureBrowser::seed()));
    let mut adapter = BrowserAdapter::new(Box::new(SharedBrowser::new(fixture.clone())));

    let initial = completed_payload(adapter.invoke(&call("browser.observe", json!({}))).unwrap());
    assert_eq!(initial["document_revision"], json!(1));
    assert_eq!(initial["url"], json!("https://fixture.local/form"));
    let initial_title = initial["title"].as_str().unwrap().to_string();

    // An allowed navigation advances the revision and updates the observed
    // URL and title.
    let next = completed_payload(
        adapter
            .invoke(&call(
                "browser.navigate",
                json!({"url": "https://fixture.local/dashboard"}),
            ))
            .unwrap(),
    );
    assert_eq!(next["url"], json!("https://fixture.local/dashboard"));
    assert_eq!(next["document_revision"], json!(2));
    assert_ne!(
        next["title"].as_str().unwrap(),
        initial_title,
        "the observed title must reflect the new document"
    );
    assert_eq!(next["title"], json!("FixtureForm: dashboard"));

    // A second allowed navigation advances the revision again.
    let third = completed_payload(
        adapter
            .invoke(&call(
                "browser.navigate",
                json!({"url": "https://fixture.local/reports"}),
            ))
            .unwrap(),
    );
    assert_eq!(third["document_revision"], json!(3));
    assert_eq!(third["url"], json!("https://fixture.local/reports"));

    // Invalid schemes and broken targets fail closed: an error, no new
    // revision, and the tab stays on the last safe page.
    for bad in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "https://",
        "   ",
    ] {
        let error = adapter
            .invoke(&call("browser.navigate", json!({"url": bad})))
            .unwrap_err();
        assert!(
            matches!(error, AdapterError::Invalid(_)),
            "expected {bad:?} to be refused, got {error:?}"
        );
    }
    assert_eq!(
        fixture.borrow().document_revision(),
        3,
        "a refused navigation must not advance the revision"
    );
    assert_eq!(
        fixture.borrow().observe_state().url,
        "https://fixture.local/reports"
    );

    // The backend reports the fail-closed navigation as a typed error too.
    let mut backend = FixtureBrowser::seed();
    assert!(matches!(
        backend.navigate("javascript:void(0)"),
        Err(BrowserError::Navigation(_))
    ));
    assert!(matches!(
        backend.navigate("https://"),
        Err(BrowserError::Navigation(_))
    ));
    assert_eq!(backend.document_revision(), 1);
}

#[test]
fn test_interact_click_and_fill_text_with_selector_validation() {
    let fixture = Rc::new(RefCell::new(FixtureBrowser::seed()));
    let mut adapter = BrowserAdapter::new(Box::new(SharedBrowser::new(fixture.clone())));

    // Typing carries the exact content into the matching element.
    let typed = adapter
        .invoke(&call(
            "browser.interact",
            json!({
                "request_id": "req-type",
                "selector": "#name",
                "frame_id": "frame-main",
                "document_revision": 1,
                "action": "type",
                "text": "Wind Agent"
            }),
        ))
        .unwrap();
    assert!(matches!(typed, AdapterOutcome::Completed { .. }));
    assert_eq!(fixture.borrow().typed_text("#name"), Some("Wind Agent"));

    // Clicking a present element succeeds.
    let clicked = adapter
        .invoke(&call(
            "browser.interact",
            json!({
                "request_id": "req-click",
                "selector": "#submit",
                "frame_id": "frame-main",
                "document_revision": 1,
                "action": "click"
            }),
        ))
        .unwrap();
    assert!(matches!(clicked, AdapterOutcome::Completed { .. }));
    assert_eq!(fixture.borrow().interact_count(), 2);

    // Backend-level validation distinguishes a stale scope from a selector the
    // current document does not contain.
    let mut backend = FixtureBrowser::seed();
    let stale = Selector::new("#submit", "frame-main", 99);
    assert!(matches!(
        backend.interact(&stale, &InteractAction::Click),
        Err(BrowserError::StaleSelector { .. })
    ));
    let stale_frame = Selector::new("#name", "frame-other", 1);
    assert!(matches!(
        backend.interact(&stale_frame, &InteractAction::Click),
        Err(BrowserError::StaleSelector { .. })
    ));
    let unknown = Selector::new("#does-not-exist", "frame-main", 1);
    assert!(matches!(
        backend.interact(&unknown, &InteractAction::Click),
        Err(BrowserError::SelectorNotFound { .. })
    ));
    assert_eq!(
        backend.interact_count(),
        0,
        "a rejected selector must not produce an interaction"
    );

    // Through the adapter: a stale scope triggers a safe reobserve instead of
    // acting on the old document...
    let stale_outcome = adapter
        .invoke(&call(
            "browser.interact",
            json!({
                "request_id": "req-stale",
                "selector": "#name",
                "frame_id": "frame-main",
                "document_revision": 99,
                "action": "click"
            }),
        ))
        .unwrap();
    assert!(matches!(stale_outcome, AdapterOutcome::Reobserve { .. }));

    // ...while an unknown selector is a typed failure.
    let unknown_error = adapter
        .invoke(&call(
            "browser.interact",
            json!({
                "request_id": "req-unknown",
                "selector": "#does-not-exist",
                "frame_id": "frame-main",
                "document_revision": 1,
                "action": "click"
            }),
        ))
        .unwrap_err();
    assert!(matches!(unknown_error, AdapterError::Invalid(_)));
    assert_eq!(fixture.borrow().interact_count(), 2);
}

#[test]
fn test_idempotent_vs_non_idempotent_form_submit_reconciliation() {
    let fixture = Rc::new(RefCell::new(FixtureBrowser::seed()));
    let mut adapter = BrowserAdapter::new(Box::new(SharedBrowser::new(fixture.clone())));

    // Reads are idempotent: repeating an observation changes no state.
    let first = completed_payload(adapter.invoke(&call("browser.observe", json!({}))).unwrap());
    let second = completed_payload(adapter.invoke(&call("browser.observe", json!({}))).unwrap());
    assert_eq!(first["document_revision"], second["document_revision"]);
    assert_eq!(fixture.borrow().submit_attempts(), 0);

    // A non-idempotent submit commits server-side and then loses its response;
    // the adapter must hand the gate a reconcile instruction, never a retry.
    let outcome = adapter
        .invoke(&call(
            "browser.submit",
            json!({
                "request_id": "ext_submit_1",
                "selector": "#form",
                "frame_id": "frame-main",
                "document_revision": 1,
                "fields": {"name": "wind"}
            }),
        ))
        .unwrap();
    match outcome {
        AdapterOutcome::Reconcile {
            external_operation_id,
            ..
        } => assert_eq!(external_operation_id, "ext_submit_1"),
        other => panic!("expected a reconcile outcome, got {other:?}"),
    }
    assert_eq!(fixture.borrow().submit_attempts(), 1);

    // Reconciliation consults the server oracle and confirms the commit, without
    // ever clicking/submitting a second time.
    {
        let borrow = fixture.borrow();
        assert!(matches!(
            reconcile_submit(&*borrow, "ext_submit_1"),
            OracleState::Committed { .. }
        ));
        assert!(matches!(
            reconcile_submit(&*borrow, "ext_absent"),
            OracleState::Absent
        ));
    }
    assert_eq!(
        fixture.borrow().submit_attempts(),
        1,
        "reconcile must not resubmit"
    );

    // The adapter's reconcile path reports the committed external operation.
    let reconciled = adapter.reconcile("ext_submit_1").unwrap();
    match reconciled {
        AdapterOutcome::Completed { observation } => {
            assert_eq!(
                observation.external_operation_id.as_deref(),
                Some("ext_submit_1")
            );
            assert_eq!(observation.payload["reconciled"], json!(true));
            assert_eq!(observation.revisions, vec!["server_revision:2".to_string()]);
        }
        other => panic!("expected completion after reconcile, got {other:?}"),
    }
    assert_eq!(
        fixture.borrow().submit_attempts(),
        1,
        "a crash + reconcile must not double-submit"
    );
}

#[test]
fn test_controlled_download_policy_blocks_traversal() {
    let dir = tempfile::tempdir().unwrap();
    let policy = DownloadPolicy::scoped(dir.path(), &["json", "pdf"]);

    // Valid filenames inside the download directory are accepted and resolve
    // inside the root.
    let ok = policy.validate("report.json").unwrap();
    assert!(ok.starts_with(dir.path()));
    assert_eq!(ok, dir.path().join("report.json"));
    let nested = policy.validate("nested/report.pdf").unwrap();
    assert!(nested.starts_with(dir.path()));
    // An absolute path that is already inside the root is fine too.
    let absolute_inside = dir.path().join("archive.json");
    assert_eq!(
        policy.validate(absolute_inside.to_str().unwrap()).unwrap(),
        absolute_inside
    );

    // Parent-directory traversal is refused.
    assert!(matches!(
        policy.validate("../escape.json"),
        Err(DownloadPolicyError::EscapesRoot { .. })
    ));
    assert!(matches!(
        policy.validate("nested/../../escape.json"),
        Err(DownloadPolicyError::EscapesRoot { .. })
    ));

    // Absolute foreign paths are refused.
    assert!(matches!(
        policy.validate("D:/elsewhere/report.json"),
        Err(DownloadPolicyError::EscapesRoot { .. })
    ));
    #[cfg(windows)]
    assert!(matches!(
        policy.validate("C:/Windows/System32/evil.json"),
        Err(DownloadPolicyError::EscapesRoot { .. })
    ));

    // Disallowed extensions and empty destinations are refused.
    assert!(matches!(
        policy.validate("payload.exe"),
        Err(DownloadPolicyError::DisallowedExtension { .. })
    ));
    assert!(matches!(
        policy.validate("   "),
        Err(DownloadPolicyError::Empty)
    ));

    // End to end: the adapter validates the destination against the policy,
    // writes inside the root, and refuses traversal before touching the disk.
    let fixture = Rc::new(RefCell::new(FixtureBrowser::seed()));
    let mut adapter = BrowserAdapter::new(Box::new(SharedBrowser::new(fixture)))
        .with_download_policy(DownloadPolicy::scoped(dir.path(), &["json"]));

    let payload = completed_payload(
        adapter
            .invoke(&call(
                "browser.download",
                json!({"url": "https://fixture.local/report.json", "dest": "report.json"}),
            ))
            .unwrap(),
    );
    assert_eq!(payload["download_receipt"]["status"], json!("COMPLETED"));
    assert!(dir.path().join("report.json").exists());

    let error = adapter
        .invoke(&call(
            "browser.download",
            json!({"url": "https://fixture.local/escape.json", "dest": "../escape.json"}),
        ))
        .unwrap_err();
    assert!(matches!(error, AdapterError::Invalid(_)));
    assert!(!dir.path().parent().unwrap().join("escape.json").exists());
}
