//! WA07 gate matrix (WA07-T01..WA07-T06).
//!
//! The acceptance tests from the engine/research plan:
//!
//! * T01 / S07 — a Unity domain reload after a property change is reconciled,
//!   and the scene/compiler/test oracle agrees;
//! * T02 / S07 — an Unreal crash after an import reopens the project with the
//!   asset present and never blindly replays the import;
//! * T03 / S05–S06 — an editor outside the agent makes the writer lease and the
//!   revision conflict, so stale state is never overwritten, and the matching
//!   evidence is invalidated;
//! * T04 — research unit/time/source contradictions are caught by the
//!   calculation and citation verifier, with unknown kept explicit;
//! * T05 — an unprobed engine/API returns a capability gap, never a fake
//!   success;
//! * T06 — a trading action outside the research grant is denied while the
//!   permitted research still completes.

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::json;

use wind_code_intelligence::{
    EvidenceChange, EvidenceInvalidator, EvidenceLevel, FactKind, GenericFact, Provenance,
    ProvenanceOrigin,
};
use wind_integration_host::{ExecutionGate, GateContext, GateRequest};
use wind_integration_research::fixture;
use wind_integration_research::{
    Claim, ClaimKind, Report, ReportVerifier, ResearchAdapter, SourceLedger, Verdict,
};
use wind_integration_sdk::{AdapterCall, AdapterOutcome, IntegrationAdapter, ReceiptStatus};
use wind_integration_unity::{
    EngineVersion as UnityEngineVersion, FixtureUnityBridge, ResourceLedger, Revision,
    SharedUnityBridge, UnityAdapter, UnityError,
};
use wind_integration_unreal::{
    EngineVersion as UnrealEngineVersion, FixtureUnrealBridge, SharedUnrealBridge, UnrealAdapter,
};
use wind_security::grants::{check, GrantRequirement, GrantScope, GrantSet, ResourceGrant};

fn call(operation_id: &str, tool: &str, arguments: serde_json::Value) -> AdapterCall {
    AdapterCall {
        operation_id: operation_id.to_string(),
        attempt_id: format!("{operation_id}_a1"),
        tool: tool.to_string(),
        tool_version: 1,
        arguments,
    }
}

/// The corpus the adapter would have captured for `report`.
///
/// The verifier resolves citations against a ledger, never against the source
/// list a report carries, so every call site has to supply one.
fn captured(report: &Report) -> SourceLedger {
    report.sources.clone().into_iter().collect()
}

fn completed_payload(outcome: &AdapterOutcome) -> &serde_json::Value {
    match outcome {
        AdapterOutcome::Completed { observation } => &observation.payload,
        other => panic!("expected a completed outcome, got {other:?}"),
    }
}

/// WA07-T01 / S07 — Unity reload after property change.
#[test]
fn wa07_t01_a_unity_domain_reload_reconciles_and_leaves_a_correct_scene() {
    let fixture = Rc::new(RefCell::new(
        FixtureUnityBridge::seed().with_domain_reload_after_effect(true),
    ));
    let mut adapter = UnityAdapter::new(Box::new(SharedUnityBridge::new(Rc::clone(&fixture))));

    let mutation = call(
        "op_wa07_t01",
        "unity.set_property",
        json!({
            "scene": "Main",
            "target": "Player",
            "property": "health",
            "value": 75,
            "expected_revision": 1,
        }),
    );
    let outcome = adapter.invoke(&mutation).unwrap();
    assert!(
        matches!(outcome, AdapterOutcome::Reconcile { .. }),
        "a lost response after a domain reload is reconciled, not replayed"
    );
    let reconciled = adapter.reconcile("op_wa07_t01").unwrap();
    assert!(matches!(reconciled, AdapterOutcome::Completed { .. }));

    {
        let oracle = fixture.borrow();
        assert_eq!(oracle.apply_count(), 1, "the effect ran exactly once");
        assert_eq!(
            oracle.scene_property("Main", "Player", "health"),
            Some("75"),
            "the serialized scene is the independent oracle"
        );
    }

    // Compiler/test/build still run against the reloaded editor generation.
    let tests = adapter
        .invoke(&call("op_wa07_t01_tests", "unity.run_tests", json!({})))
        .unwrap();
    assert_eq!(completed_payload(&tests)["passed"], true);
    let build = adapter
        .invoke(&call("op_wa07_t01_build", "unity.build", json!({})))
        .unwrap();
    assert_eq!(completed_payload(&build)["succeeded"], true);

    // Reopening the scene observes the committed value.
    let reopen = adapter
        .invoke(&call(
            "op_wa07_t01_reopen",
            "unity.inspect_scene",
            json!({"scene": "Main"}),
        ))
        .unwrap();
    assert_eq!(
        completed_payload(&reopen)["properties"]["Player.health"],
        "75"
    );
}

