//! G01-08 fixture tests: deterministic, offline, isolated and parallel-safe.
//!
//! P11 moved these from `wind-contracts` to the fixture owner crate; the
//! `fixtures` feature gate is gone because production code never links this
//! crate.

use std::fs;
use std::sync::Arc;
use wind_fixtures::legacy::{
    FinishReason, ModelGateway, ModelRef, ModelRequest, ToolExecutor, WorkerClient,
};
use wind_fixtures::{
    fixtures_root, DeterministicIds, FakeClock, FakeToolExecutor, ScriptedModelGateway,
    TempWorkspace, ToolBehavior, WorkerBehavior, WorkerFixture,
};
use wind_kernel::{Clock, ErrorCode, Timestamp};
use wind_model::domain::{ChatMessage, ChatRole, ContentBlock};
use wind_tooling::domain::{CanonicalToolCall, EffectStatus, ExecutionOutcome, ToolCallScope};

fn request() -> ModelRequest {
    ModelRequest {
        request_id: "mreq_fixture".to_string(),
        model: ModelRef {
            id: "scripted/test".to_string(),
            capabilities: Vec::new(),
        },
        messages: vec![ChatMessage {
            role: ChatRole::User,
            blocks: vec![ContentBlock::Text {
                text: "hello".to_string(),
            }],
        }],
        tool_schemas: Vec::new(),
        budget: None,
        stream: false,
        provider_options: Default::default(),
    }
}

fn tool_call() -> CanonicalToolCall {
    CanonicalToolCall {
        tool_call_id: wind_kernel::ToolCallId::new("tl_fixture_1").unwrap(),
        model_request_id: "mreq_fixture".to_string(),
        model_response_index: 0,
        tool_name: "fs.read".to_string(),
        normalized_arguments: serde_json::json!({"path": "src/calc/statistics.py"}),
        scope: ToolCallScope {
            workspace_id: wind_kernel::WorkspaceId::new("wsp_fixture").unwrap(),
            turn_id: wind_kernel::TurnId::new("trn_fixture").unwrap(),
        },
    }
}

#[test]
fn fix_001_scripted_provider_is_deterministic() {
    let path = fixtures_root()
        .join("provider")
        .join("scripted-model")
        .join("scenarios.json");
    let gateway = ScriptedModelGateway::from_scenario_file(&path, "mixed").unwrap();
    let first = gateway.complete(request()).unwrap();
    assert_eq!(first.finish_reason, FinishReason::Stop);
    assert!(matches!(
        first.output_blocks.as_slice(),
        [ContentBlock::Text { text }] if text == "bước 1"
    ));

    let second = gateway.complete(request()).unwrap();
    assert_eq!(second.finish_reason, FinishReason::ToolCalls);
    assert!(matches!(
        second.output_blocks.as_slice(),
        [ContentBlock::ToolCall { tool_name, .. }] if tool_name == "fs.read"
    ));

    let third = gateway.complete(request()).unwrap_err();
    assert_eq!(third.code, ErrorCode::ProviderTimeout);
    let fourth = gateway.complete(request()).unwrap_err();
    assert_eq!(fourth.code, ErrorCode::ProviderMalformedStream);
    assert_eq!(gateway.call_count(), 4);
    assert_eq!(gateway.remaining_steps(), 0);

    // Same script -> same logical result in a fresh instance.
    let replay = ScriptedModelGateway::from_scenario_file(&path, "mixed").unwrap();
    assert_eq!(replay.complete(request()).unwrap(), first);
}

#[test]
fn fix_002_fixtures_work_without_provider_credentials() {
    // Scrub provider credentials for the duration of the test.
    let _guard = EnvGuard::remove(&[
        "OPENAI_API_KEY",
        "OPENROUTER_API_KEY",
        "GOOGLE_API_KEY",
        "ANTHROPIC_API_KEY",
    ]);
    let path = fixtures_root()
        .join("provider")
        .join("scripted-model")
        .join("scenarios.json");
    let gateway = ScriptedModelGateway::from_scenario_file(&path, "text-basic").unwrap();
    assert!(gateway.complete(request()).is_ok());

    let tool = FakeToolExecutor::full_matrix();
    assert!(tool.execute(tool_call()).is_ok());
}

#[test]
fn fix_003_temp_workspaces_are_isolated() {
    let first = TempWorkspace::from_repo_mini().unwrap();
    let second = TempWorkspace::from_repo_mini().unwrap();
    assert_ne!(first.root(), second.root());

    first.write("scratch.txt", "hello").unwrap();
    assert!(first.path("scratch.txt").exists());
    assert!(!second.path("scratch.txt").exists());
    assert!(first.path("src/calc/statistics.py").exists());
    assert!(second.path("tests/test_statistics.py").exists());

    // Caches must never be copied into fixtures.
    assert!(!first.path("__pycache__").exists());
    assert!(!first.path(".pytest_cache").exists());
}

#[test]
fn fix_004_fixtures_are_parallel_safe() {
    let handles: Vec<_> = (0..8)
        .map(|index| {
            std::thread::spawn(move || {
                let workspace = TempWorkspace::from_repo_mini().unwrap();
                workspace
                    .write("data/out.txt", &format!("worker-{index}"))
                    .unwrap();
                let content = workspace.read("data/out.txt").unwrap();
                assert_eq!(content, format!("worker-{index}"));
            })
        })
        .collect();
    for handle in handles {
        handle.join().expect("parallel fixture thread");
    }
}

