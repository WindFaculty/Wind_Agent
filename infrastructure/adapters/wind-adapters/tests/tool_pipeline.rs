//! G04 pipeline evidence: one execution path, deny/ask never reach the
//! executor, approval binding, cancellation and crash reconciliation.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use serde_json::json;
use wind_adapters::messaging::EventStore;
use wind_adapters::persistence::{
    ApprovalRequestRepository, EventRepository, PrincipalRepository, SessionRepository,
    ToolAttemptRepository, ToolAttemptRow, ToolOperationRepository, ToolOperationRow,
    TurnRepository, WorkspaceRepository,
};
use wind_adapters::tools::{
    builtin_registry, DispatchOutcome, DispatchRequest, OutputSpill, PipelineConfig,
    ProcessManager, ToolPipeline,
};
use wind_agent::TurnState;
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{Clock, IdSource};
use wind_kernel::{
    OperationId, PrincipalId, SessionId, Timestamp, ToolCallId, TurnId, WorkspaceId,
};
use wind_model::domain::CancelToken;
use wind_platform::database::{OwnerInfo, Storage, StorageOptions, StoragePaths};
use wind_platform::messaging::EventBus;
use wind_security::ApprovalState;
use wind_security::CapabilityBroker;
use wind_security::{
    ApprovalService, PolicyConfig, PolicyEngine, SandboxCapabilities, SandboxConfig, SandboxService,
};
use wind_session::domain::rows::{SessionRow, TurnRow};
use wind_session::SessionState;
use wind_tooling::domain::{CanonicalToolCall, ExecutionOutcome, ToolCallScope};
use wind_tooling::ToolOperationState;
use wind_workspace::authority::{resolve_context, WorkspaceContextOptions};
use wind_workspace::ResolvedWorkspace;
use wind_workspace::{PrincipalRow, WorkspaceRow};

struct Fixture {
    _dir: tempfile::TempDir,
    pipeline: ToolPipeline,
    service: ApprovalService,
    workspace: wind_workspace::ResolvedWorkspaceContext,
    ids: Arc<DeterministicIds>,
    metrics: Arc<wind_adapters::tools::PipelineMetrics>,
    bus: Arc<EventBus>,
}

/// Records spilled output so tests can prove large results leave the inline
/// stream and land behind an artifact reference.
#[derive(Default)]
struct CapturingSpill {
    bytes: std::sync::Mutex<Vec<u8>>,
    kind: std::sync::Mutex<String>,
}

impl OutputSpill for CapturingSpill {
    fn spill(
        &self,
        _operation: &wind_tooling::domain::ToolOperation,
        _attempt_id: &str,
        kind: &str,
        bytes: Vec<u8>,
    ) -> Result<wind_kernel::ArtifactId, wind_adapters::tools::ToolError> {
        *self.bytes.lock().unwrap() = bytes;
        *self.kind.lock().unwrap() = kind.to_string();
        wind_kernel::ArtifactId::new("art_0001")
            .map_err(|error| wind_adapters::tools::ToolError::Invariant(error.to_string()))
    }
}

fn fixture() -> Fixture {
    fixture_with_spill(None)
}

