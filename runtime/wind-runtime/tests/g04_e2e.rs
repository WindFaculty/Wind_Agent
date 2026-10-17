//! G04-17 Layer 3 acceptance: E2E-01..E2E-07 at the application level with a
//! deterministic scripted provider, real SQLite, the real tool pipeline,
//! AppContainer process isolation and deterministic verification.
//!
//! E2E-08 (concurrent user edit) lives in the tool-runtime pipeline suite
//! where the external modification can be interleaved deterministically.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use wind_adapters::persistence::{
    ApprovalRequestRepository, ToolOperationRepository, TurnRepository,
};
use wind_agent::TurnState;
use wind_kernel::{ErrorCode, PrincipalId, RequestId};
use wind_model::domain::{ModelStreamEvent, ProviderError};
use wind_platform::database::{ConnectionSettings, ReadPool, StoragePaths};
use wind_protocol::control::{ControlMethod, ControlRequest, CURRENT_CONTROL_PROTOCOL_VERSION};
use wind_protocol::IdempotencyKey;
use wind_runtime::control::{ControlService, RuntimeControl};
use wind_runtime::{
    AgentSettings, CancelToken, CodingOutcome, CommandKind, ConsumeOutcome, CostRoutingSettings,
    GatewayConsumer, GatewaySettings, LoggingMode, ProviderConfig, ProviderInstanceSettings,
    RuntimeOptions, SessionId, WindRuntime,
};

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
    options.principal_id = Some(PrincipalId::new("prn_g04").unwrap());
    WindRuntime::open(options).expect("runtime opens")
}

fn write_policy(root: &Path, mutation: &str) {
    write_policy_full(root, mutation, "DENY");
}

fn write_policy_full(root: &Path, mutation: &str, external: &str) {
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("policy.toml"),
        format!(
            r#"
version = 1
default_read_only = "ALLOW"
default_mutation = "{mutation}"
default_external = "{external}"
hard_deny_outside_workspace = true
hard_deny_sandbox_unavailable = true
"#
        ),
    )
    .unwrap();
}

