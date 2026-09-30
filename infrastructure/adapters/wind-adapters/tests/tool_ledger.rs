//! G04-01 storage evidence: tool operation ledger persists/reloads, attempts
//! and approvals link to their operation, verification links to task/turn and
//! foreign-key violations are rejected.

use std::sync::Arc;

use wind_adapters::persistence::{
    ApprovalDecisionRepository, ApprovalRequestRepository, FileCheckpointRepository,
    FileCheckpointRow, ProcessRegistryRepository, ProcessRegistryRow, SessionRepository,
    ToolAttemptRepository, ToolAttemptRow, ToolOperationRepository, ToolOperationRow,
    ToolResultRepository, ToolResultRow, TurnRepository, VerificationRunRepository,
    VerificationRunRow, WorkspaceRepository,
};
use wind_agent::{TurnState, VerificationState};
use wind_kernel::Timestamp;
use wind_kernel::{OperationId, PrincipalId, SessionId, ToolCallId, TurnId, WorkspaceId};
use wind_platform::database::{OwnerInfo, Storage, StorageError, StorageOptions, StoragePaths};
use wind_security::ApprovalState;
use wind_security::{ApprovalDecisionRow, ApprovalRequestRow};
use wind_session::domain::rows::{SessionRow, TurnRow};
use wind_session::SessionState;
use wind_tooling::{ToolAttemptState, ToolOperationState};
use wind_workspace::WorkspaceRow;

fn storage(root: &std::path::Path) -> Arc<Storage> {
    let paths = StoragePaths::from_workspace(root, ".wind").unwrap();
    Arc::new(Storage::open(paths, StorageOptions::default(), OwnerInfo::new("g04-test")).unwrap())
}

fn now(seconds: i64) -> Timestamp {
    Timestamp::from_unix_seconds(seconds).unwrap()
}

fn seed_session(storage: &Storage) -> (SessionId, TurnId) {
    let principal = PrincipalId::new("prn_g04").unwrap();
    let workspace = WorkspaceId::new("wsp_g04").unwrap();
    let session = SessionId::new("ses_g04").unwrap();
    let turn = TurnId::new("trn_g04").unwrap();
    storage
        .commit({
            let principal = principal.clone();
            let workspace = workspace.clone();
            let session = session.clone();
            let turn = turn.clone();
            move |tx| {
                wind_adapters::persistence::PrincipalRepository.upsert(
                    tx,
                    &wind_workspace::PrincipalRow {
                        principal_id: principal.clone(),
                        kind: "local_user".to_string(),
                        display_name: None,
                        created_at: now(0),
                    },
                )?;
                WorkspaceRepository.insert(
                    tx,
                    &WorkspaceRow {
                        workspace_id: workspace.clone(),
                        principal_id: principal.clone(),
                        canonical_root: "C:/fixture".to_string(),
                        created_at: now(0),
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
                        created_at: now(0),
                        updated_at: now(0),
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
                        created_at: now(0),
                        updated_at: now(0),
                        cancel_requested_at: None,
                        cancel_reason: None,
                    },
                )?;
                Ok(())
            }
        })
        .unwrap();
    (session, turn)
}

fn operation(session: &SessionId, turn: &TurnId) -> ToolOperationRow {
    ToolOperationRow {
        operation_id: OperationId::new("op_ledger_1").unwrap(),
        tool_call_id: ToolCallId::new("tl_ledger_1").unwrap(),
        session_id: session.clone(),
        turn_id: Some(turn.clone()),
        task_id: None,
        tool_id: "read_file".to_string(),
        tool_version: 1,
        principal_id: PrincipalId::new("prn_g04").unwrap(),
        workspace_id: WorkspaceId::new("wsp_g04").unwrap(),
        arguments_json: r#"{"path":"src/main.rs"}"#.to_string(),
        arguments_hash: "h1".to_string(),
        side_effect_class: "READ_ONLY".to_string(),
        state: ToolOperationState::Validated,
        policy_outcome: None,
        policy_reason: None,
        policy_version: None,
        created_at: now(1),
        updated_at: now(1),
        authorized_at: None,
        dispatched_at: None,
        finished_at: None,
        error_kind: None,
        error_code: None,
        error_message_safe: None,
    }
}