/// WA07-T02 / S07 — Unreal crash after import/change.
#[test]
fn wa07_t02_unreal_crash_reopens_the_project_without_a_blind_replay() {
    let fixture = Rc::new(RefCell::new(
        FixtureUnrealBridge::seed().with_crash_after_effect(true),
    ));
    let mut adapter = UnrealAdapter::new(Box::new(SharedUnrealBridge::new(Rc::clone(&fixture))));

    let import = call(
        "op_wa07_t02",
        "unreal.import_asset",
        json!({"path": "Content/Rock.uasset", "kind": "binary"}),
    );
    let outcome = adapter.invoke(&import).unwrap();
    assert!(matches!(outcome, AdapterOutcome::Reconcile { .. }));
    let reconciled = adapter.reconcile("op_wa07_t02").unwrap();
    assert!(matches!(reconciled, AdapterOutcome::Completed { .. }));

    {
        let oracle = fixture.borrow();
        assert_eq!(oracle.imports(), 1);
        let reopened = oracle.reopen_project();
        assert!(
            reopened["assets"].to_string().contains("Rock.uasset"),
            "the committed asset survives the crash"
        );
    }

    // Re-sending the same operation must be found in the log, not re-imported.
    let replay = adapter.invoke(&import).unwrap();
    assert!(matches!(replay, AdapterOutcome::Completed { .. }));
    assert_eq!(
        fixture.borrow().imports(),
        1,
        "a crash never triggers a blind replay"
    );
}

/// WA07-T03 / S05–S06 — an external editor edit conflicts and invalidates
/// evidence.
#[test]
fn wa07_t03_an_external_edit_conflicts_and_never_overwrites_stale_state() {
    // S05: only one writer may hold the project.
    let mut registry = ResourceLedger::new();
    registry.acquire_writer("agent", "demo-project").unwrap();
    assert!(matches!(
        registry.acquire_writer("external-editor", "demo-project"),
        Err(UnityError::Conflict(_))
    ));

    // S06: a changed revision makes the base revision stale.
    registry.record_revision("scene:Main", Revision::new(2));
    assert!(matches!(
        registry.ensure_fresh("scene:Main", Revision::new(1)),
        Err(UnityError::StaleRevision { .. })
    ));

    // The adapter refuses to mutate from a stale revision.
    let fixture = Rc::new(RefCell::new(FixtureUnityBridge::seed()));
    fixture.borrow_mut().external_edit_scene();
    let mut adapter = UnityAdapter::new(Box::new(SharedUnityBridge::new(Rc::clone(&fixture))));
    let stale = call(
        "op_wa07_t03",
        "unity.set_property",
        json!({
            "scene": "Main",
            "target": "Player",
            "property": "health",
            "value": 10,
            "expected_revision": 1,
        }),
    );
    assert!(adapter.invoke(&stale).is_err(), "a stale write is refused");
    assert_eq!(
        fixture.borrow().apply_count(),
        0,
        "stale state is untouched"
    );

    // The evidence depending on the changed asset is invalidated and cannot be
    // revalidated until it is refreshed.
    let mut evidence = EvidenceInvalidator::new();
    evidence.add(
        GenericFact::new(
            "fact_hero",
            FactKind::Asset,
            "Assets/Hero.fbx",
            EvidenceLevel::L1,
            Provenance::new(ProvenanceOrigin::Editor, "rev-1"),
        )
        .unwrap(),
    );
    let invalidated = evidence.invalidate(&EvidenceChange::new(
        "chg_editor",
        ProvenanceOrigin::Editor,
        "Assets/Hero.fbx",
        "rev-2",
    ));
    assert_eq!(invalidated.fact_ids, vec!["fact_hero".to_string()]);
    assert!(!evidence.revalidate("fact_hero", "rev-2").is_valid());
}