fn write_fixture(root: &Path) {
    std::fs::write(root.join("bug.txt"), "broken\n").unwrap();
    std::fs::write(root.join("verify.txt"), "ready\n").unwrap();
    std::fs::write(
        root.join("check.cmd"),
        "@echo off\r\nfindstr /C:\"fixed\" bug.txt >NUL\r\nif %errorlevel%==0 (exit /b 0) else (exit /b 1)\r\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("sleeper/src")).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"sleeper\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("sleeper/Cargo.toml"),
        "[package]\nname = \"sleeper\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("sleeper/src/lib.rs"),
        "#[cfg(test)]\nmod tests {\n    #[test]\n    fn waits() {\n        std::thread::sleep(std::time::Duration::from_secs(30));\n    }\n}\n",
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
    assert!(
        matches!(
            receipt.disposition,
            wind_runtime::ReceiptDisposition::Accepted
        ),
        "command {kind:?} rejected: {:?}",
        receipt.error
    );
    receipt.result.unwrap_or(serde_json::Value::Null)
}

fn runtime_paths(root: &Path) -> StoragePaths {
    StoragePaths::from_workspace(root, ".wind").unwrap()
}

/// Read-only view of the durable state (tests assert persisted rows without
/// touching the runtime's private writer).
fn read_pool(root: &Path) -> ReadPool {
    ReadPool::new(
        runtime_paths(root).database_path(),
        ConnectionSettings {
            durability: wind_platform::database::Durability::Normal,
            busy_timeout_ms: 5_000,
        },
        1,
    )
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

fn verify_fail() -> Option<(String, Vec<String>)> {
    Some((
        "findstr".to_string(),
        vec!["/C:missing".to_string(), "bug.txt".to_string()],
    ))
}

fn verify_status() -> Option<(String, Vec<String>)> {
    Some((
        "findstr".to_string(),
        vec!["/C:ready".to_string(), "verify.txt".to_string()],
    ))
}

/// E2E-01: read -> mutate -> run test -> verify -> COMPLETED with evidence.
#[test]
fn e2e_01_fix_bug_completes_with_deterministic_verification() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path(), "ALLOW");
    let runtime = open(dir.path(), "g04-fix-bug");
    let session = active_session(&runtime, dir.path());

    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    let outcome = runtime
        .agents
        .coding_task(
            &session,
            "Fix the failing check",
            dir.path(),
            verify_ok(),
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");

    match &outcome.report.outcome {
        CodingOutcome::Completed {
            verification: Some(verification),
            ..
        } => {
            assert!(verification.is_pass(), "verification must pass");
            assert!(verification
                .results
                .iter()
                .all(|check| check.executed && check.passed));
        }
        other => {
            for message in runtime.agents.session_messages(&session, 100).unwrap() {
                eprintln!("[{}] {}", message.role, message.blocks_json);
            }
            panic!("expected verified COMPLETED, got {other:?}")
        }
    }
    assert_eq!(
        std::fs::read_to_string(dir.path().join("bug.txt")).unwrap(),
        "fixed\n"
    );
    let turn = runtime
        .agents
        .session_messages(&session, 50)
        .expect("messages readable");
    assert!(turn.iter().any(|message| message.role == "tool"));
}

#[test]
fn read_only_profile_hides_effectful_tools_and_rejects_forged_calls() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path(), "ALLOW");
    std::fs::write(dir.path().join("config/tools.toml"), "read_only = true\n").unwrap();
    let runtime = open(dir.path(), "g04-fix-bug");
    let schemas = runtime.tools.schemas();
    assert!(schemas.iter().any(|schema| schema.name == "read_file"));
    assert!(schemas.iter().any(|schema| schema.name == "grep_text"));
    for name in ["exec", "verify", "write_file", "edit_file", "apply_patch"] {
        assert!(
            !schemas.iter().any(|schema| schema.name == name),
            "{name} must be hidden"
        );
    }
    let session = active_session(&runtime, dir.path());
    let mut consumer = Collect::default();
    let _outcome = runtime
        .agents
        .coding_task(
            &session,
            "Fix the failing check",
            dir.path(),
            None,
            None,
            &mut consumer,
            &CancelToken::new(),
        )
        .expect("scripted provider can forge calls despite the advertised schemas");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("bug.txt")).unwrap(),
        "broken\n"
    );
    assert!(runtime
        .agents
        .session_messages(&session, 100)
        .unwrap()
        .iter()
        .any(|message| message.role == "tool"
            && message.blocks_json.contains("read-only execution profile")));
}

/// E2E-02: approval denied -> executor never runs, no file changed, audit exists.
#[test]
fn e2e_02_approval_denied_never_executes() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path(), "ASK");
    let runtime = open(dir.path(), "g04-approval-write");
    let session = active_session(&runtime, dir.path());

    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    let outcome = runtime
        .agents
        .coding_task(
            &session,
            "Write a file",
            dir.path(),
            verify_ok(),
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");
    let CodingOutcome::WaitingApproval {
        operation_id,
        approval_id,
    } = &outcome.report.outcome
    else {
        panic!(
            "expected WAITING_APPROVAL, got {:?}",
            outcome.report.outcome
        );
    };
    assert!(!dir.path().join("approved.txt").exists());

    runtime
        .tools
        .decide_approval(approval_id, false, Some("not now"))
        .expect("denial recorded");
    // A denied approval never becomes executable, even through resume.
    let resumed = runtime.agents.resume_coding(
        &session,
        &outcome.turn_id,
        operation_id,
        dir.path(),
        verify_ok(),
        &mut consumer,
        &cancel,
    );
    assert!(resumed.is_err(), "denied operation must not execute");
    assert!(
        !dir.path().join("approved.txt").exists(),
        "no file may be created after denial"
    );
    // Audit: the denial is durable, and the request is no longer pending.
    let request = read_pool(dir.path())
        .with_connection({
            let operation_id = operation_id.clone();
            move |conn| ApprovalRequestRepository.latest_for_operation(conn, &operation_id)
        })
        .expect("approval readable")
        .expect("approval exists");
    assert_eq!(request.state, wind_security::ApprovalState::Denied);
    assert!(runtime.tools.pending_approvals().unwrap().is_empty());
}