fn fixture_with_spill(spill: Option<Arc<dyn OutputSpill>>) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("file.txt"), "inside-content").unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src").join("main.rs"), "fn main() {}").unwrap();

    let paths = StoragePaths::from_workspace(dir.path(), ".wind").unwrap();
    let storage = Arc::new(
        Storage::open(
            paths,
            StorageOptions::default(),
            OwnerInfo::new("g04-pipeline"),
        )
        .unwrap(),
    );
    let clock = Arc::new(FakeClock::new(
        Timestamp::from_unix_seconds(1_800_000_000).unwrap(),
    ));
    let ids = Arc::new(DeterministicIds::new());
    let bus = Arc::new(EventBus::new());
    let events = EventStore::new(
        Arc::clone(&storage),
        ids.clone() as Arc<dyn IdSource>,
        clock.clone() as Arc<dyn Clock>,
    );
    seed_session(&storage, &ids);

    let canonical_root = std::fs::canonicalize(dir.path())
        .unwrap()
        .display()
        .to_string();
    let resolved = ResolvedWorkspace {
        workspace_id: WorkspaceId::new("wsp_1").unwrap(),
        principal_id: PrincipalId::new("prn_1").unwrap(),
        canonical_root: canonical_root.clone(),
        resolved_at: Timestamp::from_unix_seconds(0).unwrap(),
    };
    let workspace = resolve_context(
        &resolved,
        WorkspaceContextOptions::default().with_capabilities([
            "fs.read",
            "fs.write",
            "process.exec",
            "git.read",
        ]),
        1,
    )
    .unwrap();

    let policy = Arc::new(PolicyEngine::new(PolicyConfig::default()).unwrap());
    let approval = ApprovalService::new(
        Arc::clone(&storage),
        ids.clone() as Arc<dyn IdSource>,
        clock.clone() as Arc<dyn Clock>,
        Arc::new(wind_adapters::persistence::SqliteApprovalStore),
    );
    let sandbox = SandboxService::new(
        SandboxConfig::default(),
        SandboxCapabilities {
            os: "test".to_string(),
            process_tree_job_object: true,
            appcontainer: false,
            network_isolation: false,
            filesystem_isolation: false,
        },
    )
    .unwrap();
    let processes = Arc::new(ProcessManager::new("test"));
    let pipeline = ToolPipeline::new(
        Arc::clone(&storage),
        events,
        Arc::clone(&bus),
        Arc::new(builtin_registry().unwrap()),
        policy,
        approval.clone(),
        sandbox,
        processes,
        ids.clone() as Arc<dyn IdSource>,
        clock.clone() as Arc<dyn Clock>,
        spill,
        PipelineConfig::default(),
    )
    .with_broker(Arc::new(CapabilityBroker::permissive(dir.path())));
    let metrics = pipeline.metrics();
    Fixture {
        _dir: dir,
        pipeline,
        service: approval,
        workspace,
        ids,
        metrics,
        bus,
    }
}

fn seed_session(storage: &Storage, _ids: &DeterministicIds) {
    let principal = PrincipalId::new("prn_1").unwrap();
    let workspace = WorkspaceId::new("wsp_1").unwrap();
    let session = SessionId::new("ses_1").unwrap();
    let turn = TurnId::new("trn_1").unwrap();
    storage
        .commit(move |tx| {
            PrincipalRepository.upsert(
                tx,
                &PrincipalRow {
                    principal_id: principal.clone(),
                    kind: "local_user".to_string(),
                    display_name: None,
                    created_at: Timestamp::from_unix_seconds(0).unwrap(),
                },
            )?;
            WorkspaceRepository.insert(
                tx,
                &WorkspaceRow {
                    workspace_id: workspace.clone(),
                    principal_id: principal.clone(),
                    canonical_root: "C:/fixture".to_string(),
                    created_at: Timestamp::from_unix_seconds(0).unwrap(),
                    archived_at: None,
                },
            )?;
            SessionRepository.insert(
                tx,
                &SessionRow {
                    session_id: session.clone(),
                    principal_id: principal.clone(),
                    workspace_id: workspace.clone(),
                    state: SessionState::Active,
                    revision: 0,
                    mode: wind_session::SessionMode::New,
                    forked_from_session_id: None,
                    archived_at: None,
                    created_at: Timestamp::from_unix_seconds(0).unwrap(),
                    updated_at: Timestamp::from_unix_seconds(0).unwrap(),
                },
            )?;
            TurnRepository.insert(
                tx,
                &TurnRow {
                    turn_id: turn.clone(),
                    session_id: session.clone(),
                    ordinal: 1,
                    state: TurnState::Running,
                    execution_phase: Some(wind_agent::TurnPhase::WaitingTool),
                    revision: 0,
                    created_at: Timestamp::from_unix_seconds(0).unwrap(),
                    updated_at: Timestamp::from_unix_seconds(0).unwrap(),
                },
            )
        })
        .unwrap();
}

