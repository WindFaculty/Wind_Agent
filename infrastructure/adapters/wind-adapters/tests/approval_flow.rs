//! P09 — G04-05 approval binding evidence (moved from `wind-approval` at P09):
//! exact-operation grants, tampering, expiry, one-shot consumption and
//! concurrent decisions.

use std::sync::Arc;

use wind_adapters::persistence::{
    PrincipalRepository, SessionRepository, ToolOperationRepository, ToolOperationRow,
    TurnRepository, WorkspaceRepository,
};
use wind_agent::TurnState;
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::Clock;
use wind_kernel::{
    OperationId, PrincipalId, SessionId, Timestamp, ToolCallId, TurnId, WorkspaceId,
};
use wind_platform::database::{OwnerInfo, Storage, StorageOptions, StoragePaths};
use wind_security::approval::{ApprovalError, ApprovalService};
use wind_session::domain::rows::{SessionRow, TurnRow};
use wind_session::SessionState;
use wind_tooling::domain::{SideEffectClass, ToolOperation};
use wind_tooling::ToolOperationState;
use wind_workspace::{PrincipalRow, WorkspaceRow};

struct Fixture {
    _dir: tempfile::TempDir,
    storage: Arc<Storage>,
    service: ApprovalService,
    clock: Arc<FakeClock>,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let paths = StoragePaths::from_workspace(dir.path(), ".wind").unwrap();
    let storage = Arc::new(
        Storage::open(
            paths,
            StorageOptions::default(),
            OwnerInfo::new("approval-test"),
        )
        .unwrap(),
    );
    let clock = Arc::new(FakeClock::new(
        Timestamp::from_unix_seconds(1_800_000_000).unwrap(),
    ));
    seed_session(&storage);
    let service = ApprovalService::new(
        Arc::clone(&storage),
        Arc::new(DeterministicIds::new()),
        clock.clone(),
        Arc::new(wind_adapters::persistence::SqliteApprovalStore),
    );
    Fixture {
        _dir: dir,
        storage,
        service,
        clock,
    }
}

fn seed_session(storage: &Storage) {
    storage
        .commit(|tx| {
            PrincipalRepository.upsert(
                tx,
                &PrincipalRow {
                    principal_id: PrincipalId::new("prn_1").unwrap(),
                    kind: "local_user".to_string(),
                    display_name: None,
                    created_at: Timestamp::from_unix_seconds(0).unwrap(),
                },
            )?;
            WorkspaceRepository.insert(
                tx,
                &WorkspaceRow {
                    workspace_id: WorkspaceId::new("wsp_1").unwrap(),
                    principal_id: PrincipalId::new("prn_1").unwrap(),
                    canonical_root: "C:/fixture".to_string(),
                    created_at: Timestamp::from_unix_seconds(0).unwrap(),
                    archived_at: None,
                },
            )?;
            SessionRepository.insert(
                tx,
                &SessionRow {
                    session_id: SessionId::new("ses_1").unwrap(),
                    principal_id: PrincipalId::new("prn_1").unwrap(),
                    workspace_id: WorkspaceId::new("wsp_1").unwrap(),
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
                    turn_id: TurnId::new("trn_1").unwrap(),
                    session_id: SessionId::new("ses_1").unwrap(),
                    ordinal: 1,
                    state: TurnState::Running,
                    execution_phase: Some(wind_agent::TurnPhase::WaitingApproval),
                    revision: 0,
                    created_at: Timestamp::from_unix_seconds(0).unwrap(),
                    updated_at: Timestamp::from_unix_seconds(0).unwrap(),
                    cancel_requested_at: None,
                    cancel_reason: None,
                },
            )
        })
        .unwrap();
}

fn operation(hash: &str, tool: &str) -> ToolOperation {
    ToolOperation {
        operation_id: OperationId::new("op_1").unwrap(),
        tool_call_id: ToolCallId::new("tl_1").unwrap(),
        session_id: SessionId::new("ses_1").unwrap(),
        turn_id: Some(TurnId::new("trn_1").unwrap()),
        task_id: None,
        tool_id: tool.to_string(),
        tool_version: 1,
        principal_id: PrincipalId::new("prn_1").unwrap(),
        workspace_id: WorkspaceId::new("wsp_1").unwrap(),
        arguments: serde_json::json!({"path": if hash == "h1" { "a.rs" } else { "b.rs" }}),
        arguments_hash: hash.to_string(),
        side_effect_class: SideEffectClass::WorkspaceMutation,
        state: ToolOperationState::WaitingApproval,
        created_at: Timestamp::from_unix_seconds(0).unwrap(),
    }
}

fn seed_operation(storage: &Storage, op: &ToolOperation) {
    storage
        .commit({
            let op = op.clone();
            move |tx| {
                ToolOperationRepository.insert(
                    tx,
                    &ToolOperationRow {
                        operation_id: op.operation_id.clone(),
                        tool_call_id: op.tool_call_id.clone(),
                        session_id: op.session_id.clone(),
                        turn_id: op.turn_id.clone(),
                        task_id: None,
                        tool_id: op.tool_id.clone(),
                        tool_version: op.tool_version,
                        principal_id: op.principal_id.clone(),
                        workspace_id: op.workspace_id.clone(),
                        arguments_json: op.arguments.to_string(),
                        arguments_hash: op.arguments_hash.clone(),
                        side_effect_class: "WORKSPACE_MUTATION".to_string(),
                        state: ToolOperationState::WaitingApproval,
                        policy_outcome: Some("ASK".to_string()),
                        policy_reason: Some("mutation".to_string()),
                        policy_version: Some(1),
                        created_at: op.created_at,
                        updated_at: op.created_at,
                        authorized_at: None,
                        dispatched_at: None,
                        finished_at: None,
                        error_kind: None,
                        error_code: None,
                        error_message_safe: None,
                    },
                )
            }
        })
        .unwrap();
}