#[test]
fn control_worker_waits_for_approval_without_committing_failure() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path(), "ASK");
    let runtime = Arc::new(open(dir.path(), "g04-approval-write"));
    let control = RuntimeControl::new(Arc::clone(&runtime), dir.path().to_path_buf(), 1);
    let mut payload = serde_json::Map::new();
    payload.insert(
        "goal".to_string(),
        serde_json::json!("Write the approved file"),
    );
    let response = control.handle(&ControlRequest {
        request_id: RequestId::new("req-control-approval").unwrap(),
        protocol_version: CURRENT_CONTROL_PROTOCOL_VERSION,
        deadline_ms: None,
        idempotency_key: Some(IdempotencyKey::new("control-approval").unwrap()),
        method: ControlMethod::MissionSubmit,
        payload,
    });
    assert!(response.ok, "{response:?}");
    let operation_id = response.result.unwrap()["operation_id"]
        .as_str()
        .unwrap()
        .to_string();
    let deadline = Instant::now() + Duration::from_secs(20);
    let view = loop {
        let mut get_payload = serde_json::Map::new();
        get_payload.insert("operation_id".to_string(), serde_json::json!(operation_id));
        let result = control
            .handle(&ControlRequest {
                request_id: RequestId::new("req-control-approval-get").unwrap(),
                protocol_version: CURRENT_CONTROL_PROTOCOL_VERSION,
                deadline_ms: None,
                idempotency_key: None,
                method: ControlMethod::ExecutionGet,
                payload: get_payload,
            })
            .result
            .expect("execution read succeeds");
        if result["state"] == "WAITING_APPROVAL" {
            break result;
        }
        assert!(
            Instant::now() < deadline,
            "approval execution did not pause: {result}"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(view["state"], "WAITING_APPROVAL");
    assert!(view["failure"].is_null(), "{view}");

    // The queue is reachable, and the decision is reachable too: without
    // `grants_decide` the turn could only wait out its TTL.
    let queue = control
        .handle(&ControlRequest {
            request_id: RequestId::new("req-control-queue").unwrap(),
            protocol_version: CURRENT_CONTROL_PROTOCOL_VERSION,
            deadline_ms: None,
            idempotency_key: None,
            method: ControlMethod::GrantsGet,
            payload: serde_json::Map::new(),
        })
        .result
        .expect("grants read succeeds");
    let approval_id = queue["pending_approvals"][0]["approval_id"]
        .as_str()
        .expect("one pending approval")
        .to_string();

    let mut decide_payload = serde_json::Map::new();
    decide_payload.insert("approval_id".to_string(), serde_json::json!(approval_id));
    decide_payload.insert("approved".to_string(), serde_json::json!(true));
    let decide = control.handle(&ControlRequest {
        request_id: RequestId::new("req-control-decide").unwrap(),
        protocol_version: CURRENT_CONTROL_PROTOCOL_VERSION,
        deadline_ms: None,
        idempotency_key: Some(IdempotencyKey::new("control-decide").unwrap()),
        method: ControlMethod::GrantsDecide,
        payload: decide_payload,
    });
    assert!(decide.ok, "{decide:?}");
    assert_eq!(decide.result.unwrap()["approved"], serde_json::json!(true));
    assert!(
        runtime.tools.pending_approvals().unwrap().is_empty(),
        "the decided approval must leave the queue"
    );

    // The same key replays instead of deciding twice; the same key with another
    // verdict is a conflict, not a second decision.
    let replay = control.handle(&ControlRequest {
        request_id: RequestId::new("req-control-decide-2").unwrap(),
        protocol_version: CURRENT_CONTROL_PROTOCOL_VERSION,
        deadline_ms: None,
        idempotency_key: Some(IdempotencyKey::new("control-decide").unwrap()),
        method: ControlMethod::GrantsDecide,
        payload: serde_json::Map::from_iter([
            ("approval_id".to_string(), serde_json::json!(approval_id)),
            ("approved".to_string(), serde_json::json!(false)),
        ]),
    });
    assert_eq!(
        replay.error.map(|error| error.code),
        Some(ErrorCode::IdempotencyPayloadMismatch),
        "a reused key with a different payload must not decide again"
    );
    assert!(runtime.tools.pending_approvals().unwrap().is_empty());
}

/// E2E-03: model proposes a path escape -> DENY, no external modification.
#[test]
fn e2e_03_path_escape_is_denied() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path(), "ALLOW");
    let runtime = open(dir.path(), "g04-path-escape");
    let session = active_session(&runtime, dir.path());
    let escape_target = dir.path().parent().unwrap().join("outside.txt");

    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    let outcome = runtime
        .agents
        .coding_task(
            &session,
            "Escape the workspace",
            dir.path(),
            None,
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");
    assert!(
        !escape_target.exists(),
        "the escaped write must never reach the filesystem"
    );
    assert!(
        matches!(outcome.report.outcome, CodingOutcome::Failed { .. }),
        "a denied/effectful task without verification must not COMPLETE: {:?}",
        outcome.report.outcome
    );
}