fn call(fixture: &Fixture, tool_name: &str, arguments: serde_json::Value) -> CanonicalToolCall {
    CanonicalToolCall {
        tool_call_id: ToolCallId::new(format!(
            "tl_{}",
            fixture.ids.next_id(wind_kernel::IdKind::ToolCall)
        ))
        .unwrap(),
        model_request_id: "mreq_1".to_string(),
        model_response_index: 0,
        tool_name: tool_name.to_string(),
        normalized_arguments: arguments,
        scope: ToolCallScope {
            workspace_id: fixture.workspace.workspace_id.clone(),
            turn_id: TurnId::new("trn_1").unwrap(),
        },
    }
}

fn request(fixture: &Fixture, call: CanonicalToolCall) -> DispatchRequest {
    DispatchRequest {
        tool_call: call,
        session_id: SessionId::new("ses_1").unwrap(),
        workspace: fixture.workspace.clone(),
    }
}

#[test]
fn unknown_tool_is_rejected_before_any_operation() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    let error = fixture
        .pipeline
        .dispatch(
            &request(&fixture, call(&fixture, "nope", json!({}))),
            &cancel,
        )
        .unwrap_err();
    assert!(matches!(
        error,
        wind_adapters::tools::ToolError::UnknownTool(_)
    ));
    assert_eq!(
        fixture.metrics.executor_invocations.load(Ordering::Relaxed),
        0
    );
}

#[test]
fn read_file_runs_through_the_single_pipeline() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    let outcome = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(&fixture, "read_file", json!({"path": "file.txt"})),
            ),
            &cancel,
        )
        .unwrap();
    let DispatchOutcome::Completed(result) = outcome else {
        panic!("expected a completed read");
    };
    assert_eq!(result.execution_outcome, ExecutionOutcome::Succeeded);
    assert_eq!(
        fixture.metrics.executor_invocations.load(Ordering::Relaxed),
        1
    );

    // Ledger: operation SUCCEEDED + one attempt + one final result.
    let session = SessionId::new("ses_1").unwrap();
    let operations = fixture.pipeline.registry().definitions().len();
    assert!(operations >= 10);
    let operation = fixture
        .storage_ref()
        .read(move |conn| ToolOperationRepository.list_by_session(conn, &session))
        .unwrap();
    assert_eq!(operation.len(), 1);
    assert_eq!(operation[0].state, ToolOperationState::Succeeded);
    let op_id = operation[0].operation_id.clone();
    let attempts = fixture
        .storage_ref()
        .read(move |conn| ToolAttemptRepository.list_by_operation(conn, &op_id))
        .unwrap();
    assert_eq!(attempts.len(), 1);
    assert!(attempts[0].dispatch_marker_at.is_some());
}

#[test]
fn denied_path_never_reaches_the_executor() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    let outcome = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(&fixture, "read_file", json!({"path": "../../secret.txt"})),
            ),
            &cancel,
        )
        .unwrap();
    let DispatchOutcome::Completed(result) = outcome else {
        panic!("expected completed denial");
    };
    assert_eq!(result.execution_outcome, ExecutionOutcome::Failed);
    assert_eq!(
        fixture.metrics.executor_invocations.load(Ordering::Relaxed),
        0
    );
    let session = SessionId::new("ses_1").unwrap();
    let operations = fixture
        .storage_ref()
        .read(move |conn| ToolOperationRepository.list_by_session(conn, &session))
        .unwrap();
    assert_eq!(operations[0].state, ToolOperationState::Denied);
}