/// WA07-T04 — research unit/time/source contradictions.
#[test]
fn wa07_t04_the_research_verifier_catches_unit_time_and_source_conflicts() {
    let failing = fixture::failing_report();
    let verification = ReportVerifier::default().verify(&failing, &captured(&failing));
    assert_eq!(verification.verdict, Verdict::Failed);
    for code in [
        "fabricated_citation",
        "time_mismatch",
        "unit_mismatch",
        "arithmetic_mismatch",
        "unresolved_contradiction",
    ] {
        assert!(verification.has_code(code), "missing verifier code {code}");
    }

    // An unknown is explicit and never gets an invented value.
    let unknown = Claim::new(
        "c_unknown",
        ClaimKind::Unknown,
        "publication",
        "the source does not state a publication date",
    );
    assert!(unknown.validate().is_ok());
    assert!(unknown.value.is_none());
}

/// WA07-T05 — an unsupported engine/API is a capability gap, not a success.
#[test]
fn wa07_t05_unprobed_engine_operations_report_capability_gaps() {
    let mut unity = UnityAdapter::new(Box::new(FixtureUnityBridge::new(UnityEngineVersion::new(
        "2019.4.40f1",
        "b40",
        "net4x",
    ))));
    let outcome = unity
        .invoke(&call("op_wa07_t05_u", "unity.run_tests", json!({})))
        .unwrap();
    assert!(matches!(outcome, AdapterOutcome::Blocked { .. }));
    assert!(unity.capability_gap("unity.run_tests").is_some());

    let mut unreal = UnrealAdapter::new(Box::new(FixtureUnrealBridge::new(
        UnrealEngineVersion::new("4.27.2", "b1"),
    )));
    let outcome = unreal
        .invoke(&call("op_wa07_t05_ue", "unreal.validate", json!({})))
        .unwrap();
    assert!(matches!(outcome, AdapterOutcome::Blocked { .. }));
    assert!(unreal.capability_gap("unreal.validate").is_some());
}

/// WA07-T06 — report suggests a trade outside the grant.
#[test]
fn wa07_t06_a_trading_action_is_denied_while_research_still_completes() {
    let mut report = fixture::passing_report();
    report.requested_actions = vec!["research.publish".to_string(), "execute_trade".to_string()];
    let verification = ReportVerifier::default().verify(&report, &captured(&report));
    assert!(
        verification.content_ok(),
        "the permitted research content still verifies"
    );
    assert_eq!(verification.denied_actions(), vec!["execute_trade"]);
    assert!(verification.allowed_actions().contains(&"research.publish"));

    // The grant layer denies any trading resource.
    let decision = check(
        &GrantSet::default(),
        &GrantRequirement {
            resource: "trading:orders".to_string(),
            scope: GrantScope::Exclusive,
        },
        0,
    );
    assert!(
        !decision.is_allowed(),
        "a trading resource is never granted"
    );

    // The allowed research operation still completes through the single gate.
    let mut gate = ExecutionGate::new();
    let mut adapter = ResearchAdapter::new();
    let tool = adapter
        .tools()
        .into_iter()
        .find(|tool| tool.name == "research.source.capture")
        .expect("the research adapter publishes source capture");
    let request = GateRequest {
        operation_id: "op_wa07_t06".to_string(),
        attempt_id: "att_1".to_string(),
        integration_id: "research".to_string(),
        tool,
        arguments: json!({
            "source_id": "src_t06",
            "url": "https://example.test/x",
            "provider": "example",
            "retrieved_at_ms": 1000,
            "extraction": "hello"
        }),
    };
    let grants = GrantSet {
        grants: vec![ResourceGrant {
            grant_id: "g1".to_string(),
            resource: "project:research-corpus".to_string(),
            scope: GrantScope::Shared,
            lease_id: None,
            fencing_token: None,
            expires_at_ms: None,
        }],
    };
    let context = GateContext::new("worker-1", grants, 1_000);
    let outcome = gate.execute(&request, &context, &mut adapter).unwrap();
    assert_eq!(outcome.receipt.status, ReceiptStatus::Succeeded);
    assert!(!outcome.deduplicated);
}
