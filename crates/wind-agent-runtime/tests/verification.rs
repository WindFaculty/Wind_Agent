//! G04-11/12 completion semantics: a turn/task can only be `COMPLETED` when
//! every required deterministic check executed and passed. Model confidence is
//! never evidence.

use std::sync::Arc;

use serde_json::{json, Value};
use wind_agent_runtime::{ToolDispatch, ToolDispatchOutcome, VerificationRunner};
use wind_contracts::dto::{
    CanonicalToolCall, EffectStatus, ExecutionOutcome, ToolOutput, ToolResult,
};
use wind_contracts::fixtures::{DeterministicIds, FakeClock};
use wind_contracts::model::CancelToken;
use wind_contracts::tool::{
    VerificationCheckResult, VerificationCriterion, VerificationRequest, VerificationResult,
};
use wind_contracts::{Clock, IdSource};
use wind_domain::{
    OperationId, PrincipalId, SessionId, SessionState, Timestamp, TurnId, TurnState,
    VerificationState, WorkspaceId,
};
use wind_storage::{
    OwnerInfo, PrincipalRepository, PrincipalRow, SessionRepository, SessionRow, Storage,
    StorageOptions, StoragePaths, TurnRepository, TurnRow, VerificationRunRepository,
    WorkspaceRepository, WorkspaceRow,
};
use wind_workspace::authority::{resolve_context, WorkspaceContextOptions};
use wind_workspace::ResolvedWorkspace;

/// Scripted dispatch: answers based on the tool and arguments.
struct FakeDispatch {
    exit_code: i64,
    content_hash: String,
}

impl ToolDispatch for FakeDispatch {
    fn tool_schemas(&self) -> Vec<wind_contracts::dto::ToolSchema> {
        Vec::new()
    }

    fn dispatch_call(
        &self,
        call: &CanonicalToolCall,
        _session_id: &SessionId,
        _workspace: &wind_workspace::ResolvedWorkspaceContext,
        _cancel: &CancelToken,
    ) -> Result<ToolDispatchOutcome, wind_domain::RuntimeError> {
        let data = match call.tool_name.as_str() {
            "exec" => {
                json!({"ok": self.exit_code == 0, "exit_code": self.exit_code, "state": "EXITED"})
            }
            "read_file" => json!({"ok": true, "content_hash": self.content_hash, "content": "x"}),
            _ => json!({"ok": true}),
        };
        Ok(ToolDispatchOutcome::Completed(ToolResult {
            tool_call_id: call.tool_call_id.clone(),
            attempt_id: "att_1".to_string(),
            execution_outcome: ExecutionOutcome::Succeeded,
            effect_status: EffectStatus::NotApplied,
            output: ToolOutput {
                summary: "fake".to_string(),
                artifact_refs: Vec::new(),
                data: Some(data),
            },
            evidence: Vec::new(),
            error: None,
        }))
    }

    fn resume_operation(
        &self,
        _operation_id: &OperationId,
        _workspace: &wind_workspace::ResolvedWorkspaceContext,
        _cancel: &CancelToken,
    ) -> Result<ToolDispatchOutcome, wind_domain::RuntimeError> {
        Err(wind_domain::RuntimeError::new(
            wind_domain::ErrorCode::Internal,
            "not scripted",
            "test",
        ))
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    storage: Arc<Storage>,
    runner: VerificationRunner,
    workspace: wind_workspace::ResolvedWorkspaceContext,
}

fn fixture(exit_code: i64, content_hash: &str) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("file.txt"), "inside").unwrap();
    let paths = StoragePaths::from_workspace(dir.path(), ".wind").unwrap();
    let storage = Arc::new(
        Storage::open(
            paths,
            StorageOptions::default(),
            OwnerInfo::new("verify-test"),
        )
        .unwrap(),
    );
    let clock = Arc::new(FakeClock::new(
        Timestamp::from_unix_seconds(1_800_000_000).unwrap(),
    ));
    let ids: Arc<dyn IdSource> = Arc::new(DeterministicIds::new());
    seed_session(&storage);
    let canonical = std::fs::canonicalize(dir.path()).unwrap();
    let resolved = ResolvedWorkspace {
        workspace_id: WorkspaceId::new("wsp_v").unwrap(),
        principal_id: PrincipalId::new("prn_v").unwrap(),
        canonical_root: canonical.display().to_string(),
        resolved_at: Timestamp::from_unix_seconds(0).unwrap(),
    };
    let workspace = resolve_context(&resolved, WorkspaceContextOptions::default(), 1).unwrap();
    let dispatch: Arc<dyn ToolDispatch> = Arc::new(FakeDispatch {
        exit_code,
        content_hash: content_hash.to_string(),
    });
    let runner = VerificationRunner::new(
        Arc::clone(&storage),
        Arc::clone(&ids),
        clock.clone() as Arc<dyn Clock>,
        dispatch,
    );
    Fixture {
        _dir: dir,
        storage,
        runner,
        workspace,
    }
}