#[test]
fn mutation_asks_then_approval_releases_exactly_once() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    let target = fixture.workspace.canonical_root.join("new.txt");
    let outcome = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(
                    &fixture,
                    "write_file",
                    json!({"path": "new.txt", "content": "hello"}),
                ),
            ),
            &cancel,
        )
        .unwrap();
    let DispatchOutcome::WaitingApproval {
        operation_id,
        approval_id,
    } = outcome
    else {
        panic!("mutation must wait for approval");
    };
    assert_eq!(
        fixture.metrics.executor_invocations.load(Ordering::Relaxed),
        0
    );
    assert!(!target.exists(), "no file before approval");

    // Approve, then resume.
    fixture
        .service
        .decide(
            &approval_id,
            &PrincipalId::new("prn_1").unwrap(),
            true,
            None,
        )
        .unwrap();
    let resumed = fixture
        .pipeline
        .resume_after_approval(&operation_id, &fixture.workspace, &cancel)
        .unwrap();
    let DispatchOutcome::Completed(result) = resumed else {
        panic!("approved operation must execute");
    };
    assert_eq!(result.execution_outcome, ExecutionOutcome::Succeeded);
    assert_eq!(target, fixture.workspace.canonical_root.join("new.txt"));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "hello");

    // One-shot: a second execute of the same operation must not run.
    let again = fixture
        .pipeline
        .resume_after_approval(&operation_id, &fixture.workspace, &cancel);
    assert!(again.is_err());
    assert_eq!(
        fixture.metrics.executor_invocations.load(Ordering::Relaxed),
        1
    );
}

#[test]
fn tampered_operation_after_approval_does_not_execute() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    let outcome = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(
                    &fixture,
                    "write_file",
                    json!({"path": "tamper.txt", "content": "original"}),
                ),
            ),
            &cancel,
        )
        .unwrap();
    let DispatchOutcome::WaitingApproval {
        operation_id,
        approval_id,
    } = outcome
    else {
        panic!("expected approval");
    };
    fixture
        .service
        .decide(
            &approval_id,
            &PrincipalId::new("prn_1").unwrap(),
            true,
            None,
        )
        .unwrap();

    // Change the operation's canonical arguments behind the approval. The
    // statement is a literal because the fixture owns the values; binding no
    // parameters keeps this adapter test free of a direct SQLite dependency.
    let id = operation_id.clone();
    fixture
        .storage_ref()
        .commit(move |tx| {
            let sql = format!(
                "UPDATE tool_operations SET arguments_json = '{}', arguments_hash = '{}' \
                 WHERE operation_id = '{}'",
                r#"{"path":"tamper.txt","content":"changed"}"#.replace('\'', "''"),
                "different-hash",
                id.as_str()
            );
            tx.raw().execute(&sql, ())?;
            Ok(())
        })
        .unwrap();

    let result = fixture
        .pipeline
        .resume_after_approval(&operation_id, &fixture.workspace, &cancel);
    assert!(result.is_err(), "tampered operation must be rejected");
    assert!(!fixture.workspace.canonical_root.join("tamper.txt").exists());
    assert_eq!(
        fixture.metrics.executor_invocations.load(Ordering::Relaxed),
        0
    );
}

