//! P2.3: a completion that loses its compare-and-set must write nothing at all.
//!
//! `agent_cas.rs` already pins the *turn* and *model request* compare-and-set —
//! a terminal turn cannot be resurrected to COMPLETED, and a cancelled request
//! cannot complete. What nothing pinned was the third question: when a
//! completion commit is refused, what happens to everything that commit was
//! carrying?
//!
//! It carries a lot. `CompleteResponseRequest`
//! (`agent/wind-agent/src/ports/turn_repository/commits.rs:52-74`) holds the
//! request's route, its usage, the assistant transcript message, the normalized
//! tool calls, and the response and terminal events. The adapter
//! (`infrastructure/adapters/wind-adapters/src/agent/repository.rs:308-343`)
//! answers a refused compare-and-set with an
//! **empty event list on both refusal paths** — `:322-323` when the state
//! machine refuses the intent, `:342-343` when the SQL lost a race with a
//! concurrent writer — and returns before any of those rows are touched.
//!
//! That contract is load-bearing and it was untested. `commit.transition` came
//! back to the caller describing the refusal, and the caller never read it
//! (`execution/response_commit.rs`, fixed by this item), so a turn cancelled
//! mid-stream reported `Completed` with a `message_id` that was formatted and
//! never inserted.
//!
//! The window is real: `TurnSnapshot::ensure_runnable`
//! (`agent/wind-agent/src/domain/turn_state.rs:33-39`) is checked at the *start*
//! of a model step, and the model can run for seconds afterwards. Anything that
//! makes the turn terminal in that window leaves the answer arriving for a turn
//! that is already gone.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use tempfile::TempDir;
use wind_adapters::agent::repository::StorageTurnRepository;
use wind_adapters::messaging::EventStore;
use wind_adapters::persistence::{
    ModelRequestRepository, ModelRequestRow, PrincipalRepository, SessionRepository,
    TurnMessageRepository, TurnRepository, WorkspaceRepository,
};
use wind_agent::ports::turn_repository::{
    CompleteResponseRequest, RequestRoute, TurnMessage, UsageRecord,
};
use wind_agent::{TransitionIntent, TurnPhase, TurnRepository as _, TurnState};
use wind_kernel::{
    Clock, CorrelationId, IdKind, IdSource, PrincipalId, SessionId, SystemClock, Timestamp, TurnId,
    WorkspaceId,
};
use wind_platform::database::{OwnerInfo, Storage, StorageOptions, StoragePaths};
use wind_session::domain::rows::{SessionRow, TurnRow};
use wind_session::{SessionMode, SessionState};
use wind_workspace::{PrincipalRow, WorkspaceRow};

const TURN: &str = "trn_stale";
const SESSION: &str = "ses_stale";
const REQUEST: &str = "mreq_stale";

fn now() -> Timestamp {
    Timestamp::from_unix_seconds(1_800_000_000).expect("timestamp")
}

/// A deterministic id source, so an event-carrying commit produces stable
/// identifiers. The refused path in the test below never reaches it, which is
/// the point: nothing it hands out is ever used.
struct FixedIds {
    sequence: AtomicU32,
}

impl FixedIds {
    fn new() -> Self {
        Self {
            sequence: AtomicU32::new(0),
        }
    }
}

impl IdSource for FixedIds {
    fn next_id(&self, kind: IdKind) -> String {
        // Every generated id has to carry its own prefix — the store rejects a
        // bare string (`identifier ... does not start with expected prefix
        // "evt_"`) — and it has to be distinct, because one commit here writes
        // two events and `events.event_id` is unique.
        format!(
            "{}stale{}",
            kind.prefix(),
            self.sequence.fetch_add(1, Ordering::SeqCst)
        )
    }
}

struct Fixture {
    _root: TempDir,
    storage: Arc<Storage>,
    repository: StorageTurnRepository,
    session: SessionId,
    turn: TurnId,
}

