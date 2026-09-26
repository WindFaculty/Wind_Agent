//! P20.5 automatic verification acceptance: a mutation is never COMPLETED
//! without a passing deterministic verification, even when the caller supplied
//! no explicit verification command. `Auto` derives a targeted plan through the
//! verification planner; `Manual` keeps the pre-P20 failure.
//!
//! The gate "verification after mutation = 100%" is exactly test 1: the turn
//! mutates `bug.txt` and completes only because the derived plan ran and passed.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use wind_agent::{
    VerificationCriterion, VerificationMode, VerificationTarget, VerificationTargetPort,
};
use wind_kernel::PrincipalId;
use wind_model::domain::{ModelStreamEvent, ProviderError};
use wind_runtime::{
    AgentSettings, CancelToken, CodingOutcome, CommandKind, ConsumeOutcome, CostRoutingSettings,
    GatewayConsumer, GatewaySettings, LoggingMode, ProviderConfig, ProviderInstanceSettings,
    RuntimeOptions, SessionId, WindRuntime,
};

/// A test planner that returns one fixed command (or nothing).
struct FixedTargets {
    params: Option<serde_json::Value>,
}

impl VerificationTargetPort for FixedTargets {
    fn targets_for_changed(&self, _changed_paths: &[String]) -> Vec<VerificationTarget> {
        let Some(params) = &self.params else {
            return Vec::new();
        };
        vec![VerificationTarget {
            reason: "tested_by edge".to_string(),
            paths: Vec::new(),
            criterion: VerificationCriterion {
                criterion_id: "targeted".to_string(),
                kind: "command_exit_zero".to_string(),
                required: true,
                params: params.clone(),
            },
        }]
    }
}

#[derive(Default)]
struct Collect {
    text: String,
}

impl GatewayConsumer for Collect {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        if let ModelStreamEvent::TextDelta { text } = event {
            self.text.push_str(text);
        }
        Ok(ConsumeOutcome::Continue)
    }
}

fn scripted_config(scenario: &str) -> ProviderConfig {
    let model = "scripted/main";
    ProviderConfig {
        config_version: 1,
        default_instance: Some("scripted-main".to_string()),
        instances: vec![ProviderInstanceSettings {
            id: "scripted-main".to_string(),
            provider: "scripted".to_string(),
            protocol: "scripted".to_string(),
            endpoint: None,
            credential_ref: None,
            model: model.to_string(),
            scenario: Some(scenario.to_string()),
            fallback_models: Vec::new(),
            connect_timeout_ms: None,
            first_token_timeout_ms: None,
            idle_timeout_ms: None,
            overall_timeout_ms: None,
            max_output_tokens: None,
        }],
        gateway: GatewaySettings {
            max_concurrent_requests: 2,
            max_request_duration_ms: 30_000,
            max_input_tokens: Some(100_000),
            max_output_tokens: Some(16_384),
            max_estimated_cost_usd: None,
            retry_max_attempts: 1,
            retry_base_backoff_ms: 1,
            retry_max_backoff_ms: 2,
            fallback_enabled: false,
            buffer_events: 16,
            acquire_timeout_ms: 2_000,
            ..GatewaySettings::default()
        },
        agent: AgentSettings {
            model: Some(model.to_string()),
            reserved_output_tokens: 256,
            safety_reserve_tokens: 64,
            context_strategy: "reject".to_string(),
            model_route: "router".to_string(),
            product_instruction: None,
            workspace_instruction: None,
        },
        cost: CostRoutingSettings::default(),
        loaded_files: Vec::new(),
    }
}

fn open(
    workspace: &Path,
    scenario: &str,
    mode: VerificationMode,
    targets: Option<Arc<dyn VerificationTargetPort>>,
) -> WindRuntime {
    let mut options = RuntimeOptions::new(workspace);
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(std::time::Duration::from_millis(0));
    options.provider_config = Some(scripted_config(scenario));
    options.env = Some(BTreeMap::new());
    options.principal_id = Some(PrincipalId::new("prn_p20").unwrap());
    options.verification_mode = Some(mode);
    options.verification_targets = targets;
    WindRuntime::open(options).expect("runtime opens")
}

fn write_policy(root: &Path) {
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("policy.toml"),
        r#"
version = 1
default_read_only = "ALLOW"
default_mutation = "ALLOW"
default_external = "DENY"
hard_deny_outside_workspace = true
hard_deny_sandbox_unavailable = true
"#,
    )
    .unwrap();
}

fn write_fixture(root: &Path) {
    std::fs::write(root.join("bug.txt"), "broken\n").unwrap();
    std::fs::write(
        root.join("check.cmd"),
        "@echo off\r\nfindstr /C:\"fixed\" bug.txt >NUL\r\nif %errorlevel%==0 (exit /b 0) else (exit /b 1)\r\n",
    )
    .unwrap();
}

