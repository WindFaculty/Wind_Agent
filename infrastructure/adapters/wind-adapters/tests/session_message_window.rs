//! P1.2: the session history window must *slide*, not freeze.
//!
//! `list_by_session` used to order ascending and then `LIMIT`, which returns
//! the **oldest** `limit` rows. A session that grew past the window therefore
//! never returned anything newer -- the agent could not see the turn it had
//! just produced, or anything after it. Nothing failed; the query succeeded and
//! returned plausible old rows, so the freeze was invisible from the outside.
//!
//! These tests pin the ordering contract (`newest N`, delivered oldest-first)
//! rather than the SQL text, so a future rewrite that gets the direction wrong
//! fails here.

use std::sync::Arc;

use tempfile::TempDir;
use wind_adapters::persistence::{
    PrincipalRepository, TurnMessageRepository, TurnMessageRow, WorkspaceRepository,
};
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{
    Clock, CorrelationId, IdSource, PrincipalId, SessionId, Timestamp, TurnId, WorkspaceId,
};
use wind_platform::database::{
    OwnerInfo, Storage, StorageOptions, StoragePaths, DEFAULT_RUNTIME_DIR,
};
use wind_session::{SessionCommand, SessionError, SessionMode, SessionService};
use wind_workspace::{PrincipalRow, WorkspaceRow};

fn open(root: &std::path::Path) -> Arc<Storage> {
    let paths = StoragePaths::from_workspace(root, DEFAULT_RUNTIME_DIR).unwrap();
    Arc::new(
        Storage::open(
            paths,
            StorageOptions::default(),
            OwnerInfo::new("p12-window"),
        )
        .unwrap(),
    )
}

fn message(turn: &TurnId, ordinal: u64) -> TurnMessageRow {
    TurnMessageRow {
        message_id: format!("msg_{ordinal}"),
        session_id: SessionId::new("ses_unused").unwrap(),
        turn_id: turn.clone(),
        ordinal,
        role: "assistant".to_string(),
        blocks_json: format!("{{\"marker\":\"m{ordinal}\"}}"),
        partial: false,
        // Distinct and increasing, so the ordering under test is the SQL's and
        // not an accident of insertion order.
        created_at: Timestamp::from_unix_seconds(ordinal as i64 * 60).unwrap(),
    }
}

/// A live session with one turn and `count` messages on it.
fn seeded(root: &std::path::Path, count: u64) -> (Arc<Storage>, SessionId) {
    let storage = open(root);
    let ids = Arc::new(DeterministicIds::new());
    let clock: Arc<dyn Clock> = Arc::new(FakeClock::at_epoch());
    let principal = PrincipalId::new("prn_p12").unwrap();
    let workspace = WorkspaceId::new("wsp_p12").unwrap();
    let correlation = CorrelationId::new("corr_p12").unwrap();

    let principal_row = principal.clone();
    let workspace_row = workspace.clone();
    let principal_for_row = principal.clone();
    storage
        .commit(move |tx| {
            PrincipalRepository.upsert(
                tx,
                &PrincipalRow {
                    principal_id: principal_row,
                    kind: "local_user".to_string(),
                    display_name: None,
                    created_at: Timestamp::from_unix_seconds(0).unwrap(),
                },
            )?;
            WorkspaceRepository.insert(
                tx,
                &WorkspaceRow {
                    workspace_id: workspace_row,
                    principal_id: principal_for_row,
                    canonical_root: "C:/fixture".to_string(),
                    created_at: Timestamp::from_unix_seconds(0).unwrap(),
                    archived_at: None,
                },
            )
        })
        .unwrap();

    let events = wind_adapters::messaging::EventStore::new(
        Arc::clone(&storage),
        Arc::clone(&ids) as Arc<dyn IdSource>,
        Arc::clone(&clock) as Arc<dyn Clock>,
    );
    let store: Arc<dyn wind_session::ports::SessionStore> =
        Arc::new(wind_adapters::persistence::SqliteSessionStore);
    let event_log: Arc<dyn wind_session::ports::SessionEventLog> = Arc::new(events);
    let sessions = SessionService::new(
        Arc::clone(&storage),
        Arc::clone(&ids) as Arc<dyn IdSource>,
        Arc::clone(&clock) as Arc<dyn Clock>,
        event_log,
        store,
    );
    let owner = principal.clone();
    let ws = workspace.clone();
    let corr = correlation.clone();
    let create_sessions = sessions.clone();
    let session_id = storage
        .commit(move |tx| {
            create_sessions
                .create_session(tx, &owner, &ws, SessionMode::New, &corr)
                .map_err(SessionError::into_storage_error)
        })
        .unwrap()
        .session_id;
    let start_sessions = sessions.clone();
    let started = session_id.clone();
    let corr = correlation.clone();
    storage
        .commit(move |tx| {
            start_sessions
                .apply_command(tx, &started, SessionCommand::Start, &corr)
                .map_err(SessionError::into_storage_error)
        })
        .unwrap();

    let seed_sessions = sessions.clone();
    let seeded_session = session_id.clone();
    let corr = correlation.clone();
    let turn_id = storage
        .commit(move |tx| {
            seed_sessions
                .seed_turn_fixture(tx, &seeded_session, &corr)
                .map(|fixture| fixture.turn_id)
                .map_err(SessionError::into_storage_error)
        })
        .unwrap();

    let messages_session = session_id.clone();
    storage
        .commit(move |tx| {
            for ordinal in 0..count {
                let mut row = message(&turn_id, ordinal);
                row.session_id = messages_session.clone();
                TurnMessageRepository.insert(tx, &row)?;
            }
            Ok(())
        })
        .unwrap();

    (storage, session_id)
}