#[test]
fn crash_after_dispatch_becomes_outcome_unknown_without_replay() {
    let fixture = fixture();
    // Simulate a crash that left an operation DISPATCHING with no receipt.
    let operation_id = OperationId::new("op_crashed").unwrap();
    fixture
        .storage_ref()
        .commit({
            let operation_id = operation_id.clone();
            move |tx| {
                ToolOperationRepository.insert(
                    tx,
                    &ToolOperationRow {
                        operation_id: operation_id.clone(),
                        tool_call_id: ToolCallId::new("tl_crashed").unwrap(),
                        session_id: SessionId::new("ses_1").unwrap(),
                        turn_id: Some(TurnId::new("trn_1").unwrap()),
                        task_id: None,
                        tool_id: "write_file".to_string(),
                        tool_version: 1,
                        principal_id: PrincipalId::new("prn_1").unwrap(),
                        workspace_id: WorkspaceId::new("wsp_1").unwrap(),
                        arguments_json: r#"{"path":"crash.txt","content":"x"}"#.to_string(),
                        arguments_hash: "h".to_string(),
                        side_effect_class: "WORKSPACE_MUTATION".to_string(),
                        state: ToolOperationState::Dispatching,
                        policy_outcome: Some("ALLOW".to_string()),
                        policy_reason: None,
                        policy_version: Some(1),
                        created_at: Timestamp::from_unix_seconds(1).unwrap(),
                        updated_at: Timestamp::from_unix_seconds(1).unwrap(),
                        authorized_at: Some(Timestamp::from_unix_seconds(1).unwrap()),
                        dispatched_at: Some(Timestamp::from_unix_seconds(1).unwrap()),
                        finished_at: None,
                        error_kind: None,
                        error_code: None,
                        error_message_safe: None,
                    },
                )?;
                ToolAttemptRepository.insert(
                    tx,
                    &ToolAttemptRow {
                        attempt_id: "att_crashed".to_string(),
                        operation_id: operation_id.clone(),
                        attempt_number: 1,
                        state: wind_tooling::ToolAttemptState::Dispatching,
                        runtime_generation: "gen".to_string(),
                        dispatch_marker_at: Some(Timestamp::from_unix_seconds(1).unwrap()),
                        process_id: None,
                        os_pid: None,
                        started_at: Some(Timestamp::from_unix_seconds(1).unwrap()),
                        finished_at: None,
                        execution_outcome: None,
                        effect_status: None,
                        exit_code: None,
                        output_json: None,
                        error_json: None,
                    },
                )?;
                Ok(())
            }
        })
        .unwrap();

    let report = fixture.pipeline.reconcile().unwrap();
    assert_eq!(report.unknown_operations, 1);
    let id = operation_id.clone();
    let row = fixture
        .storage_ref()
        .read(move |conn| ToolOperationRepository.get(conn, &id))
        .unwrap()
        .unwrap();
    assert_eq!(row.state, ToolOperationState::OutcomeUnknown);
    assert_eq!(
        fixture.metrics.executor_invocations.load(Ordering::Relaxed),
        0
    );
}

#[test]
fn record_is_schema_validated_before_operation_creation() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    let error = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(&fixture, "read_file", json!({"path": 5, "extra": true})),
            ),
            &cancel,
        )
        .unwrap_err();
    assert!(matches!(
        error,
        wind_adapters::tools::ToolError::SchemaInvalid { .. }
    ));
    let session = SessionId::new("ses_1").unwrap();
    let operations = fixture
        .storage_ref()
        .read(move |conn| ToolOperationRepository.list_by_session(conn, &session))
        .unwrap();
    assert!(
        operations.is_empty(),
        "invalid calls never create operations"
    );
}

#[test]
fn cancelled_token_stops_dispatch() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    cancel.cancel();
    let error = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(&fixture, "read_file", json!({"path": "file.txt"})),
            ),
            &cancel,
        )
        .unwrap_err();
    assert!(error.is_cancelled());
    assert_eq!(
        fixture.metrics.executor_invocations.load(Ordering::Relaxed),
        0
    );
}

// Extra accessors for evidence assertions.
impl Fixture {
    fn storage_ref(&self) -> &Arc<Storage> {
        self.pipeline.storage()
    }
}

fn read_output(fixture: &Fixture, arguments: serde_json::Value) -> serde_json::Value {
    let cancel = CancelToken::new();
    let outcome = fixture
        .pipeline
        .dispatch(
            &request(fixture, call(fixture, "read_file", arguments)),
            &cancel,
        )
        .expect("read dispatches");
    let DispatchOutcome::Completed(result) = outcome else {
        panic!("read must complete");
    };
    assert_eq!(result.execution_outcome, ExecutionOutcome::Succeeded);
    result.output.data.unwrap_or(serde_json::Value::Null)
}