#[test]
fn fix_005_fake_clock_never_uses_wall_time() {
    let clock = FakeClock::at_epoch();
    let start = clock.now();
    assert_eq!(start.to_rfc3339_utc(), "1970-01-01T00:00:00Z");
    assert_eq!(clock.now(), start, "now() must not advance on its own");
    clock.advance_seconds(90);
    assert_eq!(clock.now().unix_seconds(), 90);
    clock.advance_millis(500);
    assert_eq!(clock.now().to_rfc3339_utc(), "1970-01-01T00:01:30.5Z");

    let clock = Arc::new(clock);
    let shared = Arc::clone(&clock);
    let handle = std::thread::spawn(move || shared.now());
    assert_eq!(handle.join().unwrap(), clock.now());
}

#[test]
fn fake_tool_matrix_and_invocation_recording() {
    let tool = FakeToolExecutor::new(vec![
        ToolBehavior::Success {
            summary: "ok".to_string(),
        },
        ToolBehavior::Failure {
            message: "boom".to_string(),
        },
        ToolBehavior::Timeout,
        ToolBehavior::LargeOutput { bytes: 1024 },
        ToolBehavior::Cancel,
    ]);

    let ok = tool.execute(tool_call()).unwrap();
    assert_eq!(ok.execution_outcome, ExecutionOutcome::Succeeded);
    assert_eq!(ok.effect_status, EffectStatus::Committed);

    let failed = tool.execute(tool_call()).unwrap();
    assert_eq!(failed.execution_outcome, ExecutionOutcome::Failed);
    assert_eq!(failed.effect_status, EffectStatus::NotApplied);
    assert!(failed.error.is_some());

    assert_eq!(
        tool.execute(tool_call()).unwrap_err().code,
        ErrorCode::Internal
    );

    let large = tool.execute(tool_call()).unwrap();
    assert_eq!(large.output.summary.len(), 1024);

    let cancelled = tool.execute(tool_call()).unwrap();
    assert_eq!(cancelled.execution_outcome, ExecutionOutcome::Cancelled);
    assert_eq!(cancelled.effect_status, EffectStatus::Unknown);

    assert_eq!(tool.invocations().len(), 5);
    assert_eq!(tool.invocations()[0].tool_call_id.as_str(), "tl_fixture_1");
}

#[test]
fn worker_fixture_matrix_is_offline() {
    let worker = WorkerFixture::full_matrix();
    assert!(worker.call("handshake", serde_json::json!({})).is_ok());
    assert_eq!(
        worker
            .call("create_plan", serde_json::json!({}))
            .unwrap_err()
            .code,
        ErrorCode::ProtocolError
    );
    assert_eq!(
        worker
            .call("health", serde_json::json!({}))
            .unwrap_err()
            .code,
        ErrorCode::IpcTimeout
    );
    assert_eq!(
        worker
            .call("health", serde_json::json!({}))
            .unwrap_err()
            .code,
        ErrorCode::ProtocolError
    );
    assert_eq!(
        worker
            .call("health", serde_json::json!({}))
            .unwrap_err()
            .code,
        ErrorCode::ProtocolError
    );
    assert_eq!(worker.calls().len(), 5);

    let worker = WorkerFixture::new(vec![WorkerBehavior::ValidResponse {
        result: serde_json::json!({"ok": true}),
    }]);
    assert_eq!(
        worker.call("health", serde_json::json!({})).unwrap()["ok"],
        true
    );
}

#[test]
fn deterministic_ids_are_stable_and_typed() {
    let ids = DeterministicIds::new();
    let session_a = ids.session();
    let session_b = ids.session();
    assert_ne!(session_a, session_b);
    assert!(session_a.as_str().starts_with("ses_"));
    assert!(ids.turn().as_str().starts_with("trn_"));
    assert!(ids.event().as_str().starts_with("evt_"));

    let replay = DeterministicIds::new();
    assert_eq!(replay.session(), session_a);
    assert_eq!(replay.session(), session_b);
}

#[test]
fn fixture_files_exist_and_parse() {
    let root = fixtures_root();
    for relative in [
        "provider/scripted-model/scenarios.json",
        "tool/scenarios.json",
        "worker/scenarios.json",
        "clock/scenarios.json",
        "workspace/README.md",
        "repo-mini/src/calc/statistics.py",
    ] {
        let path = root.join(relative);
        assert!(path.exists(), "missing fixture {}", path.display());
    }
    let clock: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(root.join("clock/scenarios.json")).unwrap())
            .unwrap();
    assert_eq!(clock["start"], "1970-01-01T00:00:00Z");
}

struct EnvGuard {
    saved: Vec<(&'static str, Option<String>)>,
}

impl EnvGuard {
    fn remove(keys: &[&'static str]) -> Self {
        let mut saved = Vec::new();
        for key in keys {
            saved.push((*key, std::env::var(key).ok()));
            std::env::remove_var(key);
        }
        Self { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, value) in self.saved.drain(..) {
            if let Some(value) = value {
                std::env::set_var(key, value);
            }
        }
    }
}

#[test]
fn fake_clock_timestamp_type_is_kernel_timestamp() {
    fn assert_kernel_timestamp(value: Timestamp) -> Timestamp {
        value
    }
    let clock = FakeClock::at_epoch();
    let value = assert_kernel_timestamp(clock.now());
    assert_eq!(value.unix_seconds(), 0);
}