fn window(storage: &Storage, session: &SessionId, limit: u64) -> Vec<u64> {
    let wanted = session.clone();
    let rows = storage
        .read(move |conn| TurnMessageRepository.list_by_session(conn, &wanted, limit))
        .unwrap();
    rows.iter().map(|r| r.ordinal).collect()
}

fn window_before(storage: &Storage, session: &SessionId, before: &str, limit: u64) -> Vec<u64> {
    let wanted = session.clone();
    let cursor = before.to_string();
    let rows = storage
        .read(move |conn| {
            TurnMessageRepository.list_by_session_before(conn, &wanted, &cursor, limit)
        })
        .unwrap();
    rows.iter().map(|r| r.ordinal).collect()
}

/// The cursor page is the window strictly below the anchor, newest-first
/// internally and delivered oldest-first, same contract as `list_by_session`.
/// A missing anchor yields no page: there is nothing to be older than.
#[test]
fn a_cursor_window_returns_the_page_below_the_cursor() {
    let dir = TempDir::new().unwrap();
    let (storage, session) = seeded(dir.path(), 10);
    assert_eq!(
        window_before(&storage, &session, "msg_6", 3),
        vec![3, 4, 5],
        "the newest three strictly older than the cursor"
    );
    assert_eq!(window_before(&storage, &session, "msg_1", 3), vec![0]);
    assert!(window_before(&storage, &session, "msg_missing", 3).is_empty());
}

/// The gate: a session longer than the window still shows the newest work.
#[test]
fn a_session_longer_than_the_window_returns_its_newest_messages() {
    let dir = TempDir::new().unwrap();
    let (storage, session) = seeded(dir.path(), 10);
    assert_eq!(
        window(&storage, &session, 4),
        vec![6, 7, 8, 9],
        "the newest four, delivered oldest-first"
    );
}

/// Ascending order is what every caller assumes: the result is replayed
/// straight into the model prompt, and a reversed window would read as the
/// agent talking to itself.
#[test]
fn the_window_is_delivered_oldest_first() {
    let dir = TempDir::new().unwrap();
    let (storage, session) = seeded(dir.path(), 6);
    assert_eq!(
        window(&storage, &session, 6),
        vec![0, 1, 2, 3, 4, 5],
        "no window, no reorder"
    );
}

/// A window wider than the session is not an error and does not pad.
#[test]
fn a_window_wider_than_the_session_returns_everything() {
    let dir = TempDir::new().unwrap();
    let (storage, session) = seeded(dir.path(), 3);
    assert_eq!(window(&storage, &session, 500), vec![0, 1, 2]);
}

/// The freeze, stated as the failure it was: before the fix this returned the
/// first 500 ordinals of a 600-message session and the last 100 messages were
/// unreachable, forever.
#[test]
fn the_newest_turn_is_visible_from_a_long_session() {
    let dir = TempDir::new().unwrap();
    let (storage, session) = seeded(dir.path(), 600);
    let visible = window(&storage, &session, 500);
    assert_eq!(visible.len(), 500);
    assert_eq!(
        *visible.last().expect("a window is never empty"),
        599,
        "the newest message in the session is inside the window"
    );
}
