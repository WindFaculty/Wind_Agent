//! WA05-T04 / WA05-T06: desktop reobserve-before-click and interaction fencing.

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::json;

use wind_integration_desktop::{DesktopAdapter, FixtureDesktopBridge, SharedDesktop};
use wind_integration_host::{
    GateContext, GateError, HostError, IntegrationHost, PluginManifest, ResourceLimits,
};
use wind_integration_sdk::{ReceiptStatus, PROTOCOL_VERSION};
use wind_security::grants::{GrantScope, GrantSet, ResourceGrant};

fn manifest() -> PluginManifest {
    PluginManifest {
        plugin_id: "desktop".to_string(),
        version: "1.0.0".to_string(),
        protocol_version: PROTOCOL_VERSION,
        capabilities: vec!["desktop".to_string()],
        max_frame_bytes: 8_192,
        max_queue_depth: 16,
        deadline_ms: 15_000,
        resource_limits: ResourceLimits::default(),
        identity: "ins_desktop".to_string(),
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

fn fixture_host(fixture: Rc<RefCell<FixtureDesktopBridge>>) -> IntegrationHost {
    let mut host = IntegrationHost::new();
    host.register_adapter(
        manifest(),
        Box::new(DesktopAdapter::new(Box::new(SharedDesktop::new(fixture)))),
    )
    .unwrap();
    host
}

fn click_arguments(observation: &serde_json::Value) -> serde_json::Value {
    json!({
        "control": "Body",
        "expected_revision": observation["revision"],
        "expected_layout_revision": observation["layout_revision"],
        "expected_window_handle": observation["window"]["window_handle"],
        "expected_process_id": observation["window"]["process_id"],
        "expected_dpi": observation["window"]["dpi"],
        "expected_focus": observation["focused_control"],
    })
}

#[test]
fn wa05_t04_a_changed_environment_reobserves_instead_of_clicking() {
    let fixture = Rc::new(RefCell::new(FixtureDesktopBridge::seed()));
    let mut host = fixture_host(fixture.clone());
    let context = GateContext::new(
        "w1",
        grant("desktop:fixture-app", GrantScope::Exclusive),
        1_000,
    );

    let observed = host
        .dispatch(
            "desktop.observe",
            1,
            json!({}),
            &context,
            "op_obs",
            "att_obs",
        )
        .unwrap();
    let stale = click_arguments(&observed.output);

    // Focus/DPI/layout change after the observation.
    fixture.borrow_mut().mutate_environment();

    let error = host
        .dispatch(
            "desktop.click_coordinates",
            1,
            stale,
            &context,
            "op_click_stale",
            "att_click_stale",
        )
        .unwrap_err();
    assert!(matches!(
        error,
        HostError::Gate(GateError::EnvironmentChanged(_))
    ));
    assert_eq!(
        fixture.borrow().coordinate_clicks(),
        0,
        "stale coordinates must never be clicked"
    );

    // Reobserve, then the click is safe.
    let fresh = host
        .dispatch(
            "desktop.observe",
            1,
            json!({}),
            &context,
            "op_obs2",
            "att_obs2",
        )
        .unwrap();
    let outcome = host
        .dispatch(
            "desktop.click_coordinates",
            1,
            click_arguments(&fresh.output),
            &context,
            "op_click_fresh",
            "att_click_fresh",
        )
        .unwrap();
    assert_eq!(outcome.receipt.status, ReceiptStatus::Succeeded);
    assert_eq!(fixture.borrow().coordinate_clicks(), 1);
}

#[test]
fn wa05_t06_two_workers_cannot_hold_the_desktop_interaction_lease() {
    let fixture = Rc::new(RefCell::new(FixtureDesktopBridge::seed()));
    let mut host = fixture_host(fixture.clone());

    let first = GateContext::new(
        "worker-1",
        grant("desktop:fixture-app", GrantScope::Exclusive),
        1_000,
    );
    let held = host
        .dispatch(
            "desktop.watch_document",
            1,
            json!({}),
            &first,
            "op_watch1",
            "att_watch1",
        )
        .unwrap();
    assert!(
        held.retained_leases,
        "a long-running effect keeps occupancy"
    );

    let second = GateContext::new(
        "worker-2",
        grant("desktop:fixture-app", GrantScope::Exclusive),
        1_000,
    );
    let error = host
        .dispatch(
            "desktop.watch_document",
            1,
            json!({}),
            &second,
            "op_watch2",
            "att_watch2",
        )
        .unwrap_err();
    assert!(matches!(
        error,
        HostError::Gate(GateError::ResourceConflict(_))
    ));

    // Releasing the first owner lets the second acquire the interaction lease.
    host.release("op_watch1").unwrap();
    let outcome = host
        .dispatch(
            "desktop.watch_document",
            1,
            json!({}),
            &second,
            "op_watch2b",
            "att_watch2b",
        )
        .unwrap();
    assert_eq!(outcome.receipt.status, ReceiptStatus::Succeeded);
}
