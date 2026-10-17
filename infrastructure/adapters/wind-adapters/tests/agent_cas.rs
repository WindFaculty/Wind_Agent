//! P00.2/P00.3 repository CAS invariants (moved from the runtime stabilization
//! suite at P13 so the tests exercise the persistence adapter directly):
//!
//! * a terminal turn can never be resurrected to RUNNING;
//! * once cancellation wins, a stale completion can never move the turn or its
//!   model request back to COMPLETED;
//! * P01: a turn another runner already owns cannot be started by a second
//!   runner, and the explicit resume is the one path that frees the lease.

use std::sync::Arc;

use tempfile::TempDir;
use wind_adapters::persistence::{
    ModelRequestRepository, ModelRequestRow, PrincipalRepository, SessionRepository, StartOutcome,
    TurnRepository, WorkspaceRepository,
};
use wind_agent::{TurnPhase, TurnState};
use wind_kernel::{CorrelationId, PrincipalId, SessionId, Timestamp, TurnId, WorkspaceId};
use wind_platform::database::{OwnerInfo, Storage, StorageOptions, StoragePaths};
use wind_session::domain::rows::{SessionRow, TurnRow};
use wind_session::{SessionMode, SessionState};
use wind_workspace::{PrincipalRow, WorkspaceRow};

fn storage() -> (TempDir, Arc<Storage>) {
    let root = tempfile::tempdir().unwrap();
    let paths = StoragePaths::from_workspace(root.path(), ".wind").unwrap();
    let storage = Arc::new(
        Storage::open(paths, StorageOptions::default(), OwnerInfo::new("g04-cas")).unwrap(),
    );
    (root, storage)
}

fn seed_session(storage: &Storage) -> SessionId {
    let principal = PrincipalId::new("prn_cas").unwrap();
    let workspace = WorkspaceId::new("wsp_cas").unwrap();
    let session = SessionId::new("ses_cas").unwrap();
    let now = Timestamp::from_unix_seconds(1_800_000_000).unwrap();
    storage
        .commit(move |tx| {
            PrincipalRepository.upsert(
                tx,
                &PrincipalRow {
                    principal_id: principal.clone(),
                    kind: "local_user".to_string(),
                    display_name: None,
                    created_at: now,
                },
            )?;
            WorkspaceRepository.insert(
                tx,
                &WorkspaceRow {
                    workspace_id: workspace.clone(),
                    principal_id: principal.clone(),
                    canonical_root: "C:/fixture".to_string(),
                    created_at: now,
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
                    mode: SessionMode::New,
                    forked_from_session_id: None,
                    archived_at: None,
                    created_at: now,
                    updated_at: now,
                },
            )
        })
        .unwrap();
    SessionId::new("ses_cas").unwrap()
}

fn seed_turn(storage: &Storage, session: &SessionId, turn: &TurnId) {
    let now = Timestamp::from_unix_seconds(1_800_000_001).unwrap();
    let session = session.clone();
    let turn = turn.clone();
    storage
        .commit(move |tx| {
            TurnRepository.insert(
                tx,
                &TurnRow {
                    turn_id: turn.clone(),
                    session_id: session.clone(),
                    ordinal: 1,
                    state: TurnState::Created,
                    execution_phase: Some(TurnPhase::WaitingModel),
                    revision: 0,
                    created_at: now,
                    updated_at: now,
                    cancel_requested_at: None,
                    cancel_reason: None,
                },
            )
        })
        .unwrap();
}

#[test]
fn terminal_turn_cannot_be_resurrected() {
    let (_root, storage) = storage();
    let session = seed_session(&storage);
    let turn_id = TurnId::new("trn_cas").unwrap();
    seed_turn(&storage, &session, &turn_id);

    let turn = turn_id.clone();
    let started = storage
        .commit(move |tx| {
            TurnRepository.start_running_if_nonterminal(
                tx,
                &turn,
                Some(TurnPhase::WaitingModel),
                Timestamp::now_utc(),
                "test-runner",
            )
        })
        .unwrap();
    assert_eq!(
        started,
        StartOutcome::Started,
        "a created turn can start running"
    );

    let turn = turn_id.clone();
    let cancelled = storage
        .commit(move |tx| {
            TurnRepository.finish_state(tx, &turn, TurnState::Cancelled, Timestamp::now_utc())
        })
        .unwrap();
    assert!(cancelled);

    let turn = turn_id.clone();
    let resurrected = storage
        .commit(move |tx| {
            TurnRepository.start_running_if_nonterminal(
                tx,
                &turn,
                Some(TurnPhase::WaitingModel),
                Timestamp::now_utc(),
                "test-runner",
            )
        })
        .unwrap();
    assert_eq!(
        resurrected,
        StartOutcome::Terminal,
        "a terminal (cancelled) turn must never return to RUNNING"
    );

    let turn = turn_id.clone();
    let row = storage
        .read(move |conn| TurnRepository.get(conn, &turn))
        .unwrap()
        .unwrap();
    assert_eq!(row.state, TurnState::Cancelled);
}