#[test]
fn unicode_workspace_filenames_are_readable() {
    let fixture = fixture();
    let name = "dữ-liệu-🌏.txt";
    std::fs::write(
        fixture.workspace.canonical_root.join(name),
        "nội dung tiếng Việt",
    )
    .unwrap();
    let data = read_output(&fixture, json!({"path": name}));
    assert_eq!(data["binary"], serde_json::json!(false));
    assert_eq!(data["content"], serde_json::json!("nội dung tiếng Việt"));
}

#[test]
fn binary_files_are_flagged_and_never_inlined() {
    let fixture = fixture();
    std::fs::write(
        fixture.workspace.canonical_root.join("blob.bin"),
        [0u8, 1, 2, 3, 0, 255],
    )
    .unwrap();
    let data = read_output(&fixture, json!({"path": "blob.bin"}));
    assert_eq!(data["binary"], serde_json::json!(true));
    assert!(
        data.get("content").is_none(),
        "binary content must not inline"
    );
    assert_eq!(data["total_bytes"], serde_json::json!(6));
}

#[test]
fn large_files_spill_behind_an_artifact_reference() {
    let spill = Arc::new(CapturingSpill::default());
    let fixture = fixture_with_spill(Some(Arc::clone(&spill) as Arc<dyn OutputSpill>));
    let payload = "0123456789".repeat(30_000);
    std::fs::write(fixture.workspace.canonical_root.join("large.txt"), &payload).unwrap();
    let data = read_output(&fixture, json!({"path": "large.txt", "max_bytes": 200_000}));
    assert_eq!(data["truncated"], serde_json::json!(true));
    assert_eq!(data["artifact_id"], serde_json::json!("art_0001"));
    assert!(
        data.get("content").is_none(),
        "spilled content must not inline"
    );
    assert_eq!(spill.bytes.lock().unwrap().len(), payload.len());
    assert_eq!(&*spill.kind.lock().unwrap(), "file-content");
}

/// WA01 B07: when the spill cannot write (typed out-of-space), the tool fails
/// closed with a finite reason: no artifact reference, no inline fallback and
/// no partial artifact metadata. The ledger records a FAILED operation with
/// the storage error code.
#[test]
fn spill_failure_fails_closed_with_a_finite_reason() {
    struct FailingSpill;
    impl OutputSpill for FailingSpill {
        fn spill(
            &self,
            _operation: &wind_tooling::domain::ToolOperation,
            _attempt_id: &str,
            _kind: &str,
            _bytes: Vec<u8>,
        ) -> Result<wind_kernel::ArtifactId, wind_adapters::tools::ToolError> {
            Err(wind_adapters::tools::ToolError::InsufficientStorage(
                "insufficient disk space: test floor".to_string(),
            ))
        }
    }
    let fixture = fixture_with_spill(Some(Arc::new(FailingSpill) as Arc<dyn OutputSpill>));
    let payload = "0123456789".repeat(30_000);
    std::fs::write(fixture.workspace.canonical_root.join("large.txt"), &payload).unwrap();

    let cancel = CancelToken::new();
    let error = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(
                    &fixture,
                    "read_file",
                    json!({"path": "large.txt", "max_bytes": 200_000}),
                ),
            ),
            &cancel,
        )
        .unwrap_err();
    assert!(
        matches!(
            error,
            wind_adapters::tools::ToolError::InsufficientStorage(_)
        ),
        "expected the typed out-of-space failure, got {error:?}"
    );
    assert!(
        error.message_safe().contains("insufficient disk space"),
        "the reason must be finite and typed: {error}"
    );

    let conn = rusqlite::Connection::open(fixture._dir.path().join(".wind/state/wind.db")).unwrap();
    let artifacts: i64 = conn
        .query_row("SELECT COUNT(*) FROM artifacts", [], |row| row.get(0))
        .unwrap();
    assert_eq!(artifacts, 0, "no artifact row may survive a failed spill");
    let (state, code): (String, Option<String>) = conn
        .query_row(
            "SELECT state, error_code FROM tool_operations ORDER BY rowid DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, "FAILED");
    assert_eq!(code.as_deref(), Some("STORAGE_ERROR"));
}

