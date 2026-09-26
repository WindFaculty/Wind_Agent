//! P21.2 closed-loop acceptance at the runtime level: the anti-hallucination
//! gate is wired into the coding loop through the code intelligence planner.
//!
//! The scripted model first tries a blind write to an indexed source file, then
//! reads it and retries. The turn may only complete after the authorized
//! mutation and a passing deterministic verification; the report carries the
//! P21.4 metrics.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::Path;

use wind_kernel::PrincipalId;
use wind_model::domain::{ModelStreamEvent, ProviderError};
use wind_runtime::{
    AgentSettings, CancelToken, CodingOutcome, CommandKind, ConsumeOutcome, CostRoutingSettings,
    GatewayConsumer, GatewaySettings, LoggingMode, ProviderConfig, ProviderInstanceSettings,
    RuntimeOptions, SessionId, WindRuntime,
};

const TASK: &str = "Fix the demo answer function";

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

fn open(workspace: &Path, scenario: &str) -> WindRuntime {
    let mut options = RuntimeOptions::new(workspace);
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(std::time::Duration::from_millis(0));
    options.provider_config = Some(scripted_config(scenario));
    options.env = Some(BTreeMap::new());
    options.principal_id = Some(PrincipalId::new("prn_p21").unwrap());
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

/// A tiny indexed Rust workspace: the gate has real architecture and L1 facts.
/// `shared` is indexed but *not* an analyzed target of the demo task.
fn write_fixture(root: &Path) {
    std::fs::create_dir_all(root.join("demo/src")).unwrap();
    std::fs::create_dir_all(root.join("shared/src")).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"demo\", \"shared\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("demo/Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("shared/Cargo.toml"),
        "[package]\nname = \"shared\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("demo/src/lib.rs"),
        "pub fn answer() -> i32 { 7 }\n",
    )
    .unwrap();
    std::fs::write(
        root.join("shared/src/lib.rs"),
        "pub fn helper() -> i32 { 0 }\n",
    )
    .unwrap();
    std::fs::write(
        root.join("check.cmd"),
        "@echo off\r\nfindstr /C:\"pub fn helper() -> i32 { 1 }\" shared\\src\\lib.rs >NUL\r\nif %errorlevel%==0 (exit /b 0) else (exit /b 1)\r\n",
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

fn run_task(
    runtime: &WindRuntime,
    session: &SessionId,
    workspace: &Path,
) -> wind_runtime::CodingTaskOutcome {
    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    runtime
        .agents
        .coding_task(
            session,
            TASK,
            workspace,
            Some((
                "findstr".to_string(),
                vec![
                    "/C:pub fn helper() -> i32 { 1 }".to_string(),
                    "shared\\src\\lib.rs".to_string(),
                ],
            )),
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs")
}

/// P21.2 end to end: blind mutation blocked, read + retry authorized, then a
/// passing verification completes the turn.
///
/// P21.4 gates asserted here:
/// `mutation based on stale L1 evidence dispatched = 0`,
/// `unsupported architectural claims = 0` (the pack never renders one).
#[test]
fn a_blind_mutation_is_blocked_and_a_read_authorizes_the_retry() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let runtime = open(dir.path(), "p21-gate-blind-write");
    let session = active_session(&runtime, dir.path());

    let outcome = run_task(&runtime, &session, dir.path());
    match &outcome.report.outcome {
        CodingOutcome::Completed {
            verification: Some(verification),
            ..
        } => assert!(
            verification.is_pass(),
            "verification must pass: {verification:?}"
        ),
        other => panic!("the loop must complete after the authorized retry: {other:?}"),
    }
    assert_eq!(
        outcome.report.blocked_mutations, 1,
        "the blind write must be blocked exactly once"
    );
    assert_eq!(
        outcome.report.mutations, 1,
        "only the read-authorized write dispatches"
    );
    assert_eq!(
        outcome.report.stale_evidence_blocks, 0,
        "no stale-evidence mutation may ever dispatch"
    );
    assert!(
        outcome.report.verification_runs >= 1,
        "the completion must be backed by a deterministic verification run"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("shared/src/lib.rs")).unwrap(),
        "pub fn helper() -> i32 { 1 }\n"
    );

    // The model received an actionable, structured gate error (never a silent
    // suppression).
    let messages = runtime
        .agents
        .session_messages(&session, 200)
        .expect("messages load");
    assert!(
        messages
            .iter()
            .any(|message| message.blocks_json.contains("MUTATION_GATE_BLOCKED")),
        "the blocked mutation must be reported to the model"
    );
    runtime.shutdown().unwrap();
}

/// P21.1: the same task text is planned deterministically from the index; the
/// context accounting of the closed loop reaches the report (P21.4).
#[test]
fn the_coding_context_is_measured_and_the_turn_closes() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let runtime = open(dir.path(), "p21-gate-blind-write");
    let session = active_session(&runtime, dir.path());

    let outcome = run_task(&runtime, &session, dir.path());
    assert!(
        matches!(
            outcome.report.outcome,
            CodingOutcome::Completed {
                verification: Some(_),
                ..
            }
        ),
        "the turn must close with verification: {:?}",
        outcome.report.outcome
    );
    assert!(
        outcome.report.context_tokens > 0,
        "the context accounting must be measured"
    );
    assert!(
        outcome.report.model_calls >= 4,
        "blind write, read, retry and final answer are model rounds: {}",
        outcome.report.model_calls
    );
    runtime.shutdown().unwrap();
}