#[test]
fn operation_attempt_result_and_approval_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let storage = storage(dir.path());
    let (session, turn) = seed_session(&storage);
    let op = operation(&session, &turn);

    storage
        .commit({
            let op = op.clone();
            move |tx| {
                ToolOperationRepository.insert(tx, &op)?;
                ToolAttemptRepository.insert(
                    tx,
                    &ToolAttemptRow {
                        attempt_id: "att_1".to_string(),
                        operation_id: op.operation_id.clone(),
                        attempt_number: 1,
                        state: ToolAttemptState::Prepared,
                        runtime_generation: "gen1".to_string(),
                        dispatch_marker_at: None,
                        process_id: None,
                        os_pid: None,
                        started_at: None,
                        finished_at: None,
                        execution_outcome: None,
                        effect_status: None,
                        exit_code: None,
                        output_json: None,
                        error_json: None,
                    },
                )?;
                ApprovalRequestRepository.insert(
                    tx,
                    &ApprovalRequestRow {
                        approval_id: "apr_1".to_string(),
                        operation_id: op.operation_id.clone(),
                        tool_id: op.tool_id.clone(),
                        tool_version: op.tool_version,
                        arguments_hash: op.arguments_hash.clone(),
                        principal_id: op.principal_id.clone(),
                        workspace_id: op.workspace_id.clone(),
                        scope: "workspace write".to_string(),
                        state: ApprovalState::Pending,
                        created_at: now(2),
                        expires_at: now(60),
                        resolved_at: None,
                    },
                )?;
                ToolResultRepository.insert(
                    tx,
                    &ToolResultRow {
                        result_id: "res_1".to_string(),
                        tool_call_id: op.tool_call_id.as_str().to_string(),
                        operation_id: op.operation_id.clone(),
                        attempt_id: Some("att_1".to_string()),
                        execution_outcome: "SUCCEEDED".to_string(),
                        effect_status: "NOT_APPLIED".to_string(),
                        output_json: r#"{"summary":"ok"}"#.to_string(),
                        evidence_json: "[]".to_string(),
                        final_result: true,
                        created_at: now(3),
                    },
                )?;
                FileCheckpointRepository.insert(
                    tx,
                    &FileCheckpointRow {
                        checkpoint_id: "ckp_1".to_string(),
                        operation_id: op.operation_id.clone(),
                        path: "src/main.rs".to_string(),
                        before_hash: Some("abc".to_string()),
                        before_exists: true,
                        artifact_id: None,
                        size_bytes: Some(10),
                        created_at: now(3),
                    },
                )?;
                ProcessRegistryRepository.insert(
                    tx,
                    &ProcessRegistryRow {
                        process_id: "proc_1".to_string(),
                        operation_id: op.operation_id.clone(),
                        attempt_id: Some("att_1".to_string()),
                        session_id: session.clone(),
                        turn_id: Some(turn.clone()),
                        os_pid: 4242,
                        executable: "cargo".to_string(),
                        state: "RUNNING".to_string(),
                        started_at: now(3),
                        ended_at: None,
                        exit_code: None,
                        runtime_generation: "gen1".to_string(),
                    },
                )
            }
        })
        .unwrap();

    storage
        .read(|conn| {
            let loaded = ToolOperationRepository
                .get(conn, &op.operation_id)?
                .expect("operation must reload");
            assert_eq!(loaded.state, ToolOperationState::Validated);
            assert_eq!(loaded.arguments_hash, "h1");
            let attempt = ToolAttemptRepository
                .latest_for_operation(conn, &op.operation_id)?
                .unwrap();
            assert_eq!(attempt.attempt_id, "att_1");
            let approval = ApprovalRequestRepository
                .latest_for_operation(conn, &op.operation_id)?
                .unwrap();
            assert_eq!(approval.state, ApprovalState::Pending);
            let result = ToolResultRepository
                .get_by_call(conn, &ToolCallId::new("tl_ledger_1").unwrap())?
                .unwrap();
            assert_eq!(result.attempt_id.as_deref(), Some("att_1"));
            let checkpoints = FileCheckpointRepository.list_by_operation(conn, &op.operation_id)?;
            assert_eq!(checkpoints.len(), 1);
            let live = ProcessRegistryRepository.list_live(conn)?;
            assert_eq!(live.len(), 1);
            Ok(())
        })
        .unwrap();
}