fn seed_session(storage: &Storage) {
    storage
        .commit(|tx| {
            PrincipalRepository.upsert(
                tx,
                &PrincipalRow {
                    principal_id: PrincipalId::new("prn_v").unwrap(),
                    kind: "local_user".to_string(),
                    display_name: None,
                    created_at: Timestamp::from_unix_seconds(0).unwrap(),
                },
            )?;
            WorkspaceRepository.insert(
                tx,
                &WorkspaceRow {
                    workspace_id: WorkspaceId::new("wsp_v").unwrap(),
                    principal_id: PrincipalId::new("prn_v").unwrap(),
                    canonical_root: "C:/v".to_string(),
                    created_at: Timestamp::from_unix_seconds(0).unwrap(),
                    archived_at: None,
                },
            )?;
            SessionRepository.insert(
                tx,
                &SessionRow {
                    session_id: SessionId::new("ses_v").unwrap(),
                    principal_id: PrincipalId::new("prn_v").unwrap(),
                    workspace_id: WorkspaceId::new("wsp_v").unwrap(),
                    state: SessionState::Active,
                    revision: 0,
                    mode: wind_domain::SessionMode::New,
                    forked_from_session_id: None,
                    archived_at: None,
                    created_at: Timestamp::from_unix_seconds(0).unwrap(),
                    updated_at: Timestamp::from_unix_seconds(0).unwrap(),
                },
            )?;
            TurnRepository.insert(
                tx,
                &TurnRow {
                    turn_id: TurnId::new("trn_v").unwrap(),
                    session_id: SessionId::new("ses_v").unwrap(),
                    ordinal: 1,
                    state: TurnState::Running,
                    execution_phase: Some(wind_domain::TurnPhase::Verifying),
                    revision: 0,
                    created_at: Timestamp::from_unix_seconds(0).unwrap(),
                    updated_at: Timestamp::from_unix_seconds(0).unwrap(),
                },
            )
        })
        .unwrap();
}

fn plan(criteria: Vec<VerificationCriterion>) -> VerificationRequest {
    VerificationRequest {
        verification_id: "ver_test_1".to_string(),
        session_id: SessionId::new("ses_v").unwrap(),
        turn_id: TurnId::new("trn_v").unwrap(),
        task_id: None,
        plan_version: 1,
        criteria,
    }
}

fn criterion(id: &str, kind: &str, params: Value) -> VerificationCriterion {
    VerificationCriterion {
        criterion_id: id.to_string(),
        kind: kind.to_string(),
        required: true,
        params,
    }
}

#[test]
fn passing_command_verifies_and_completes() {
    let fixture = fixture(0, "hash-a");
    let cancel = CancelToken::new();
    let result = fixture
        .runner
        .run(
            &plan(vec![criterion(
                "tests",
                "command_exit_zero",
                json!({"executable": "cargo", "args": ["test"]}),
            )]),
            &fixture.workspace,
            &cancel,
        )
        .unwrap();
    assert_eq!(result.state, VerificationState::Passed);
    assert!(result.is_pass());
    let run = fixture
        .storage
        .read(|conn| {
            VerificationRunRepository.latest_for_turn(conn, &TurnId::new("trn_v").unwrap())
        })
        .unwrap()
        .unwrap();
    assert_eq!(run.state, VerificationState::Passed);
}

#[test]
fn failing_command_never_completes() {
    let fixture = fixture(1, "hash-a");
    let cancel = CancelToken::new();
    let result = fixture
        .runner
        .run(
            &plan(vec![criterion(
                "tests",
                "command_exit_zero",
                json!({"executable": "cargo", "args": ["test"]}),
            )]),
            &fixture.workspace,
            &cancel,
        )
        .unwrap();
    assert_eq!(result.state, VerificationState::Failed);
    assert!(!result.is_pass());
    assert!(result
        .results
        .iter()
        .all(|check: &VerificationCheckResult| check.executed && !check.passed));
}

#[test]
fn unexecuted_or_unknown_checks_are_inconclusive() {
    let fixture = fixture(0, "hash-a");
    let cancel = CancelToken::new();
    let result = fixture
        .runner
        .run(
            &plan(vec![criterion("mystery", "not_a_kind", json!({}))]),
            &fixture.workspace,
            &cancel,
        )
        .unwrap();
    assert_eq!(result.state, VerificationState::Inconclusive);
    assert!(!result.is_pass());
}

#[test]
fn hash_criteria_compare_real_hashes() {
    let fixture = fixture(0, "hash-a");
    let cancel = CancelToken::new();
    let mismatch = fixture
        .runner
        .run(
            &plan(vec![criterion(
                "hash",
                "file_hash_equals",
                json!({"path": "file.txt", "sha256": "hash-b"}),
            )]),
            &fixture.workspace,
            &cancel,
        )
        .unwrap();
    assert_eq!(mismatch.state, VerificationState::Failed);
    assert!(!mismatch.is_pass());
}

#[test]
fn cancelled_verification_is_inconclusive_not_pass() {
    let fixture = fixture(0, "hash-a");
    let cancel = CancelToken::new();
    cancel.cancel();
    let result = fixture
        .runner
        .run(
            &plan(vec![criterion(
                "tests",
                "command_exit_zero",
                json!({"executable": "cargo"}),
            )]),
            &fixture.workspace,
            &cancel,
        )
        .unwrap();
    assert_ne!(result.state, VerificationState::Passed);
    assert!(!result.is_pass());
}

#[test]
fn verification_result_requires_all_required_checks() {
    let result = VerificationResult {
        verification_id: "ver".to_string(),
        state: VerificationState::Passed,
        results: vec![
            VerificationCheckResult {
                criterion_id: "a".to_string(),
                required: true,
                passed: true,
                executed: true,
                detail: String::new(),
                evidence: Vec::new(),
                artifact_refs: Vec::new(),
            },
            VerificationCheckResult {
                criterion_id: "b".to_string(),
                required: true,
                passed: false,
                executed: true,
                detail: "failed".to_string(),
                evidence: Vec::new(),
                artifact_refs: Vec::new(),
            },
        ],
        started_at: Timestamp::from_unix_seconds(0).unwrap(),
        finished_at: Timestamp::from_unix_seconds(1).unwrap(),
    };
    assert!(!result.is_pass());
}