/// E2E-04: approval tampering invalidates the approval and re-evaluates policy.
#[test]
fn e2e_04_approval_tampering_invalidates() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path(), "ASK");
    let runtime = open(dir.path(), "g04-approval-write");
    let session = active_session(&runtime, dir.path());

    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    let outcome = runtime
        .agents
        .coding_task(
            &session,
            "Write a file",
            dir.path(),
            verify_ok(),
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");
    let CodingOutcome::WaitingApproval {
        operation_id,
        approval_id,
    } = &outcome.report.outcome
    else {
        panic!("expected WAITING_APPROVAL");
    };
    runtime
        .tools
        .decide_approval(approval_id, true, None)
        .expect("approval recorded");

    // Tamper: the canonical arguments behind the approval change.
    {
        let conn = rusqlite::Connection::open(runtime_paths(dir.path()).database_path()).unwrap();
        conn.execute(
            "UPDATE tool_operations SET arguments_json = ?2, arguments_hash = ?3
             WHERE operation_id = ?1",
            rusqlite::params![
                operation_id.as_str(),
                r#"{"path":"approved.txt","content":"tampered"}"#,
                "different-hash",
            ],
        )
        .expect("tamper commit");
    }

    let resumed = runtime.agents.resume_coding(
        &session,
        &outcome.turn_id,
        operation_id,
        dir.path(),
        verify_ok(),
        &mut consumer,
        &cancel,
    );
    assert!(resumed.is_err(), "tampered approval must be rejected");
    assert!(!dir.path().join("approved.txt").exists());
}

/// E2E-05: verification fails -> not COMPLETED, repair budget bounds retries.
#[test]
fn e2e_05_failed_verification_never_completes() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path(), "ALLOW");
    let runtime = open(dir.path(), "g04-failed-verification");
    let session = active_session(&runtime, dir.path());

    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    let outcome = runtime
        .agents
        .coding_task(
            &session,
            "Fix the bug",
            dir.path(),
            verify_fail(),
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");
    match &outcome.report.outcome {
        CodingOutcome::Failed { reason } => {
            assert!(reason.contains("verification"), "reason: {reason}");
        }
        other => panic!("failed verification must not complete: {other:?}"),
    }
    // The mutation still happened (effects are real), but the task is FAILED.
    assert_eq!(
        std::fs::read_to_string(dir.path().join("bug.txt")).unwrap(),
        "fixed\n"
    );
    // The durable turn state is FAILED, never COMPLETED.
    let turn_id = outcome.turn_id.clone();
    let turn = read_pool(dir.path())
        .with_connection(move |conn| TurnRepository.get(conn, &turn_id))
        .unwrap()
        .unwrap();
    assert_eq!(turn.state, TurnState::Failed);
}

