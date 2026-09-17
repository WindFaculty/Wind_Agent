//! Phase 6 — Wind client / CLI / diagnostics integration (ADR-017 §8).
//!
//! Five mandatory scenarios over a real `wind-router` service:
//!
//! 1. `end_to_end_agent_turn_through_router_service` — a full agent turn through
//!    `WindRuntime` injected with `RouterModelPort`.
//! 2. `router_progress_is_observed_during_a_turn` +
//!    `cli_progress_renderer_is_complete_and_secret_free` — clean progress.
//! 3. `detached_client_resumes_and_reads_the_final_result` — resume by
//!    `request_id` + `after_seq` with no new attempt.
//! 4. `cli_router_status_reports_liveness_and_readiness` — the `wind router
//!    status` command.
//! 5. `failed_request_reports_redacted_attempt_history` — redacted error history.
//!
//! The scripted router runs in-process on an ephemeral loopback port
//! (`wind_runtime::start_scripted_router`), so the suite is deterministic and
//! needs no secret, network or provider uptime.

use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use wind_cli::commands::router_progress::render_progress_line;
use wind_runtime::{
    format_redacted_attempt_report, start_scripted_router, AgentSettings, CancelToken, ChatMessage,
    ChatRole, ConsumeOutcome, ContentBlock, CostRoutingSettings, CreateRequest, GatewayConsumer,
    GatewaySettings, GenerationOptions, LoggingMode, ModelStreamEvent, ProviderConfig,
    ProviderError, ProviderInstanceSettings, RequestBudget, RequestState, RequestTimeouts,
    RouterAdmin, RouterProgress, RouterProgressSink, RuntimeOptions, ScriptedRouter, SessionId,
    SseControl, TurnId, TurnOutcome, WindRuntime,
};

const TEXT_BASIC: &str = "Hello from WindAgent";

fn scripted_provider_config(scenario: &str) -> ProviderConfig {
    ProviderConfig {
        config_version: 1,
        default_instance: Some("scripted-main".to_string()),
        instances: vec![ProviderInstanceSettings {
            id: "scripted-main".to_string(),
            provider: "scripted".to_string(),
            protocol: "scripted".to_string(),
            endpoint: None,
            credential_ref: None,
            model: "scripted/main".to_string(),
            scenario: Some(scenario.to_string()),
            fallback_models: Vec::new(),
            connect_timeout_ms: None,
            first_token_timeout_ms: None,
            idle_timeout_ms: None,
            overall_timeout_ms: None,
            max_output_tokens: None,
        }],
        gateway: GatewaySettings::default(),
        cost: CostRoutingSettings::default(),
        agent: AgentSettings::default(),
        loaded_files: Vec::new(),
    }
}

fn open_router_runtime(
    workspace: &Path,
    router: &ScriptedRouter,
    scenario: &str,
    progress: Option<Arc<dyn RouterProgressSink>>,
) -> WindRuntime {
    let mut options = RuntimeOptions::new(workspace);
    options.logging_mode = LoggingMode::External;
    options.provider_config = Some(scripted_provider_config(scenario));
    options.router_url = Some(router.base_url.clone());
    options.router_token = Some(router.token.clone());
    options.router_progress = progress;
    WindRuntime::open(options).expect("router-backed runtime opens")
}

fn active_session(runtime: &WindRuntime, workspace: &Path) -> SessionId {
    let receipt = runtime
        .sessions
        .create_for_workspace(workspace, "new", None)
        .expect("create session");
    let raw = receipt
        .result
        .as_ref()
        .and_then(|value| value.get("session_id"))
        .and_then(|value| value.as_str())
        .expect("session id in receipt")
        .to_string();
    let session = SessionId::new(&raw).expect("canonical session id");
    runtime
        .sessions
        .start(&session, None)
        .expect("start session");
    session
}

#[derive(Default)]
struct Collector {
    text: String,
}

impl GatewayConsumer for Collector {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        if let ModelStreamEvent::TextDelta { text } = event {
            self.text.push_str(text);
        }
        Ok(ConsumeOutcome::Continue)
    }
}

fn chat_once(runtime: &WindRuntime, session: &SessionId, prompt: &str) -> (TurnOutcome, String) {
    let cancel = CancelToken::new();
    let mut consumer = Collector::default();
    let outcome = runtime
        .agents
        .chat(session, prompt, None, &mut consumer, &cancel)
        .expect("chat turn");
    (outcome.report.outcome, consumer.text)
}

// ---------------------------------------------------------------------------
// 1. End-to-end agent turn through the router service
// ---------------------------------------------------------------------------