#[cfg(windows)]
#[test]
fn locked_files_fail_closed_without_partial_output() {
    use std::os::windows::fs::OpenOptionsExt;
    let fixture = fixture();
    let target = fixture.workspace.canonical_root.join("file.txt");
    let _lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(&target)
        .unwrap();
    let cancel = CancelToken::new();
    let error = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(&fixture, "read_file", json!({"path": "file.txt"})),
            ),
            &cancel,
        )
        .unwrap_err();
    assert!(
        matches!(
            error,
            wind_adapters::tools::ToolError::Io(_) | wind_adapters::tools::ToolError::Path(_)
        ),
        "expected an IO failure, got {error:?}"
    );
}

/// E2E-08: a user edit between the agent's read and its patch wins; the stale
/// mutation is a CONFLICT and never overwrites the user's bytes.
#[test]
fn e2e_08_user_edits_win_over_a_stale_patch() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    let target = fixture.workspace.canonical_root.join("file.txt");

    // The agent reads the file and learns its hash.
    let read = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(&fixture, "read_file", json!({"path": "file.txt"})),
            ),
            &cancel,
        )
        .unwrap();
    let DispatchOutcome::Completed(read) = read else {
        panic!("read must complete");
    };
    let expected = read.output.data.unwrap()["content_hash"]
        .as_str()
        .unwrap()
        .to_string();

    // The user modifies the file before the patch is applied.
    std::fs::write(&target, "user-change").unwrap();

    let pending = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(
                    &fixture,
                    "edit_file",
                    json!({
                        "path": "file.txt",
                        "expected_hash": expected,
                        "find": "inside-content",
                        "replace": "agent-change",
                    }),
                ),
            ),
            &cancel,
        )
        .unwrap();
    let DispatchOutcome::WaitingApproval {
        operation_id,
        approval_id,
    } = pending
    else {
        panic!("mutation must wait for approval");
    };
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "user-change");

    fixture
        .service
        .decide(
            &approval_id,
            &PrincipalId::new("prn_1").unwrap(),
            true,
            None,
        )
        .unwrap();
    let result = fixture
        .pipeline
        .resume_after_approval(&operation_id, &fixture.workspace, &cancel);
    let error = result.expect_err("stale patch must conflict");
    assert!(
        matches!(
            error,
            wind_adapters::tools::ToolError::PreconditionChanged(_)
                | wind_adapters::tools::ToolError::Path(_)
        ),
        "expected a precondition conflict, got {error:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "user-change",
        "user changes must be preserved"
    );
}

#[test]
fn approvals_persist_through_restart() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    let outcome = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(
                    &fixture,
                    "write_file",
                    json!({"path": "restart.txt", "content": "x"}),
                ),
            ),
            &cancel,
        )
        .unwrap();
    let DispatchOutcome::WaitingApproval { approval_id, .. } = outcome else {
        panic!("expected approval");
    };
    let pending = fixture
        .storage_ref()
        .read(|conn| ApprovalRequestRepository.list_pending(conn))
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].approval_id, approval_id);
    assert_eq!(pending[0].state, ApprovalState::Pending);
}

/// Durable terminal `tool.operation.finished` events for one operation.
fn terminal_events_for(fixture: &Fixture, operation_id: &OperationId) -> usize {
    let session = SessionId::new("ses_1").unwrap();
    let operation = operation_id.as_str().to_string();
    fixture
        .storage_ref()
        .read(move |conn| EventRepository.read_after(conn, &session, 0, 10_000))
        .unwrap()
        .into_iter()
        .filter(|row| row.kind == "tool.operation.finished" && row.payload.contains(&operation))
        .count()
}