/// P00.3 cancel-vs-completion race: once cancellation wins, a stale completion
/// must not resurrect either the turn or its model request to COMPLETED.
///
/// ```text
/// model request RUNNING
///       ┌──── cancel       (wins)
/// race ─┤
///       └──── completion   (stale, must lose)
/// ```
#[test]
fn cancelled_request_cannot_complete() {
    let (_root, storage) = storage();
    let session = seed_session(&storage);
    let turn_id = TurnId::new("trn_cancel_race").unwrap();
    seed_turn(&storage, &session, &turn_id);
    let request_id = "mreq_cancel_race".to_string();
    let now = Timestamp::from_unix_seconds(1_800_000_002).unwrap();

    // Arm A: a RUNNING turn with one in-flight model request.
    {
        let turn = turn_id.clone();
        let session = session.clone();
        let request = request_id.clone();
        storage
            .commit(move |tx| {
                TurnRepository.start_running_if_nonterminal(
                    tx,
                    &turn,
                    Some(TurnPhase::WaitingModel),
                    now,
                    "test-runner",
                )?;
                ModelRequestRepository.insert(
                    tx,
                    &ModelRequestRow {
                        request_id: request,
                        session_id: session,
                        turn_id: turn.clone(),
                        provider_instance: "scripted-main".to_string(),
                        provider: "scripted".to_string(),
                        model_id: "scripted/main".to_string(),
                        provider_model_id: "scripted/main".to_string(),
                        strategy: "direct".to_string(),
                        state: "STREAMING".to_string(),
                        attempt: 1,
                        correlation_id: CorrelationId::new("corr_cancel_race").unwrap(),
                        committed: false,
                        committed_at: None,
                        requested_at: now,
                        dispatched_at: Some(now),
                        first_token_at: Some(now),
                        finished_at: None,
                        finish_reason: None,
                        error_kind: None,
                        error_code: None,
                        error_message_safe: None,
                        response_json: None,
                    },
                )
            })
            .unwrap();
    }

    // Arm B: the turn reaches a terminal state, then each non-terminal request
    // is cancelled with it.
    //
    // P2.1a: this is no longer the *durable cancel* path. `turn.cancel` from
    // another process now only records a request (see
    // `a_cancel_request_does_not_move_the_turn_state` below); the terminal
    // write below is what the turn's own runner does when it acts on that
    // request. What this test still pins is the compare-and-set invariant
    // itself: once terminal, never resurrected, and the same for the request.
    {
        let turn = turn_id.clone();
        storage
            .commit(move |tx| {
                let finished = TurnRepository.finish_state(tx, &turn, TurnState::Cancelled, now)?;
                assert!(finished, "the turn cancel must win the race");
                for request in ModelRequestRepository.list_by_turn(&tx.as_read(), &turn)? {
                    if !matches!(
                        request.state.as_str(),
                        "COMPLETED" | "FAILED" | "CANCELLED" | "INTERRUPTED"
                    ) {
                        let cancelled =
                            ModelRequestRepository.cancel(tx, &request.request_id, now)?;
                        assert!(cancelled, "the request cancel must win the race");
                    }
                }
                Ok(())
            })
            .unwrap();
    }

    let turn = turn_id.clone();
    let row = storage
        .read(move |conn| TurnRepository.get(conn, &turn))
        .unwrap()
        .unwrap();
    assert_eq!(row.state, TurnState::Cancelled);
    let request = request_id.clone();
    let row = storage
        .read(move |conn| ModelRequestRepository.get(conn, &request))
        .unwrap()
        .unwrap();
    assert_eq!(row.state, "CANCELLED");

    // A stale completion arrives from the pre-cancel state; both the turn and
    // the request compare-and-sets must refuse it.
    let turn = turn_id.clone();
    let completed_turn = storage
        .commit(move |tx| {
            TurnRepository.finish_state(tx, &turn, TurnState::Completed, Timestamp::now_utc())
        })
        .unwrap();
    assert!(
        !completed_turn,
        "CANCELLED -> COMPLETED must be impossible for a turn"
    );
    let request = request_id.clone();
    let completed_request = storage
        .commit(move |tx| {
            ModelRequestRepository.complete(tx, &request, "stop", "{}", Timestamp::now_utc())
        })
        .unwrap();
    assert!(
        !completed_request,
        "CANCELLED -> COMPLETED must be impossible for a model request"
    );
}