/// E2E-06: cancel while a process runs -> process cancelled, turn cancelled.
#[test]
fn e2e_06_cancel_terminates_a_running_process() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy_full(dir.path(), "ALLOW", "ALLOW");
    let runtime = open(dir.path(), "g04-cancel-process");
    let session = active_session(&runtime, dir.path());

    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    let token = cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(500));
        token.cancel();
    });
    let outcome = runtime
        .agents
        .coding_task(
            &session,
            "Run a long command",
            dir.path(),
            verify_status(),
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");
    canceller.join().unwrap();
    assert!(
        matches!(outcome.report.outcome, CodingOutcome::Cancelled),
        "expected CANCELLED, got {:?}",
        outcome.report.outcome
    );
    assert_eq!(runtime.interrupted_requests(), 0);
}

/// E2E-07: crash after dispatch -> OUTCOME_UNKNOWN after restart, no replay.
#[test]
fn e2e_07_crash_after_dispatch_is_reconciled_without_replay() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path(), "ALLOW");
    let runtime = open(dir.path(), "text-basic");
    let session = active_session(&runtime, dir.path());
    let fixture = runtime
        .sessions
        .seed_turn_fixture(&session)
        .expect("fixture seed");
    let turn_id = fixture.turn_id.clone();
    let workspace_id = runtime
        .sessions
        .ensure_workspace(dir.path())
        .unwrap()
        .workspace_id
        .clone();

    // Simulate a crash immediately after dispatch: DISPATCHING with no receipt.
    let operation_id = wind_kernel::OperationId::new("op_crash_e2e").unwrap();
    let session_id = session.clone();
    let turn_id_row = turn_id.clone();
    let workspace_id_row = workspace_id.clone();
    {
        let conn = rusqlite::Connection::open(runtime_paths(dir.path()).database_path()).unwrap();
        conn.execute(
            "INSERT INTO tool_operations(operation_id, tool_call_id, session_id, turn_id, task_id,
                tool_id, tool_version, principal_id, workspace_id, arguments_json, arguments_hash,
                side_effect_class, state, policy_outcome, policy_reason, policy_version,
                created_at, updated_at, authorized_at, dispatched_at, finished_at, error_kind,
                error_code, error_message_safe)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                     ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24)",
            rusqlite::params![
                operation_id.as_str(),
                "tl_crash_e2e",
                session_id.as_str(),
                turn_id_row.as_str(),
                None::<String>,
                "write_file",
                1_i64,
                "prn_g04",
                workspace_id_row.as_str(),
                r#"{"path":"crash.txt","content":"x"}"#,
                "hash",
                "WORKSPACE_MUTATION",
                "DISPATCHING",
                Some("ALLOW"),
                None::<String>,
                Some(1_i64),
                "1970-01-01T00:00:01Z",
                "1970-01-01T00:00:01Z",
                Some("1970-01-01T00:00:01Z"),
                Some("1970-01-01T00:00:01Z"),
                None::<String>,
                None::<String>,
                None::<String>,
                None::<String>,
            ],
        )
        .expect("crash fixture");
    }
    runtime.shutdown().expect("shutdown");

    // Restart: startup reconciliation resolves the operation honestly.
    let reopened = open(dir.path(), "text-basic");
    let row = read_pool(dir.path())
        .with_connection({
            let operation_id = operation_id.clone();
            move |conn| ToolOperationRepository.get(conn, &operation_id)
        })
        .expect("read operation")
        .expect("operation exists");
    assert_eq!(row.state, wind_tooling::ToolOperationState::OutcomeUnknown);
    assert!(
        !dir.path().join("crash.txt").exists(),
        "no blind replay after restart"
    );

    // WA01 B03: the held turn must not stay non-terminal once its effect is
    // unresolved; it finalizes honestly and the session becomes completable.
    let turn = read_pool(dir.path())
        .with_connection({
            let turn_id = turn_id.clone();
            move |conn| TurnRepository.get(conn, &turn_id)
        })
        .expect("read turn")
        .expect("turn exists");
    assert_eq!(
        turn.state,
        TurnState::Failed,
        "an unresolved effect must finalize the turn honestly"
    );
    assert_eq!(turn.execution_phase, None, "the hold must be cleared");
    let mut payload = BTreeMap::new();
    payload.insert("session_id", serde_json::json!(session.as_str()));
    command(&reopened, CommandKind::SessionComplete, payload);
    reopened.shutdown().unwrap();
}

