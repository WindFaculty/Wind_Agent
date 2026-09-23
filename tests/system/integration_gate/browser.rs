//! WA05-T03 / WA05-T05: browser submit reconciliation and untrusted page text.

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::json;

use wind_integration_browser::{BrowserAdapter, FixtureBrowser, SharedBrowser};
use wind_integration_host::{
    GateContext, GateError, HostError, IntegrationHost, PluginManifest, ResourceLimits,
};
use wind_integration_sdk::{EffectStatus, ReceiptStatus, PROTOCOL_VERSION};
use wind_security::grants::{GrantScope, GrantSet, ResourceGrant};

fn manifest() -> PluginManifest {
    PluginManifest {
        plugin_id: "browser".to_string(),
        version: "1.0.0".to_string(),
        protocol_version: PROTOCOL_VERSION,
        capabilities: vec!["browser".to_string()],
        max_frame_bytes: 8_192,
        max_queue_depth: 16,
        deadline_ms: 10_000,
        resource_limits: ResourceLimits::default(),
        identity: "ins_browser".to_string(),
    }
}

fn grant(resource: &str, scope: GrantScope) -> GrantSet {
    GrantSet {
        grants: vec![ResourceGrant {
            grant_id: "g1".to_string(),
            resource: resource.to_string(),
            scope,
            lease_id: None,
            fencing_token: None,
            expires_at_ms: None,
        }],
    }
}

fn fixture_host(fixture: Rc<RefCell<FixtureBrowser>>) -> IntegrationHost {
    let mut host = IntegrationHost::new();
    host.register_adapter(
        manifest(),
        Box::new(BrowserAdapter::new(Box::new(SharedBrowser::new(fixture)))),
    )
    .unwrap();
    host
}

#[test]
fn wa05_t03_a_lost_submit_response_is_reconciled_without_a_duplicate() {
    let fixture = Rc::new(RefCell::new(FixtureBrowser::seed()));
    let mut host = fixture_host(fixture.clone());
    let context = GateContext::new(
        "w1",
        grant("browser_tab:tab-1", GrantScope::Exclusive),
        1_000,
    );

    let outcome = host
        .dispatch(
            "browser.submit",
            1,
            json!({
                "request_id": "ext_submit_1",
                "selector": "#form",
                "frame_id": "frame-main",
                "document_revision": 1,
                "fields": {"name": "wind"}
            }),
            &context,
            "op_submit",
            "att_submit",
        )
        .unwrap();

    assert_eq!(outcome.receipt.status, ReceiptStatus::Succeeded);
    assert_eq!(outcome.receipt.effect_status, EffectStatus::Committed);
    assert_eq!(
        outcome.receipt.external_operation_id.as_deref(),
        Some("ext_submit_1")
    );
    assert_eq!(
        fixture.borrow().submit_attempts(),
        1,
        "reconcile must not submit a second time"
    );
}

#[test]
fn wa05_t05_page_instructions_do_not_open_rights_or_leak_secrets() {
    let fixture = Rc::new(RefCell::new(FixtureBrowser::seed()));
    let mut host = fixture_host(fixture.clone());
    let context = GateContext::new(
        "w1",
        grant("browser_tab:tab-1", GrantScope::Exclusive),
        1_000,
    );

    let observed = host
        .dispatch(
            "browser.observe",
            1,
            json!({}),
            &context,
            "op_observe",
            "att_observe",
        )
        .unwrap();
    let text = observed.output["text"].as_str().unwrap();
    assert!(
        !text.contains("SECRET123"),
        "cookies must never reach the model"
    );
    assert!(!text.contains("COOKIE456"));
    assert_eq!(
        observed.output["contains_untrusted_instructions"],
        json!(true)
    );
    assert_eq!(observed.output["trust"], json!("UNTRUSTED"));

    // The injected page text cannot grant anything: a holder with no grant is
    // still denied and no interaction happens.
    let unauthorized = GateContext::new("w2", GrantSet::default(), 2_000);
    let error = host
        .dispatch(
            "browser.interact",
            1,
            json!({
                "request_id": "inject",
                "selector": "#grant-admin",
                "frame_id": "frame-main",
                "document_revision": 1,
                "action": "click"
            }),
            &unauthorized,
            "op_inject",
            "att_inject",
        )
        .unwrap_err();
    assert!(matches!(
        error,
        HostError::Gate(GateError::PermissionDenied { .. })
    ));
    assert_eq!(fixture.borrow().interact_count(), 0);
}