fn command(
    runtime: &WindRuntime,
    kind: CommandKind,
    payload: BTreeMap<&str, serde_json::Value>,
) -> serde_json::Value {
    let map: serde_json::Map<String, serde_json::Value> = payload
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
    let envelope = runtime
        .build_command(kind, map, None)
        .expect("command builds");
    let receipt = runtime.execute(&envelope).expect("command executes");
    receipt.result.unwrap_or(serde_json::Value::Null)
}

fn active_session(runtime: &WindRuntime, workspace: &Path) -> SessionId {
    let resolved = runtime
        .sessions
        .ensure_workspace(workspace)
        .expect("workspace");
    let mut payload = BTreeMap::new();
    payload.insert(
        "workspace_id",
        serde_json::json!(resolved.workspace_id.as_str()),
    );
    payload.insert("mode", serde_json::json!("new"));
    let created = command(runtime, CommandKind::SessionCreate, payload);
    let session_id = SessionId::new(created["session_id"].as_str().unwrap()).unwrap();
    let mut payload = BTreeMap::new();
    payload.insert("session_id", serde_json::json!(session_id.as_str()));
    command(runtime, CommandKind::SessionStart, payload);
    session_id
}

fn check_command() -> serde_json::Value {
    serde_json::json!({"executable": "findstr", "args": ["/C:fixed", "bug.txt"]})
}

fn run_task(
    runtime: &WindRuntime,
    session: &SessionId,
    workspace: &Path,
    verify: Option<(String, Vec<String>)>,
) -> wind_runtime::CodingTaskOutcome {
    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    runtime
        .agents
        .coding_task(
            session,
            "Fix the failing check",
            workspace,
            verify,
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs")
}

/// P20.5 gate: with `Auto`, a mutation without an explicit plan still gets a
/// derived targeted verification and completes only when it passes.
#[test]
fn auto_mode_verifies_a_mutation_without_an_explicit_plan() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let targets = Arc::new(FixedTargets {
        params: Some(check_command()),
    });
    let runtime = open(
        dir.path(),
        "g04-fix-bug",
        VerificationMode::Auto,
        Some(targets),
    );
    let session = active_session(&runtime, dir.path());

    let outcome = run_task(&runtime, &session, dir.path(), None);
    match &outcome.report.outcome {
        CodingOutcome::Completed {
            verification: Some(verification),
            ..
        } => assert!(
            verification.is_pass(),
            "derived verification must pass: {verification:?}"
        ),
        other => panic!("auto verification must complete the task: {other:?}"),
    }
    assert_eq!(
        std::fs::read_to_string(dir.path().join("bug.txt")).unwrap(),
        "fixed\n"
    );
    runtime.shutdown().unwrap();
}

/// `Manual` never derives: the same turn fails because no plan was supplied.
#[test]
fn manual_mode_requires_an_explicit_plan() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let targets = Arc::new(FixedTargets {
        params: Some(check_command()),
    });
    let runtime = open(
        dir.path(),
        "g04-fix-bug",
        VerificationMode::Manual,
        Some(targets),
    );
    let session = active_session(&runtime, dir.path());

    let outcome = run_task(&runtime, &session, dir.path(), None);
    match &outcome.report.outcome {
        CodingOutcome::Failed { reason } => assert!(
            reason.contains("verification plan"),
            "manual mode must demand a plan, got: {reason}"
        ),
        other => panic!("manual mode must not complete without a plan: {other:?}"),
    }
    runtime.shutdown().unwrap();
}

/// An empty derivation is a failure, never a silent pass.
#[test]
fn an_empty_derivation_never_completes() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let targets = Arc::new(FixedTargets { params: None });
    let runtime = open(
        dir.path(),
        "g04-fix-bug",
        VerificationMode::Auto,
        Some(targets),
    );
    let session = active_session(&runtime, dir.path());

    let outcome = run_task(&runtime, &session, dir.path(), None);
    match &outcome.report.outcome {
        CodingOutcome::Failed { reason } => assert!(
            reason.contains("verification plan"),
            "an empty derivation must fail the turn, got: {reason}"
        ),
        other => panic!("an underived turn must not complete: {other:?}"),
    }
    runtime.shutdown().unwrap();
}

/// An explicit plan always wins, even in `Manual` mode: P15 behavior is
/// unchanged.
#[test]
fn explicit_plans_keep_working_in_manual_mode() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let runtime = open(dir.path(), "g04-fix-bug", VerificationMode::Manual, None);
    let session = active_session(&runtime, dir.path());

    let outcome = run_task(
        &runtime,
        &session,
        dir.path(),
        Some((
            "findstr".to_string(),
            vec!["/C:fixed".to_string(), "bug.txt".to_string()],
        )),
    );
    assert!(
        matches!(
            outcome.report.outcome,
            CodingOutcome::Completed {
                verification: Some(_),
                ..
            }
        ),
        "explicit verification must complete: {:?}",
        outcome.report.outcome
    );
    runtime.shutdown().unwrap();
}