/// P2.1a: a cancel *request* records the ask and leaves the state alone.
///
/// `wind cancel` runs in a different process from the one executing a chat
/// turn, so it has no token to signal and no runner to wait for. The old code
/// answered that by writing `CANCELLED` itself, which declared a streaming turn
/// finished; the runner never saw it and the next model step failed
/// `TurnNotRunnable` instead of stopping. Only the turn's own runner may write
/// a terminal state, so the request must be a flag.
#[test]
fn a_cancel_request_does_not_move_the_turn_state() {
    let (_root, storage) = storage();
    let session = seed_session(&storage);
    let turn_id = TurnId::new("trn_cancel_request").unwrap();
    seed_turn(&storage, &session, &turn_id);
    let now = Timestamp::from_unix_seconds(1_800_000_002).unwrap();

    {
        let turn = turn_id.clone();
        storage
            .commit(move |tx| {
                TurnRepository.start_running_if_nonterminal(
                    tx,
                    &turn,
                    Some(TurnPhase::WaitingModel),
                    now,
                    "test-runner",
                )?;
                Ok(())
            })
            .unwrap();
    }

    let first = {
        let turn = turn_id.clone();
        storage
            .commit(move |tx| TurnRepository.request_cancel(tx, &turn, Some("user_cancel"), now))
            .unwrap()
    };
    assert!(first, "the first request is recorded");

    let turn = turn_id.clone();
    let row = storage
        .read(move |conn| TurnRepository.get(conn, &turn))
        .unwrap()
        .unwrap();
    assert_eq!(
        row.state,
        TurnState::Running,
        "a cancel request must not finish the turn"
    );
    assert_eq!(row.cancel_reason.as_deref(), Some("user_cancel"));
    assert_eq!(row.cancel_requested_at, Some(now));

    // Asking twice is not an error and does not move the first ask's timestamp:
    // "when did the cancel arrive" is a fact about the first ask.
    let second = {
        let turn = turn_id.clone();
        let later = Timestamp::from_unix_seconds(1_800_000_009).unwrap();
        storage
            .commit(move |tx| TurnRepository.request_cancel(tx, &turn, Some("again"), later))
            .unwrap()
    };
    assert!(!second, "a repeated request is a no-op");
    let turn = turn_id.clone();
    let row = storage
        .read(move |conn| TurnRepository.get(conn, &turn))
        .unwrap()
        .unwrap();
    assert_eq!(row.cancel_requested_at, Some(now));
    assert_eq!(row.cancel_reason.as_deref(), Some("user_cancel"));
    assert_eq!(row.state, TurnState::Running);
}

/// A cancel request against a turn that already finished is refused: the turn
/// is gone as far as cancellation is concerned, and the request must not make
/// it cancel-requestable after the fact.
#[test]
fn a_cancel_request_on_a_terminal_turn_is_refused() {
    let (_root, storage) = storage();
    let session = seed_session(&storage);
    let turn_id = TurnId::new("trn_cancel_terminal").unwrap();
    seed_turn(&storage, &session, &turn_id);
    let now = Timestamp::from_unix_seconds(1_800_000_002).unwrap();

    {
        let turn = turn_id.clone();
        storage
            .commit(move |tx| {
                TurnRepository.start_running_if_nonterminal(
                    tx,
                    &turn,
                    Some(TurnPhase::WaitingModel),
                    now,
                    "test-runner",
                )?;
                TurnRepository.finish_state(tx, &turn, TurnState::Completed, now)
            })
            .unwrap();
    }

    let requested = {
        let turn = turn_id.clone();
        storage
            .commit(move |tx| TurnRepository.request_cancel(tx, &turn, Some("too_late"), now))
            .unwrap()
    };
    assert!(!requested, "a finished turn cannot be asked to stop");
    let turn = turn_id.clone();
    let row = storage
        .read(move |conn| TurnRepository.get(conn, &turn))
        .unwrap()
        .unwrap();
    assert_eq!(row.state, TurnState::Completed);
    assert!(
        row.cancel_requested_at.is_none(),
        "a refused request leaves no trace on the turn"
    );
}