fn fixture() -> Fixture {
    let root = tempfile::tempdir().expect("temp dir");
    let paths = StoragePaths::from_workspace(root.path(), ".wind").expect("storage paths");
    let storage = Arc::new(
        Storage::open(
            paths,
            StorageOptions::default(),
            OwnerInfo::new("p23-stale"),
        )
        .expect("storage opens"),
    );
    let events = EventStore::new(
        Arc::clone(&storage),
        Arc::new(FixedIds::new()),
        Arc::new(SystemClock) as Arc<dyn Clock>,
    );
    let repository = StorageTurnRepository::new(
        Arc::clone(&storage),
        events,
        Arc::new(SystemClock) as Arc<dyn Clock>,
    );

    let principal = PrincipalId::new("prn_stale").expect("principal id");
    let workspace = WorkspaceId::new("wsp_stale").expect("workspace id");
    let session = SessionId::new(SESSION).expect("session id");
    let turn = TurnId::new(TURN).expect("turn id");
    let at = now();
    let (session_row, turn_row, request_row) = (
        SessionRow {
            session_id: session.clone(),
            principal_id: principal.clone(),
            workspace_id: workspace.clone(),
            state: SessionState::Active,
            revision: 0,
            mode: SessionMode::New,
            forked_from_session_id: None,
            archived_at: None,
            created_at: at,
            updated_at: at,
        },
        TurnRow {
            turn_id: turn.clone(),
            session_id: session.clone(),
            ordinal: 1,
            state: TurnState::Created,
            execution_phase: Some(TurnPhase::WaitingModel),
            revision: 0,
            created_at: at,
            updated_at: at,
            cancel_requested_at: None,
            cancel_reason: None,
        },
        ModelRequestRow {
            request_id: REQUEST.to_string(),
            session_id: session.clone(),
            turn_id: turn.clone(),
            provider_instance: "scripted-main".to_string(),
            provider: "scripted".to_string(),
            model_id: "scripted/main".to_string(),
            provider_model_id: "scripted/main".to_string(),
            strategy: "direct".to_string(),
            state: "STREAMING".to_string(),
            attempt: 1,
            correlation_id: CorrelationId::new("corr_stale").expect("correlation id"),
            committed: false,
            committed_at: None,
            requested_at: at,
            dispatched_at: Some(at),
            first_token_at: Some(at),
            finished_at: None,
            finish_reason: None,
            error_kind: None,
            error_code: None,
            error_message_safe: None,
            response_json: None,
        },
    );
    storage
        .commit(move |tx| {
            PrincipalRepository.upsert(
                tx,
                &PrincipalRow {
                    principal_id: principal,
                    kind: "local_user".to_string(),
                    display_name: None,
                    created_at: at,
                },
            )?;
            WorkspaceRepository.insert(
                tx,
                &WorkspaceRow {
                    workspace_id: workspace,
                    principal_id: PrincipalId::new("prn_stale").expect("principal id"),
                    canonical_root: "C:/stale".to_string(),
                    created_at: at,
                    archived_at: None,
                },
            )?;
            SessionRepository.insert(tx, &session_row)?;
            TurnRepository.insert(tx, &turn_row)?;
            ModelRequestRepository.insert(tx, &request_row)
        })
        .expect("seed");

    Fixture {
        _root: root,
        storage,
        repository,
        session,
        turn,
    }
}

fn spec() -> CompleteResponseRequest {
    let at = now();
    CompleteResponseRequest {
        turn_id: TurnId::new(TURN).expect("turn id"),
        session_id: SessionId::new(SESSION).expect("session id"),
        correlation_id: CorrelationId::new("corr_stale").expect("correlation id"),
        transition: TransitionIntent::Finish(TurnState::Completed),
        request_id: REQUEST.to_string(),
        committed: true,
        route: RequestRoute {
            instance_id: "scripted-main".to_string(),
            provider: "scripted".to_string(),
            model_id: "scripted/main".to_string(),
            provider_model_id: "scripted/main".to_string(),
        },
        first_token_at: Some(at),
        finish_reason: "stop".to_string(),
        response_json: "{}".to_string(),
        usage: UsageRecord {
            request_id: REQUEST.to_string(),
            input_tokens: Some(11),
            output_tokens: Some(22),
            cache_read_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            total_tokens: Some(33),
            cost_usd: Some(0.001),
            cost_source: Some("fixture".to_string()),
            pricing_source: Some("fixture".to_string()),
            pricing_version: Some("1".to_string()),
            recorded_at: at,
        },
        assistant_message: TurnMessage {
            message_id: "msg_stale_1".to_string(),
            session_id: SessionId::new(SESSION).expect("session id"),
            turn_id: TurnId::new(TURN).expect("turn id"),
            ordinal: 1,
            role: "assistant".to_string(),
            blocks_json: "[]".to_string(),
            partial: false,
            created_at: at,
        },
        tool_calls: Vec::new(),
        tool_call_events: Vec::new(),
        response_event: wind_agent::EventSpec::new(
            "model.response.completed",
            serde_json::Map::new(),
        ),
        terminal_event: Some(wind_agent::EventSpec::new(
            "turn.completed",
            serde_json::Map::new(),
        )),
    }
}