#[test]
fn end_to_end_agent_turn_through_router_service() {
    let dir = tempfile::tempdir().unwrap();
    let router =
        start_scripted_router("text-basic", &dir.path().join("router.db")).expect("start router");
    let runtime = open_router_runtime(dir.path(), &router, "text-basic", None);
    assert!(runtime.models.router_backed());
    assert_eq!(
        runtime.models.router_base_url(),
        Some(router.base_url.as_str())
    );

    let session = active_session(&runtime, dir.path());
    let (outcome, text) = chat_once(&runtime, &session, "hello");

    let request_id = match outcome {
        TurnOutcome::Completed { request_id, .. } => request_id,
        _ => panic!("expected a completed turn through the router"),
    };
    assert_eq!(text, TEXT_BASIC);

    // Usage that the provider never reported stays UNKNOWN (null), never 0.
    let admin = RouterAdmin::new(router.base_url.clone(), Some(router.token.clone()))
        .expect("admin client");
    let status = admin.status(&request_id).expect("status");
    let usage = status.final_response.expect("final response").usage;
    assert!(usage.input_tokens.is_none(), "unknown input must stay null");
    assert!(usage.total_tokens.is_none(), "unknown total must stay null");
}

// ---------------------------------------------------------------------------
// 2. Progress: rendered messages + live observation
// ---------------------------------------------------------------------------

#[derive(Default)]
struct RecordingSink {
    events: Mutex<Vec<RouterProgress>>,
}

impl RouterProgressSink for RecordingSink {
    fn on_progress(&self, progress: RouterProgress) {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(progress);
    }
}

#[test]
fn cli_progress_renderer_is_complete_and_secret_free() {
    let samples = [
        RouterProgress::Calling {
            model_id: "scripted/main".to_string(),
            provider_id: Some("KiraAI".to_string()),
        },
        RouterProgress::SwitchingKey {
            model_id: "scripted/main".to_string(),
            provider_id: None,
        },
        RouterProgress::CoolingDown {
            model_id: "scripted/main".to_string(),
            retry_after_ms: Some(24_000),
        },
        RouterProgress::Receiving {
            model_id: "scripted/main".to_string(),
        },
        RouterProgress::Completed {
            model_id: "scripted/main".to_string(),
            state: RequestState::Succeeded,
        },
    ];
    let lines: Vec<String> = samples.iter().filter_map(render_progress_line).collect();

    assert!(lines
        .iter()
        .any(|line| line.contains("Đang gọi KiraAI · scripted/main")));
    assert!(lines
        .iter()
        .any(|line| line.contains("Key bị giới hạn") && line.contains("key dự phòng")));
    assert!(lines
        .iter()
        .any(|line| line.contains("cooldown") && line.contains("24 giây")));
    assert!(lines.iter().any(|line| line.contains("Đang nhận phản hồi")));
    assert_eq!(lines.iter().filter(|line| *line == "Hoàn tất").count(), 1);

    // Secret-safety: no key, bearer token or raw reasoning marker can appear.
    for line in &lines {
        let lowered = line.to_lowercase();
        for marker in [
            "sk-",
            "bearer",
            "api_key",
            "api-key",
            "authorization",
            "secret",
        ] {
            assert!(
                !lowered.contains(marker),
                "progress line leaked {marker:?}: {line}"
            );
        }
    }
}

#[test]
fn router_progress_is_observed_during_a_turn() {
    let dir = tempfile::tempdir().unwrap();
    let router =
        start_scripted_router("text-basic", &dir.path().join("router.db")).expect("start router");
    let sink = Arc::new(RecordingSink::default());
    let runtime = open_router_runtime(
        dir.path(),
        &router,
        "text-basic",
        Some(sink.clone() as Arc<dyn RouterProgressSink>),
    );
    let session = active_session(&runtime, dir.path());
    let (outcome, text) = chat_once(&runtime, &session, "progress please");
    assert!(matches!(outcome, TurnOutcome::Completed { .. }));
    assert_eq!(text, TEXT_BASIC);

    let events = sink
        .events
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert!(
        events
            .iter()
            .any(|event| matches!(event, RouterProgress::Calling { .. })),
        "progress must announce the provider call: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, RouterProgress::Receiving { .. })),
        "progress must announce the first response chunk: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            RouterProgress::Completed {
                state: RequestState::Succeeded,
                ..
            }
        )),
        "progress must announce completion: {events:?}"
    );
}

// ---------------------------------------------------------------------------
// 3. Detached execution + reconnect
// ---------------------------------------------------------------------------

