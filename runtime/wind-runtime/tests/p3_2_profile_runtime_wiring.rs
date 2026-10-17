//! P3.2 — the model profile is fed by the real runtime, end to end.
//!
//! This is the wiring evidence the roadmap row asks for. Nothing here calls
//! `record()`: the test opens a real [`WindRuntime`] on the repo's offline
//! `scripted` provider (`agent.model = "scripted/main"`), runs a real coding
//! turn through `AgentFacade::coding_task`, and then reads back what the
//! gateway recorded. Every number asserted here therefore came from a model
//! call the runtime actually made.
//!
//! The companion gateway-level test is
//! `services/router/wind-model/tests/p3_2_profile_wiring.rs`; between them the
//! wiring is covered at both ends of the same path.
//!
//! Offline by construction: the `scripted` protocol never opens a socket
//! (`wind-adapters/src/providers/scripted.rs`), and `requires_router` exempts
//! `scripted` from the standalone-router rule, so these requests are served by
//! the in-process gateway this instrumentation lives in.

use std::collections::BTreeMap;
use std::path::Path;

use wind_kernel::PrincipalId;
use wind_model::domain::{ModelStreamEvent, ProviderError};
use wind_model::routing::model_profile::ModelOutcome;
use wind_runtime::{
    AgentSettings, CancelToken, CodingOutcome, CommandKind, ConsumeOutcome, CostRoutingSettings,
    GatewayConsumer, GatewaySettings, LoggingMode, ProviderConfig, ProviderInstanceSettings,
    RuntimeOptions, SessionId, WindRuntime,
};

/// `scripted/main` as registered in `config/providers.toml`.
const MODEL: &str = "scripted/main";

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
    ProviderConfig {
        config_version: 1,
        default_instance: Some("scripted-main".to_string()),
        instances: vec![ProviderInstanceSettings {
            id: "scripted-main".to_string(),
            provider: "scripted".to_string(),
            protocol: "scripted".to_string(),
            endpoint: None,
            credential_ref: None,
            model: MODEL.to_string(),
            scenario: Some(scenario.to_string()),
            fallback_models: Vec::new(),
            connect_timeout_ms: None,
            first_token_timeout_ms: None,
            idle_timeout_ms: None,
            overall_timeout_ms: None,
            max_output_tokens: None,
        }],
        gateway: GatewaySettings::default(),
        agent: AgentSettings {
            model: Some(MODEL.to_string()),
            reserved_output_tokens: 256,
            safety_reserve_tokens: 64,
            context_strategy: "reject".to_string(),
            // `scripted` is exempt from the router rule; pinning it in-process
            // keeps the assertion about the in-process gateway explicit rather
            // than relying on that exemption.
            model_route: "in_process".to_string(),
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
    options.principal_id = Some(PrincipalId::new("prn_p32_profile").unwrap());
    WindRuntime::open(options).expect("runtime opens")
}

fn write_policy(root: &Path) {
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("policy.toml"),
        "version = 1\ndefault_read_only = \"ALLOW\"\ndefault_mutation = \"ALLOW\"\n\
         default_external = \"DENY\"\nhard_deny_outside_workspace = true\n\
         hard_deny_sandbox_unavailable = true\n",
    )
    .unwrap();
}