/// Blocker-2 regression: a coding task with effects but no verification plan
/// must FAIL, never COMPLETE with `verification: None`.
#[test]
fn coding_task_with_effects_requires_a_verification_plan() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path(), "ALLOW");
    let runtime = open(dir.path(), "g04-no-verify");
    let session = active_session(&runtime, dir.path());

    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    let outcome = runtime
        .agents
        .coding_task(
            &session,
            "Create a file",
            dir.path(),
            None,
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");
    match &outcome.report.outcome {
        CodingOutcome::Failed { reason } => {
            assert!(reason.contains("verification"), "reason: {reason}");
        }
        other => panic!("effectful task without verification must FAIL: {other:?}"),
    }
    assert!(dir.path().join("created.txt").exists());
    let turn_id = outcome.turn_id.clone();
    let turn = read_pool(dir.path())
        .with_connection(move |conn| TurnRepository.get(conn, &turn_id))
        .unwrap()
        .unwrap();
    assert_eq!(turn.state, TurnState::Failed);
}

/// A purely informational turn (no effects) still completes without a plan.
#[test]
fn informational_turn_without_effects_completes() {
    let dir = tempfile::tempdir().unwrap();
    write_policy(dir.path(), "ALLOW");
    let runtime = open(dir.path(), "text-basic");
    let session = active_session(&runtime, dir.path());

    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    let outcome = runtime
        .agents
        .coding_task(
            &session,
            "Say hello",
            dir.path(),
            None,
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");
    match &outcome.report.outcome {
        CodingOutcome::Completed {
            verification: None, ..
        } => {}
        other => panic!("informational turn should complete: {other:?}"),
    }
    assert!(consumer.text.contains("Hello"));
}

/// E2E-09: an approved operation resumes, executes once, and its tool result
/// is correlated to the assistant tool call by the provider call id (never the
/// canonical runtime id).
#[test]
fn e2e_09_approved_resume_correlates_the_tool_result() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path(), "ASK");
    let runtime = open(dir.path(), "g04-approval-write");
    let session = active_session(&runtime, dir.path());

    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    let outcome = runtime
        .agents
        .coding_task(
            &session,
            "Write the approved file",
            dir.path(),
            None,
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");
    let CodingOutcome::WaitingApproval {
        operation_id,
        approval_id,
    } = &outcome.report.outcome
    else {
        panic!(
            "expected WAITING_APPROVAL, got {:?}",
            outcome.report.outcome
        );
    };
    runtime
        .tools
        .decide_approval(approval_id, true, None)
        .expect("approval recorded");

    runtime
        .agents
        .resume_coding(
            &session,
            &outcome.turn_id,
            operation_id,
            dir.path(),
            None,
            &mut consumer,
            &cancel,
        )
        .expect("approved operation resumes");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("approved.txt")).unwrap(),
        "approved"
    );
    let messages = runtime
        .agents
        .session_messages(&session, 100)
        .expect("messages readable");
    assert!(
        messages.iter().any(|message| {
            message.role == "tool"
                && message.blocks_json.contains("\"type\":\"tool_result\"")
                && message
                    .blocks_json
                    .contains("\"tool_call_id\":\"call_g04_approve\"")
        }),
        "resumed tool result must carry the provider call id: {:?}",
        messages
            .iter()
            .map(|message| (&message.role, &message.blocks_json))
            .collect::<Vec<_>>()
    );
}