#[test]
fn detached_client_resumes_and_reads_the_final_result() {
    let dir = tempfile::tempdir().unwrap();
    let router =
        start_scripted_router("text-pause", &dir.path().join("router.db")).expect("start router");
    let admin = RouterAdmin::new(router.base_url.clone(), Some(router.token.clone()))
        .expect("admin client");

    let create = CreateRequest {
        request_id: "mreq_detached".to_string(),
        session_id: SessionId::new("ses_detached").unwrap(),
        turn_id: TurnId::new("trn_detached").unwrap(),
        idempotency_key: "idem_detached".to_string(),
        payload_hash: String::new(),
        model_id: "scripted/main".to_string(),
        provider_id: None,
        messages: vec![ChatMessage {
            role: ChatRole::User,
            blocks: vec![ContentBlock::Text {
                text: "detach me".to_string(),
            }],
        }],
        tools: Vec::new(),
        settings: GenerationOptions::default(),
        provider_options: None,
        timeouts: RequestTimeouts::default(),
        budget: RequestBudget::default(),
        routing_profile: None,
        correlation_id: "corr_detached".to_string(),
    }
    .with_computed_hash();

    let admitted = admin.submit(&create).expect("submit");
    let request_id = admitted.request_id.clone();

    // The "client" goes away: no SSE connection is open while the request runs.
    std::thread::sleep(Duration::from_millis(80));

    // A new client reconnects from the start of the authoritative log and reads
    // the final result without resubmitting.
    let mut text = String::new();
    let outcome = admin
        .stream_events(&request_id, 0, |_seq, event| {
            if let ModelStreamEvent::TextDelta { text: delta } = event {
                text.push_str(delta);
            }
            SseControl::Continue
        })
        .expect("resume stream");
    assert!(outcome.last_seq > 0);
    assert_eq!(text, "ABC");

    let terminal = admin.status(&request_id).expect("status");
    assert_eq!(terminal.state, RequestState::Succeeded);
    assert_eq!(terminal.attempts_count, 1, "detached resume must not retry");
    assert_eq!(
        terminal.final_response.as_ref().map(|r| r.text.as_str()),
        Some("ABC")
    );

    // Re-submitting the same logical request resolves to the same request and
    // still creates no second physical attempt.
    let replay = admin.submit(&create).expect("idempotent replay");
    assert_eq!(replay.request_id, request_id);
    assert_eq!(replay.attempts_count, 1);
}

// ---------------------------------------------------------------------------
// 4. `wind router status`
// ---------------------------------------------------------------------------

#[test]
fn cli_router_status_reports_liveness_and_readiness() {
    let dir = tempfile::tempdir().unwrap();
    let router =
        start_scripted_router("text-basic", &dir.path().join("router.db")).expect("start router");

    let output = Command::new(env!("CARGO_BIN_EXE_wind"))
        .arg("--workspace")
        .arg(dir.path())
        .env("WIND_ROUTER_URL", &router.base_url)
        .env("WIND_ROUTER_TOKEN", &router.token)
        .args(["router", "status"])
        .output()
        .expect("run wind router status");
    assert!(
        output.status.success(),
        "exit={:?} stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("UP"), "unexpected stdout: {stdout}");
    assert!(stdout.contains("READY"), "unexpected stdout: {stdout}");

    // `requests` lists the (empty) logical-request set and still exits 0.
    let listed = Command::new(env!("CARGO_BIN_EXE_wind"))
        .arg("--workspace")
        .arg(dir.path())
        .env("WIND_ROUTER_URL", &router.base_url)
        .env("WIND_ROUTER_TOKEN", &router.token)
        .args(["router", "requests"])
        .output()
        .expect("run wind router requests");
    assert!(listed.status.success());
}

// ---------------------------------------------------------------------------
// 5. Redacted error history
// ---------------------------------------------------------------------------

#[test]
fn failed_request_reports_redacted_attempt_history() {
    let dir = tempfile::tempdir().unwrap();
    let router = start_scripted_router("fail-before-token", &dir.path().join("router.db"))
        .expect("start router");
    let runtime = open_router_runtime(dir.path(), &router, "fail-before-token", None);
    let session = active_session(&runtime, dir.path());
    let (outcome, _) = chat_once(&runtime, &session, "please fail");

    let request_id = match outcome {
        TurnOutcome::Failed { request_id, .. } => request_id,
        _ => panic!("expected the turn to fail through the router"),
    };

    let admin = RouterAdmin::new(router.base_url.clone(), Some(router.token.clone()))
        .expect("admin client");
    let status = admin.status(&request_id).expect("status");
    assert_eq!(status.state, RequestState::Failed);
    assert!(status.attempts_count >= 1, "at least one attempt recorded");

    let report = format_redacted_attempt_report(&status);
    assert!(report.contains("state=Failed"), "report: {report}");
    assert!(report.contains("attempt #"), "report: {report}");
    assert!(report.contains("provider="), "report: {report}");
    for marker in ["sk-", "Bearer ", "api_key", "Authorization", "secret"] {
        assert!(!report.contains(marker), "report leaked {marker}: {report}");
    }
}