fn write_fixture(root: &Path) {
    std::fs::write(root.join("bug.txt"), "broken\n").unwrap();
    std::fs::write(
        root.join("check.cmd"),
        "@echo off\r\nfindstr /C:\"fixed\" bug.txt >NUL\r\n\
         if %errorlevel%==0 (exit /b 0) else (exit /b 1)\r\n",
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

fn verify_ok() -> Option<(String, Vec<String>)> {
    Some((
        "findstr".to_string(),
        vec!["/C:fixed".to_string(), "bug.txt".to_string()],
    ))
}

/// A real coding turn is measured by the model profile.
///
/// The turn is asserted to have actually run first: a test that passed on a
/// runtime which silently made zero model calls would prove nothing, so the
/// profile evidence is only read after the outcome confirms the turn happened.
#[test]
fn a_real_coding_turn_is_recorded_by_the_model_profile() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());

    let runtime = open(dir.path(), "g04-fix-bug");
    let session = active_session(&runtime, dir.path());

    // Nothing may be recorded before a request goes out.
    assert!(
        runtime.models.model_profiles().is_empty(),
        "constructing a runtime must not invent a model profile"
    );

    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    let outcome = runtime
        .agents
        .coding_task(
            &session,
            "Fix the bug",
            dir.path(),
            verify_ok(),
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");

    assert!(
        matches!(
            outcome.report.outcome,
            CodingOutcome::Completed { .. } | CodingOutcome::Failed { .. }
        ),
        "the turn must reach a terminal outcome for its model calls to count"
    );

    // The wiring evidence: a profile exists for the model the turn called, and
    // its counters are non-zero because attempts really happened.
    let profiles = runtime.models.model_profiles();
    let snapshot = profiles
        .iter()
        .find(|snapshot| snapshot.model_id == MODEL)
        .expect("the model this turn called has a profile");

    assert!(
        snapshot.sample_count > 0,
        "the runtime made model calls, so the profile must carry samples"
    );
    assert!(
        snapshot.latency_ema.is_some(),
        "a dispatched attempt is timed, so latency must be measured"
    );
    assert!(
        snapshot.error_rate_ema.is_some(),
        "a delivered response is a verdict, not a missing measurement"
    );

    // The raw events name the same request the runtime issued and carry the
    // provider that served it, which is what distinguishes "wired" from
    // "somebody called record() by hand".
    let events = runtime.models.model_attempt_events();
    let turn_events = events
        .iter()
        .filter(|event| event.model_id == MODEL)
        .collect::<Vec<_>>();
    assert!(
        !turn_events.is_empty(),
        "every recorded attempt names the model that served it"
    );
    assert!(
        turn_events
            .iter()
            .all(|event| event.provider_id == "scripted"),
        "the offline scripted provider served every attempt"
    );
    assert!(
        turn_events.iter().all(|event| !event.request_id.is_empty()),
        "each attempt carries the request id that groups its retries"
    );
    assert_eq!(
        turn_events.len() as u64,
        snapshot.sample_count,
        "one event per sample: the raw tail and the profile must agree"
    );
}

/// A malformed tool call is counted as an argument-shape rejection, not as a
/// provider failure — and the tool call really was delivered and rejected by
/// the runtime, so this exercises the same fact end to end.
#[test]
fn a_delivered_malformed_tool_call_is_recorded_as_an_argument_rejection() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());

    // This scenario emits `{"path":"bug.txt",` — truncated JSON.
    let runtime = open(dir.path(), "g04-invalid-args");
    let session = active_session(&runtime, dir.path());

    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    runtime
        .agents
        .coding_task(
            &session,
            "Fix the bug",
            dir.path(),
            Some((
                "cmd".to_string(),
                vec!["/C".to_string(), "exit 0".to_string()],
            )),
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");

    let events = runtime.models.model_attempt_events();
    let rejected = events
        .iter()
        .find(|event| {
            matches!(
                event.outcome,
                ModelOutcome::Success {
                    tool_args_invalid: true
                }
            )
        })
        .expect("the malformed tool call reached the tracker as a rejection");

    assert_eq!(rejected.model_id, MODEL);
    assert_eq!(
        rejected.failure_phase, None,
        "a delivered response with a rejected argument is not a failure"
    );
    assert_eq!(
        rejected.error_kind, None,
        "an argument-shape fault is not a provider error"
    );

    // Fail-closed: the rejection is counted, and it is also counted as the
    // success it was, never folded into the error rate.
    let snapshot = runtime
        .models
        .model_profiles()
        .into_iter()
        .find(|snapshot| snapshot.model_id == MODEL)
        .expect("profile exists");
    assert_eq!(
        snapshot.invalid_tool_arg_rate,
        Some(1.0),
        "the only delivered tool call had unparseable arguments"
    );
    assert_eq!(
        snapshot.error_rate_ema,
        Some(0.0),
        "every response was delivered; the fault was the arguments, not the call"
    );
}