/// P00.2 (B04): a stale tool transition loses the compare-and-set and publishes
/// no second terminal event. Simulates the race:
///
/// ```text
/// Thread A: DISPATCHING -> SUCCEEDED   (wins, one terminal event)
/// Thread B: DISPATCHING -> FAILED      (stale `from`, must lose)
/// ```
///
/// `SUCCEEDED` is the tool ledger's COMPLETED-equivalent terminal state; the
/// CAS primitive is `ToolOperationRepository::transition`.
#[test]
fn stale_tool_transition_does_not_publish_a_second_terminal_event() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    let turn = TurnId::new("trn_1").unwrap();

    // Thread A wins: a real read reaches its terminal state and publishes once.
    let outcome = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(&fixture, "read_file", json!({"path": "file.txt"})),
            ),
            &cancel,
        )
        .unwrap();
    let DispatchOutcome::Completed(result) = outcome else {
        panic!("read must complete");
    };
    assert_eq!(result.execution_outcome, ExecutionOutcome::Succeeded);

    let operation_id = fixture
        .storage_ref()
        .read(move |conn| ToolOperationRepository.list_by_turn(conn, &turn))
        .unwrap()
        .into_iter()
        .next()
        .expect("the read created exactly one operation")
        .operation_id;
    assert_eq!(
        terminal_events_for(&fixture, &operation_id),
        1,
        "the winning transition publishes exactly one terminal event"
    );
    let published_before = fixture.bus.published_count();

    // Thread B still holds the pre-A DISPATCHING state and tries to finish the
    // same operation as FAILED. The compare-and-set must reject it.
    let changed = fixture
        .storage_ref()
        .commit({
            let operation_id = operation_id.clone();
            move |tx| {
                ToolOperationRepository.transition(
                    tx,
                    &operation_id,
                    ToolOperationState::Dispatching,
                    ToolOperationState::Failed,
                    Timestamp::from_unix_seconds(1_800_000_100).unwrap(),
                )
            }
        })
        .unwrap();
    assert!(
        !changed,
        "a stale transition must not change an operation that is already terminal"
    );

    // Recovery must not resurrect the resolved operation either.
    let report = fixture.pipeline.reconcile().unwrap();
    assert_eq!(report.unknown_operations, 0);

    let operation = fixture
        .storage_ref()
        .read({
            let operation_id = operation_id.clone();
            move |conn| ToolOperationRepository.get(conn, &operation_id)
        })
        .unwrap()
        .unwrap();
    assert_eq!(operation.state, ToolOperationState::Succeeded);
    assert_eq!(
        terminal_events_for(&fixture, &operation_id),
        1,
        "a stale transition must not publish a second terminal event"
    );
    assert_eq!(
        fixture.bus.published_count(),
        published_before,
        "a stale transition must not publish a second terminal event"
    );
}

#[test]
fn recursive_read_tools_do_not_disclose_control_plane_files() {
    let fixture = fixture();
    std::fs::create_dir_all(fixture.workspace.canonical_root.join("config")).unwrap();
    std::fs::create_dir_all(fixture.workspace.canonical_root.join(".windagent/audit")).unwrap();
    std::fs::write(
        fixture.workspace.canonical_root.join("config/policy.toml"),
        "policy-marker",
    )
    .unwrap();
    std::fs::write(
        fixture
            .workspace
            .canonical_root
            .join(".windagent/audit/audit.log"),
        "audit-marker",
    )
    .unwrap();

    let grep = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(&fixture, "grep_text", json!({"pattern": "marker"})),
            ),
            &CancelToken::new(),
        )
        .unwrap();
    let DispatchOutcome::Completed(result) = grep else {
        panic!("grep must complete");
    };
    let output = result.output.data.unwrap();
    assert!(!output.to_string().contains("policy-marker"));
    assert!(!output.to_string().contains("audit-marker"));

    let search = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(&fixture, "search_files", json!({"pattern": "**/*"})),
            ),
            &CancelToken::new(),
        )
        .unwrap();
    let DispatchOutcome::Completed(result) = search else {
        panic!("search must complete");
    };
    let output = result.output.data.unwrap();
    assert!(!output.to_string().contains("config/policy.toml"));
    assert!(!output.to_string().contains(".windagent/audit/audit.log"));
}
