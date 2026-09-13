//! P09 — policy engine evidence (moved from `wind-policy` at P09):
//! precedence, hard constraints, reproducibility and config validation.

use serde_json::json;
use wind_contracts::policy::{PolicyInput, PolicyOutcome};
use wind_contracts::tool::{PolicyClass, SideEffectClass};
use wind_domain::{OperationId, PrincipalId, Timestamp, WorkspaceId};
use wind_security::policy::{PolicyConfig, PolicyEngine};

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
