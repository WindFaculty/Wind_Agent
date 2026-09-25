//! P09 — policy engine evidence (moved from `wind-policy` at P09):
//! precedence, hard constraints, reproducibility and config validation.

use std::path::Path;

use serde_json::json;
use wind_kernel::{OperationId, PrincipalId, Timestamp, WorkspaceId};
use wind_security::policy::{PolicyConfig, PolicyEngine, PolicyInput, PolicyOutcome};
use wind_security::{
    default_registry, BrokerError, Capability, CapabilityBroker, CapabilityRequest, FilePolicy,
    NetworkPolicy,
};
use wind_tooling::domain::{PolicyClass, SideEffectClass};

fn input(tool_id: &str, side_effect: SideEffectClass, in_scope: bool) -> PolicyInput {
    PolicyInput {
        principal_id: PrincipalId::new("prn_1").unwrap(),
        workspace_id: WorkspaceId::new("wsp_1").unwrap(),
        session_id: Some("ses_1".to_string()),
        turn_id: Some("trn_1".to_string()),
        tool_id: tool_id.to_string(),
        tool_version: 1,
        side_effect_class: side_effect,
        default_policy_class: PolicyClass::Allow,
        arguments_hash: "hash1".to_string(),
        resource_paths: vec!["src/main.rs".to_string()],
        paths_in_scope: in_scope,
        sandbox_profile: "workspace-write".to_string(),
        sandbox_available: true,
    }
}

fn engine(toml_text: &str) -> PolicyEngine {
    PolicyEngine::from_toml(toml_text).unwrap()
}

fn now() -> Timestamp {
    Timestamp::from_unix_seconds(1_800_000_000).unwrap()
}

#[test]
fn read_only_default_allows_and_mutation_default_asks() {
    let engine = PolicyEngine::new(PolicyConfig::default()).unwrap();
    let read = engine.evaluate(&input("read_file", SideEffectClass::ReadOnly, true), now());
    assert_eq!(read.outcome, PolicyOutcome::Allow);
    let write = engine.evaluate(
        &input("write_file", SideEffectClass::WorkspaceMutation, true),
        now(),
    );
    assert_eq!(write.outcome, PolicyOutcome::Ask);
    let external = engine.evaluate(
        &input("post_webhook", SideEffectClass::ExternalSideEffect, true),
        now(),
    );
    assert_eq!(external.outcome, PolicyOutcome::Deny);
}

#[test]
fn outside_workspace_is_hard_deny() {
    let engine = engine(
        r#"
        version = 1
        [[rules]]
        rule_id = "allow.everything"
        decision = "ALLOW"
        priority = 100
        "#,
    );
    let decision = engine.evaluate(
        &input("write_file", SideEffectClass::WorkspaceMutation, false),
        now(),
    );
    assert_eq!(decision.outcome, PolicyOutcome::Deny);
    assert!(decision
        .matched_rules
        .contains(&"hard.deny.outside_workspace".to_string()));
}

#[test]
fn explicit_deny_beats_broad_allow() {
    let engine = engine(
        r#"
        version = 1
        [[rules]]
        rule_id = "allow.fs"
        decision = "ALLOW"
        tool_id = "fs.*"
        priority = 1
        [[rules]]
        rule_id = "deny.delete"
        decision = "DENY"
        tool_id = "fs.delete"
        priority = 50
        "#,
    );
    let decision = engine.evaluate(
        &input("fs.delete", SideEffectClass::WorkspaceMutation, true),
        now(),
    );
    assert_eq!(decision.outcome, PolicyOutcome::Deny);
    assert_eq!(decision.matched_rules[0], "deny.delete");
}

#[test]
fn more_specific_ask_beats_broad_allow() {
    let engine = engine(
        r#"
        version = 1
        [[rules]]
        rule_id = "allow.read"
        decision = "ALLOW"
        tool_id = "read_*"
        priority = 10
        [[rules]]
        rule_id = "ask.process"
        decision = "ASK"
        side_effect_class = "PROCESS"
        priority = 5
        "#,
    );
    let decision = engine.evaluate(&input("exec", SideEffectClass::Process, true), now());
    assert_eq!(decision.outcome, PolicyOutcome::Ask);
    assert_eq!(decision.matched_rules[0], "ask.process");
}

#[test]
fn sandbox_unavailable_fails_closed() {
    let engine = PolicyEngine::new(PolicyConfig::default()).unwrap();
    let mut request = input("write_file", SideEffectClass::WorkspaceMutation, true);
    request.sandbox_available = false;
    let decision = engine.evaluate(&request, now());
    assert_eq!(decision.outcome, PolicyOutcome::Deny);
    assert!(decision
        .matched_rules
        .contains(&"hard.deny.sandbox_unavailable".to_string()));
    // Read-only tools are not affected by the process sandbox constraint.
    let mut read = input("read_file", SideEffectClass::ReadOnly, true);
    read.sandbox_available = false;
    assert_eq!(engine.evaluate(&read, now()).outcome, PolicyOutcome::Allow);
}