#[test]
fn cas_transition_only_one_actor_wins() {
    let dir = tempfile::tempdir().unwrap();
    let storage = storage(dir.path());
    let (session, turn) = seed_session(&storage);
    let op = operation(&session, &turn);
    storage
        .commit({
            let op = op.clone();
            move |tx| ToolOperationRepository.insert(tx, &op)
        })
        .unwrap();

    let first = storage
        .commit({
            let id = op.operation_id.clone();
            move |tx| {
                ToolOperationRepository.transition(
                    tx,
                    &id,
                    ToolOperationState::Validated,
                    ToolOperationState::Dispatching,
                    now(10),
                )
            }
        })
        .unwrap();
    let second = storage
        .commit({
            let id = op.operation_id.clone();
            move |tx| {
                ToolOperationRepository.transition(
                    tx,
                    &id,
                    ToolOperationState::Validated,
                    ToolOperationState::Dispatching,
                    now(11),
                )
            }
        })
        .unwrap();
    assert!(first, "first dispatcher must win");
    assert!(!second, "second dispatcher must be rejected");
    let dispatched = storage
        .read({
            let id = op.operation_id.clone();
            move |conn| ToolOperationRepository.get(conn, &id)
        })
        .unwrap()
        .unwrap();
    assert_eq!(dispatched.state, ToolOperationState::Dispatching);
    assert!(dispatched.dispatched_at.is_some());
}

#[test]
fn approval_decision_is_one_shot() {
    let dir = tempfile::tempdir().unwrap();
    let storage = storage(dir.path());
    let (session, turn) = seed_session(&storage);
    let op = operation(&session, &turn);
    storage
        .commit({
            let op = op.clone();
            move |tx| {
                ToolOperationRepository.insert(tx, &op)?;
                ApprovalRequestRepository.insert(
                    tx,
                    &ApprovalRequestRow {
                        approval_id: "apr_2".to_string(),
                        operation_id: op.operation_id.clone(),
                        tool_id: op.tool_id.clone(),
                        tool_version: 1,
                        arguments_hash: op.arguments_hash.clone(),
                        principal_id: op.principal_id.clone(),
                        workspace_id: op.workspace_id.clone(),
                        scope: "scope".to_string(),
                        state: ApprovalState::Approved,
                        created_at: now(2),
                        expires_at: now(60),
                        resolved_at: Some(now(3)),
                    },
                )?;
                ApprovalDecisionRepository.insert(
                    tx,
                    &ApprovalDecisionRow {
                        decision_id: "dec_1".to_string(),
                        approval_id: "apr_2".to_string(),
                        approved: true,
                        principal_id: op.principal_id.clone(),
                        reason: None,
                        decided_at: now(3),
                        consumed_at: None,
                    },
                )
            }
        })
        .unwrap();

    let first = storage
        .commit(|tx| ApprovalDecisionRepository.consume(tx, "apr_2", now(4)))
        .unwrap();
    let second = storage
        .commit(|tx| ApprovalDecisionRepository.consume(tx, "apr_2", now(5)))
        .unwrap();
    assert!(first, "first consume succeeds");
    assert!(!second, "approval must be one-shot");
}

#[test]
fn verification_links_to_turn_and_finishes_once() {
    let dir = tempfile::tempdir().unwrap();
    let storage = storage(dir.path());
    let (session, turn) = seed_session(&storage);
    storage
        .commit({
            let session = session.clone();
            let turn = turn.clone();
            move |tx| {
                VerificationRunRepository.insert(
                    tx,
                    &VerificationRunRow {
                        verification_id: "ver_1".to_string(),
                        session_id: session,
                        turn_id: turn,
                        task_id: None,
                        plan_version: 1,
                        state: VerificationState::Running,
                        criteria_json: "[]".to_string(),
                        result_json: None,
                        started_at: now(5),
                        finished_at: None,
                    },
                )
            }
        })
        .unwrap();
    let finished = storage
        .commit(|tx| {
            VerificationRunRepository.finish(tx, "ver_1", VerificationState::Passed, "{}", now(6))
        })
        .unwrap();
    let again = storage
        .commit(|tx| {
            VerificationRunRepository.finish(tx, "ver_1", VerificationState::Failed, "{}", now(7))
        })
        .unwrap();
    assert!(finished);
    assert!(!again, "terminal verification must not be rewritten");
    let run = storage
        .read(|conn| VerificationRunRepository.latest_for_turn(conn, &turn))
        .unwrap()
        .unwrap();
    assert_eq!(run.state, VerificationState::Passed);
}

#[test]
fn foreign_key_violations_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let storage = storage(dir.path());
    let orphan = ToolOperationRow {
        session_id: SessionId::new("ses_missing").unwrap(),
        ..operation(
            &SessionId::new("ses_missing").unwrap(),
            &TurnId::new("trn_missing").unwrap(),
        )
    };
    let result = storage.commit(move |tx| ToolOperationRepository.insert(tx, &orphan));
    assert!(matches!(result, Err(StorageError::Constraint(_))));
}