/// P01: the turn lease is the admission gate. `start_running_if_nonterminal`
/// accepted `state IN ('CREATED','RUNNING')`, so a second runner asking to
/// start an already-RUNNING turn was told `true` and proceeded to build a
/// prompt, dispatch a model call and run tools beside the first runner. The
/// only fences were post-hoc (terminal CAS, `UNIQUE(turn_id, ordinal)`) — they
/// stop the second terminal write, not the duplicated spend before it.
#[test]
fn a_second_runner_cannot_start_an_owned_turn() {
    let (_root, storage) = storage();
    let session = seed_session(&storage);
    let turn_id = TurnId::new("trn_lease").unwrap();
    seed_turn(&storage, &session, &turn_id);
    let now = Timestamp::from_unix_seconds(1_800_000_002).unwrap();

    // Runner A claims the turn.
    let turn = turn_id.clone();
    let first = storage
        .commit(move |tx| {
            TurnRepository.start_running_if_nonterminal(
                tx,
                &turn,
                Some(TurnPhase::WaitingModel),
                now,
                "runner-a",
            )
        })
        .unwrap();
    assert_eq!(first, StartOutcome::Started);

    // Runner B is refused at admission and learns who owns the turn.
    let turn = turn_id.clone();
    let second = storage
        .commit(move |tx| {
            TurnRepository.start_running_if_nonterminal(
                tx,
                &turn,
                Some(TurnPhase::WaitingModel),
                now,
                "runner-b",
            )
        })
        .unwrap();
    assert_eq!(
        second,
        StartOutcome::Leased {
            owner: "runner-a".to_string()
        },
        "a second runner must not start a turn another runner owns"
    );

    // A's own next step is a renewal, not a second claim: the owner continues.
    let turn = turn_id.clone();
    let renewed = storage
        .commit(move |tx| {
            TurnRepository.start_running_if_nonterminal(
                tx,
                &turn,
                Some(TurnPhase::WaitingTool),
                now,
                "runner-a",
            )
        })
        .unwrap();
    assert_eq!(
        renewed,
        StartOutcome::Started,
        "the owning runner must be able to continue its own turn"
    );

    // The terminal write releases the lease, but a finished turn stays
    // finished: B is refused for the other reason now, not mistaken for the
    // owner.
    let turn = turn_id.clone();
    storage
        .commit(move |tx| TurnRepository.finish_state(tx, &turn, TurnState::Completed, now))
        .unwrap();
    let turn = turn_id.clone();
    let after = storage
        .commit(move |tx| {
            TurnRepository.start_running_if_nonterminal(
                tx,
                &turn,
                Some(TurnPhase::WaitingModel),
                now,
                "runner-b",
            )
        })
        .unwrap();
    assert_eq!(after, StartOutcome::Terminal);
}

/// P01: the recovery hold keeps the lease (a process that boots while another
/// is mid-turn must not steal it), and the explicit resume is what frees it —
/// the human asserting the previous runner is dead. Without this the crash
/// path would either strand the turn behind a dead owner or hand it to the
/// next boot, which is the bug the lease exists to prevent.
#[test]
fn an_explicit_resume_frees_the_lease() {
    let (_root, storage) = storage();
    let session = seed_session(&storage);
    let turn_id = TurnId::new("trn_lease_resume").unwrap();
    seed_turn(&storage, &session, &turn_id);
    let now = Timestamp::from_unix_seconds(1_800_000_002).unwrap();

    let turn = turn_id.clone();
    storage
        .commit(move |tx| {
            TurnRepository.start_running_if_nonterminal(
                tx,
                &turn,
                Some(TurnPhase::WaitingModel),
                now,
                "dead-runner",
            )
        })
        .unwrap();

    // Recovery marks the turn held and keeps the lease.
    let turn = turn_id.clone();
    storage
        .commit(move |tx| {
            TurnRepository.update_state_phase(
                tx,
                &turn,
                TurnState::Running,
                Some(TurnPhase::RecoveryHold),
                now,
            )
        })
        .unwrap();
    let turn = turn_id.clone();
    let blocked = storage
        .commit(move |tx| {
            TurnRepository.start_running_if_nonterminal(
                tx,
                &turn,
                Some(TurnPhase::WaitingModel),
                now,
                "next-boot",
            )
        })
        .unwrap();
    assert_eq!(
        blocked,
        StartOutcome::Leased {
            owner: "dead-runner".to_string()
        },
        "a boot must not steal a turn a live owner may still hold"
    );

    // The explicit resume clears the hold and the lease together.
    let turn = turn_id.clone();
    let cleared = storage
        .commit(move |tx| TurnRepository.clear_phase_if_held(tx, &turn, now))
        .unwrap();
    assert!(cleared, "a held turn can be resumed");

    let turn = turn_id.clone();
    let claimed = storage
        .commit(move |tx| {
            TurnRepository.start_running_if_nonterminal(
                tx,
                &turn,
                Some(TurnPhase::WaitingModel),
                now,
                "next-boot",
            )
        })
        .unwrap();
    assert_eq!(
        claimed,
        StartOutcome::Started,
        "the resume frees the lease for the next runner"
    );
}
