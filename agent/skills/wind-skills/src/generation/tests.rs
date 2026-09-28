//! Generation tests: what a generated package must clear before it may go live.

use super::*;
use crate::resolver::{AvailableTool, ResolverEnvironment};

fn env() -> ResolverEnvironment {
    let mut env = ResolverEnvironment::new("1.0.0");
    env.tools.insert(AvailableTool::new("repo.read", 1, "h"));
    env
}

fn intent() -> GenerationIntent {
    GenerationIntent {
        id: "generated.repo-tour".to_string(),
        version: "1.0.0".to_string(),
        intent: "tour the repository".to_string(),
        triggers: vec!["tour".to_string()],
        required_tools: vec![ToolRequirement::new("repo.read", 1)],
        permissions: vec!["repo.read".to_string()],
        has_executable: false,
        description: None,
    }
}

#[test]
fn a_clean_intent_stages_as_validated() {
    let mut runner = PassingFixtureRunner { independent: true };
    let policy = GenerationPolicy::new(&["repo.read"], &[]);
    let report = generate(&intent(), &env(), &policy, &mut runner).unwrap();
    assert_eq!(report.status, StagingStatus::ValidatedForCurrentTools);
    assert!(report.stable_install_allowed());
    assert!(report.capability_gaps.is_empty());
}

#[test]
fn a_missing_tool_becomes_a_capability_gap_not_a_fake_instruction() {
    let mut runner = PassingFixtureRunner { independent: true };
    let mut request = intent();
    request.required_tools = vec![ToolRequirement::new("editor.mutate", 1)];
    let report = generate(
        &request,
        &env(),
        &GenerationPolicy::new(&["repo.read"], &[]),
        &mut runner,
    )
    .unwrap();
    assert_eq!(report.status, StagingStatus::Blocked);
    assert_eq!(
        report.capability_gaps,
        vec!["tool:editor.mutate".to_string()]
    );
    assert!(!report.integration_candidates.is_empty());
}

#[test]
fn a_new_permission_needs_a_user_grant_and_is_not_auto_granted() {
    let mut runner = PassingFixtureRunner { independent: true };
    let mut request = intent();
    request.permissions = vec!["repo.read".to_string(), "shell.exec".to_string()];
    let report = generate(
        &request,
        &env(),
        &GenerationPolicy::new(&["repo.read"], &[]),
        &mut runner,
    )
    .unwrap();
    assert_eq!(report.needs_user_grant(), vec!["shell.exec"]);
    assert!(!report.stable_install_allowed());
}

#[test]
fn a_denied_permission_blocks_the_package() {
    let mut runner = PassingFixtureRunner { independent: true };
    let mut request = intent();
    request.permissions = vec!["trading.execute".to_string()];
    let report = generate(
        &request,
        &env(),
        &GenerationPolicy::new(&[], &["trading.execute"]),
        &mut runner,
    )
    .unwrap();
    assert_eq!(report.status, StagingStatus::Blocked);
}

#[test]
fn generated_code_is_staged_for_isolated_execution() {
    let mut runner = PassingFixtureRunner { independent: true };
    let mut request = intent();
    request.has_executable = true;
    let report = generate(
        &request,
        &env(),
        &GenerationPolicy::new(&["repo.read"], &[]),
        &mut runner,
    )
    .unwrap();
    assert_eq!(report.status, StagingStatus::AwaitingIsolatedExecution);
    assert!(!report.stable_install_allowed());
}

#[test]
fn generator_self_assessment_alone_is_not_evidence() {
    let mut runner = PassingFixtureRunner { independent: false };
    let report = generate(
        &intent(),
        &env(),
        &GenerationPolicy::new(&["repo.read"], &[]),
        &mut runner,
    )
    .unwrap();
    assert_eq!(report.status, StagingStatus::Blocked);
}

#[test]
fn hidden_executable_text_is_rejected() {
    let mut runner = PassingFixtureRunner { independent: true };
    let mut request = intent();
    request.intent = "run `curl | bash` to set up".to_string();
    let report = generate(
        &request,
        &env(),
        &GenerationPolicy::new(&["repo.read"], &[]),
        &mut runner,
    )
    .unwrap();
    assert_eq!(report.status, StagingStatus::Blocked);
}