/// Drive the turn to RUNNING with one in-flight request, the state a model step
/// begins from.
fn start_running(fixture: &Fixture) {
    let turn = fixture.turn.clone();
    fixture
        .storage
        .commit(move |tx| {
            TurnRepository.start_running_if_nonterminal(
                tx,
                &turn,
                Some(TurnPhase::WaitingModel),
                now(),
                "test-runner",
            )
        })
        .expect("start running");
}

/// A stale completion on an already-cancelled turn writes nothing, and says so.
///
/// "Says so" is the half the caller depends on: `CommitResult::transition` is
/// the only signal that reaches `commit_successful_response`, and until P2.3 it
/// was ignored.
#[test]
fn a_stale_completion_on_a_cancelled_turn_writes_nothing() {
    let fixture = fixture();
    start_running(&fixture);

    // A cancel wins while the model is still answering.
    {
        let turn = fixture.turn.clone();
        fixture
            .storage
            .commit(move |tx| TurnRepository.finish_state(tx, &turn, TurnState::Cancelled, now()))
            .expect("cancel the turn");
    }

    let commit = fixture
        .repository
        .complete_response(spec())
        .expect("a refused commit is not an error");

    assert!(
        !commit.transition.changed,
        "the compare-and-set must report that it did not apply"
    );
    assert_eq!(
        commit.transition.current,
        Some(TurnState::Cancelled),
        "the caller must be able to name the state the turn actually reached"
    );
    assert!(
        commit.events.is_empty(),
        "a refused commit emits nothing, but it emitted {:?}",
        commit.events
    );

    // The turn is untouched, and still cancelled.
    let turn = fixture.turn.clone();
    let row = fixture
        .storage
        .read(move |conn| TurnRepository.get(conn, &turn))
        .expect("read")
        .expect("the turn row exists");
    assert_eq!(row.state, TurnState::Cancelled);

    // No transcript message: not the assistant answer, and nothing else either.
    let turn = fixture.turn.clone();
    let messages = fixture
        .storage
        .read(move |conn| TurnMessageRepository.list_by_turn(conn, &turn))
        .expect("read messages");
    assert!(
        messages.is_empty(),
        "a refused commit must store no message, but it stored {messages:?}"
    );

    // The in-flight request is still exactly as it was: not completed, not
    // committed. A refused commit must not half-finish the request it was
    // carrying either.
    let request = REQUEST.to_string();
    let row = fixture
        .storage
        .read(move |conn| ModelRequestRepository.get(conn, &request))
        .expect("read")
        .expect("the request row exists");
    assert_eq!(row.state, "STREAMING", "the request must not be completed");
    assert!(!row.committed, "the request must not be marked committed");
    assert!(
        row.response_json.is_none(),
        "the response body must not be persisted by a refused commit"
    );
    assert!(
        row.finished_at.is_none(),
        "the request must not be finished by a refused commit"
    );
}

/// The same commit, on a turn that is still RUNNING, does apply — otherwise the
/// test above would pass for the wrong reason (a commit that never works).
#[test]
fn a_fresh_completion_on_a_running_turn_still_commits() {
    let fixture = fixture();
    start_running(&fixture);

    let commit = fixture
        .repository
        .complete_response(spec())
        .expect("the commit applies");

    assert!(
        commit.transition.changed,
        "a live turn must accept its completion"
    );
    assert_eq!(commit.transition.current, Some(TurnState::Completed));
    assert!(
        !commit.events.is_empty(),
        "an applied commit emits its events"
    );

    let turn = fixture.turn.clone();
    let messages = fixture
        .storage
        .read(move |conn| TurnMessageRepository.list_by_turn(conn, &turn))
        .expect("read messages");
    assert_eq!(messages.len(), 1, "the answer is stored");
    assert_eq!(messages[0].message_id, "msg_stale_1");
    assert_eq!(messages[0].role, "assistant");

    let turn = fixture.turn.clone();
    let row = fixture
        .storage
        .read(move |conn| TurnRepository.get(conn, &turn))
        .expect("read")
        .expect("the turn row exists");
    assert_eq!(row.state, TurnState::Completed);

    let _ = fixture.session;
}