fn vet(
    storage: &Storage,
    service: &ApprovalService,
    op: &ToolOperation,
) -> Result<String, ApprovalError> {
    let op = op.clone();
    let service = service.clone();
    storage
        .commit(move |tx| {
            service
                .vet_in_tx(
                    tx,
                    &op,
                    Timestamp::from_unix_seconds(1_800_000_100).unwrap(),
                )
                .map_err(|error| {
                    wind_platform::database::StorageError::Invariant(error.to_string())
                })
        })
        .map_err(|error| match error {
            wind_platform::database::StorageError::Invariant(reason) => {
                ApprovalError::Conflict(reason)
            }
            other => ApprovalError::Storage(other),
        })
}

#[test]
fn approved_exact_operation_passes_and_is_one_shot() {
    let fixture = fixture();
    let op = operation("h1", "edit_file");
    seed_operation(&fixture.storage, &op);
    let request = fixture
        .service
        .create_request(&op, "edit src/a.rs", 1800)
        .unwrap();
    fixture
        .service
        .decide(&request.approval_id, &op.principal_id, true, None)
        .unwrap();
    let approval_id = vet(&fixture.storage, &fixture.service, &op).unwrap();
    assert_eq!(approval_id, request.approval_id);
    // Second dispatch with the same grant is rejected.
    let second = vet(&fixture.storage, &fixture.service, &op);
    assert!(matches!(
        second,
        Err(ApprovalError::Conflict(_))
            | Err(ApprovalError::AlreadyConsumed)
            | Err(ApprovalError::WrongState { .. })
    ));
}

#[test]
fn tampered_arguments_and_identity_are_rejected() {
    let fixture = fixture();
    let op = operation("h1", "edit_file");
    seed_operation(&fixture.storage, &op);
    let request = fixture
        .service
        .create_request(&op, "edit src/a.rs", 1800)
        .unwrap();
    fixture
        .service
        .decide(&request.approval_id, &op.principal_id, true, None)
        .unwrap();

    let mut different_arguments = op.clone();
    different_arguments.arguments_hash = "h2".to_string();
    assert!(matches!(
        vet(&fixture.storage, &fixture.service, &different_arguments),
        Err(ApprovalError::Conflict(_))
    ));

    let mut different_tool = op.clone();
    different_tool.tool_id = "write_file".to_string();
    assert!(matches!(
        vet(&fixture.storage, &fixture.service, &different_tool),
        Err(ApprovalError::Conflict(_))
    ));

    let mut different_workspace = op.clone();
    different_workspace.workspace_id = WorkspaceId::new("wsp_2").unwrap();
    assert!(matches!(
        vet(&fixture.storage, &fixture.service, &different_workspace),
        Err(ApprovalError::Conflict(_))
    ));
}

#[test]
fn expired_approval_is_rejected() {
    let fixture = fixture();
    let op = operation("h1", "edit_file");
    seed_operation(&fixture.storage, &op);
    let request = fixture
        .service
        .create_request(&op, "edit src/a.rs", 10)
        .unwrap();
    fixture
        .service
        .decide(&request.approval_id, &op.principal_id, true, None)
        .unwrap();
    fixture.clock.advance_seconds(11);
    let result = fixture.storage.commit({
        let op = op.clone();
        let service = fixture.service.clone();
        let now = fixture.clock.now();
        move |tx| {
            service.vet_in_tx(tx, &op, now).map_err(|error| {
                wind_platform::database::StorageError::Invariant(error.to_string())
            })
        }
    });
    assert!(result.is_err());
    fixture.service.expire_due().unwrap();
    let expired = fixture.service.get(&request.approval_id).unwrap().unwrap();
    assert_eq!(expired.state, wind_security::ApprovalState::Expired);
}

#[test]
fn denied_approval_never_passes() {
    let fixture = fixture();
    let op = operation("h1", "edit_file");
    seed_operation(&fixture.storage, &op);
    let request = fixture
        .service
        .create_request(&op, "edit src/a.rs", 1800)
        .unwrap();
    fixture
        .service
        .decide(
            &request.approval_id,
            &op.principal_id,
            false,
            Some("not allowed"),
        )
        .unwrap();
    let result = vet(&fixture.storage, &fixture.service, &op);
    assert!(result.is_err(), "denied approval must never execute");
}

#[test]
fn concurrent_decisions_only_one_wins() {
    let fixture = fixture();
    let op = operation("h1", "edit_file");
    seed_operation(&fixture.storage, &op);
    let request = fixture
        .service
        .create_request(&op, "edit src/a.rs", 1800)
        .unwrap();
    fixture
        .service
        .decide(&request.approval_id, &op.principal_id, true, None)
        .unwrap();
    let second = fixture
        .service
        .decide(&request.approval_id, &op.principal_id, false, None);
    assert!(second.is_err(), "second decision must be rejected");
}

#[test]
fn missing_approval_is_not_found() {
    let fixture = fixture();
    let op = operation("h1", "edit_file");
    seed_operation(&fixture.storage, &op);
    let result = vet(&fixture.storage, &fixture.service, &op);
    assert!(result.is_err());
}