#[test]
fn decision_is_reproducible() {
    let engine = PolicyEngine::new(PolicyConfig::default()).unwrap();
    let request = input("write_file", SideEffectClass::WorkspaceMutation, true);
    let first = engine.evaluate(&request, now());
    let second = engine.evaluate(&request, now());
    assert_eq!(first, second);
    assert_eq!(first.arguments_hash, "hash1");
    assert_eq!(first.policy_version, 1);
    let _ = OperationId::new("op_x").unwrap();
    let encoded = serde_json::to_value(&first).unwrap();
    assert_eq!(encoded["outcome"], json!("ASK"));
}

#[test]
fn toml_roundtrip_and_validation() {
    let engine = engine(
        r#"
        version = 1
        default_mutation = "DENY"
        [[rules]]
        rule_id = "allow.tests"
        decision = "ALLOW"
        tool_id = "read_file"
        "#,
    );
    assert_eq!(engine.config().rules.len(), 1);
    assert!(PolicyConfig::from_toml("not = [valid").is_err());
    let duplicate = r#"
        version = 1
        [[rules]]
        rule_id = "a"
        decision = "ALLOW"
        [[rules]]
        rule_id = "a"
        decision = "DENY"
    "#;
    assert!(PolicyEngine::from_toml(duplicate).is_err());
}

fn authorization_broker(root: &Path) -> CapabilityBroker {
    CapabilityBroker::new(
        FilePolicy::for_workspace(root),
        default_registry(root),
        NetworkPolicy::default_providers(),
    )
}

fn authorization_request(
    capability: Capability,
    resource: &str,
    arguments: serde_json::Value,
) -> CapabilityRequest {
    CapabilityRequest::new("actor:test", capability, resource, arguments)
        .with_session("session:test")
        .with_task("task:test")
}

#[test]
fn authorize_request_audits_decisions_and_fails_closed() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("notes.txt"), b"notes").unwrap();
    let broker = authorization_broker(workspace.path());

    let allowed = authorization_request(Capability::FileRead, "notes.txt", json!({}));
    assert!(broker.authorize_request(&allowed).unwrap().is_allow());
    let allow_audit = broker.audit_snapshot();
    assert_eq!(allow_audit[0].effect, "capability.authorize");
    assert_eq!(allow_audit[0].result, "AUTHORIZED");
    assert_eq!(allow_audit[0].actor, "actor:test");
    assert_eq!(allow_audit[0].session.as_deref(), Some("session:test"));
    assert_eq!(allow_audit[0].task.as_deref(), Some("task:test"));

    let denied = authorization_request(Capability::FileRead, "../secret", json!({}));
    assert!(matches!(
        broker.authorize_request(&denied),
        Err(BrokerError::Denied { .. })
    ));

    let approval_required =
        authorization_request(Capability::BrowserAction, "https://example.com", json!({}));
    assert!(matches!(
        broker.authorize_request(&approval_required),
        Err(BrokerError::ApprovalRequired { .. })
    ));
    let approval = authorization_request(
        Capability::BrowserAction,
        "https://example.com",
        json!({"approval_token": "approval-1"}),
    );
    broker.grant_approval("approval-1", &approval, 60);
    assert!(broker.authorize_request(&approval).unwrap().is_allow());
    let changed = authorization_request(
        Capability::BrowserAction,
        "https://example.com",
        json!({"approval_token": "approval-1", "action": "changed"}),
    );
    assert!(matches!(
        broker.authorize_request(&changed),
        Err(BrokerError::Denied { .. })
    ));
    let approval_audit = broker
        .audit_snapshot()
        .into_iter()
        .find(|entry| entry.approval.as_deref() == Some("approval-1"))
        .unwrap();
    assert_eq!(approval_audit.result, "AUTHORIZED");
    assert_eq!(approval_audit.actor, "actor:test");
    assert_eq!(approval_audit.session.as_deref(), Some("session:test"));
    assert_eq!(approval_audit.task.as_deref(), Some("task:test"));

    let failing_workspace = tempfile::tempdir().unwrap();
    let audit_dir = failing_workspace.path().join("audit");
    let failing = CapabilityBroker::with_persistence(
        FilePolicy::for_workspace(failing_workspace.path()),
        default_registry(failing_workspace.path()),
        NetworkPolicy::default_providers(),
        &audit_dir,
    )
    .unwrap();
    let seed = authorization_request(Capability::FileRead, "notes.txt", json!({}));
    assert!(failing.authorize_request(&seed).unwrap().is_allow());
    std::fs::remove_file(audit_dir.join("audit.log")).unwrap();
    std::fs::create_dir(audit_dir.join("audit.log")).unwrap();
    assert!(matches!(
        failing.authorize_request(&seed),
        Err(BrokerError::Effect(_))
    ));
    assert_eq!(failing.audit_snapshot().len(), 1);
}
