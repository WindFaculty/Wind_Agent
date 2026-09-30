//! Behaviour tests for session lifecycle, driven by the in-crate port fakes.
//!
//! These cover the rules a real SQLite run cannot easily prove: what the
//! capability refuses to do, what it claims to have written, and how many
//! round trips it makes.

use super::SessionService;
use crate::domain::state::SessionCommand;
use crate::domain::SessionState;
use crate::testing::Harness;
use std::sync::Arc;
use wind_platform::database::StorageError;

/// THE regression test for the fork bug.
///
/// `apply_command` used to accept `SessionCommand::Fork`, take the
/// `(source, Fork) -> (Created, false)` pair from `session_transition` and
/// write `CREATED` over the SOURCE row, with an empty `session.forked` event on
/// the source's stream. A live `ACTIVE` session was silently reset to `CREATED`
/// and no child session existed.
///
/// Before the fix this test fails on the first assertion: the call returns Ok
/// and the source row reads `CREATED`.
#[test]
fn fork_command_must_not_touch_the_source_session() {
    let harness = Harness::new();
    let source = harness.create_session();
    harness
        .apply(&source, SessionCommand::Start)
        .expect("CREATED -> ACTIVE");

    let before = harness.store.session(&source).expect("source row");
    assert_eq!(before.state, SessionState::Active);
    let writes_before = harness.store.calls("update_session_lifecycle");
    let sessions_before = harness.store.session_count();

    let result = harness.apply(&source, SessionCommand::Fork);

    // `Storage::commit` reports a domain rejection as `CommandRejected`; the
    // reason survives in `message_safe` (see `RuntimeError::conform_message`).
    let rejection = result.expect_err("Fork must be refused by an in-place command");
    let StorageError::CommandRejected(error) = &rejection else {
        panic!("expected a CommandRejected, got {rejection:?}");
    };
    assert_eq!(error.code, wind_kernel::ErrorCode::InvalidTransition);
    assert!(
        error.message_safe.contains("SESSION_FORK_NOT_IN_PLACE"),
        "unhelpful rejection: {}",
        error.message_safe
    );

    let after = harness
        .store
        .session(&source)
        .expect("source row still there");
    assert_eq!(
        after.state,
        SessionState::Active,
        "source state was rewritten"
    );
    assert_eq!(after.revision, before.revision, "source revision moved");
    assert_eq!(
        harness.store.calls("update_session_lifecycle"),
        writes_before,
        "a row write happened for a refused fork"
    );
    assert_eq!(
        harness.store.session_count(),
        sessions_before,
        "a child session appeared even though the call was refused"
    );
    assert!(
        !harness
            .events
            .kinds()
            .iter()
            .any(|kind| kind == "session.forked"),
        "a session.forked event was emitted: {:?}",
        harness.events.kinds()
    );
}

/// The refusal has to come before the first read, so a fork attempt on a
/// session that does not exist still reports the fork problem rather than
/// NOT_FOUND — the caller learns it used the wrong entry point.
#[test]
fn fork_command_is_refused_before_any_read() {
    let harness = Harness::new();
    let source = harness.create_session();
    let reads_before = harness.store.calls("get_session");

    harness
        .apply(&source, SessionCommand::Fork)
        .expect_err("Fork must be refused");

    assert_eq!(
        harness.store.calls("get_session"),
        reads_before,
        "the refused fork still read the source row"
    );
}

/// The real fork path must keep working: a NEW session in `CREATED`, the source
/// byte-for-byte unchanged.
#[test]
fn fork_session_creates_a_child_and_leaves_the_source_alone() {
    let harness = Harness::new();
    let source = harness.create_session();
    harness
        .apply(&source, SessionCommand::Start)
        .expect("CREATED -> ACTIVE");
    let before = harness.store.session(&source).expect("source row");

    let principal = harness.principal.clone();
    let correlation = harness.correlation.clone();
    let child = harness
        .commit({
            let source = source.clone();
            move |service, tx| service.fork_session(tx, &source, &principal, &correlation)
        })
        .expect("fork")
        .session_id;

    let after = harness.store.session(&source).expect("source row");
    assert_eq!(before, after, "fork_session mutated the source");

    let child_row = harness.store.session(&child).expect("child row");
    assert_eq!(child_row.state, SessionState::Created);
    assert_eq!(child_row.revision, 0);
    assert_eq!(child_row.forked_from_session_id, Some(source.clone()));
    assert_ne!(child, source);
    assert_eq!(harness.store.session_count(), 2);
}

/// `SessionMutation.revision` used to be computed as `row.revision + 1` — a
/// number the function never read back. The store owns that value; this test
/// makes the store disagree with the arithmetic and pins the contract.
#[test]
fn mutation_revision_is_read_back_not_guessed() {
    let harness = Harness::new();
    let session = harness.create_session();
    // The store now advances the revision by 5, not 1.
    harness.store.set_revision_step(5);

    let mutation = harness
        .apply(&session, SessionCommand::Start)
        .expect("CREATED -> ACTIVE");

    let stored = harness.store.session(&session).expect("row");
    assert_eq!(stored.revision, 5);
    assert_eq!(
        mutation.revision, 5,
        "mutation reported a revision the store never produced"
    );
    assert_eq!(mutation.state, stored.state);
}

/// `list_sessions` needs a cursor per row. It used to ask for them one at a
/// time, so a page of N sessions cost N+1 round trips.
#[test]
fn list_sessions_asks_for_every_cursor_in_one_batch() {
    let harness = Harness::new();
    for _ in 0..3 {
        harness.create_session();
    }

    let summaries = harness
        .service
        .list_sessions(&harness.principal, false)
        .expect("list");
    assert_eq!(summaries.len(), 3);

    assert_eq!(
        harness.store.calls("last_event_sequence"),
        0,
        "one cursor query per row: the N+1 is back"
    );
    assert_eq!(
        harness.store.calls("last_event_sequences"),
        1,
        "the batched cursor query should be issued exactly once"
    );
}

/// A store that has not overridden the batched method keeps working: the
/// default body loops, and the values reaching the caller are identical. This
/// is what the SQLite adapter does today.
#[test]
fn list_sessions_is_correct_through_the_default_port_body() {
    let batched = Harness::new();
    for _ in 0..3 {
        batched.create_session();
    }
    let expected: Vec<u64> = batched
        .service
        .list_sessions(&batched.principal, false)
        .expect("list batched")
        .into_iter()
        .map(|summary| summary.last_sequence)
        .collect();

    let looped = Harness::new();
    looped.store.set_batch_override(false);
    for _ in 0..3 {
        looped.create_session();
    }
    let actual: Vec<u64> = looped
        .service
        .list_sessions(&looped.principal, false)
        .expect("list looped")
        .into_iter()
        .map(|summary| summary.last_sequence)
        .collect();

    assert_eq!(expected, actual);
    assert_eq!(looped.store.calls("last_event_sequences"), 0);
    assert_eq!(looped.store.calls("last_event_sequence"), 3);
}

/// `SessionView.artifacts` is a documented placeholder. Pin that it stays zero
/// so nobody starts reading it as a real count.
#[test]
fn session_view_artifacts_is_a_placeholder_and_stays_zero() {
    let harness = Harness::new();
    let session = harness.create_session();
    harness
        .apply(&session, SessionCommand::Start)
        .expect("CREATED -> ACTIVE");

    let view = harness
        .service
        .show_session(&session)
        .expect("session view");
    assert_eq!(
        view.artifacts, 0,
        "artifacts is a placeholder; a non-zero value means the field finally \
         has a real source and the doc comment must be rewritten"
    );
}

/// Archiving a terminal session is the one command that writes a payload; keep
/// the shared `commit_mutation` tail honest for it.
#[test]
fn archive_stamps_archived_at_and_names_the_state() {
    let harness = Harness::new();
    let session = harness.create_session();
    harness
        .apply(&session, SessionCommand::Start)
        .expect("CREATED -> ACTIVE");
    harness
        .apply(&session, SessionCommand::Complete)
        .expect("ACTIVE -> COMPLETED");

    let mutation = harness
        .apply(&session, SessionCommand::Archive)
        .expect("COMPLETED -> archived");

    assert_eq!(mutation.state, SessionState::Completed);
    assert!(mutation.archived_at.is_some());
    let archived = harness
        .events
        .kinds()
        .into_iter()
        .filter(|kind| kind == "session.archived")
        .count();
    assert_eq!(archived, 1);
}

/// Re-archiving is a conflict, and the refusal must not consume a revision.
#[test]
fn a_refused_command_leaves_the_row_and_the_event_log_alone() {
    let harness = Harness::new();
    let session = harness.create_session();
    harness
        .apply(&session, SessionCommand::Complete)
        .expect_err("CREATED cannot complete");

    let row = harness.store.session(&session).expect("row");
    assert_eq!(row.state, SessionState::Created);
    assert_eq!(row.revision, 0);
    assert_eq!(
        harness.store.calls("update_session_lifecycle"),
        0,
        "a rejected command still wrote the row"
    );
    assert_eq!(harness.events.kinds(), vec!["session.created"]);
}

/// Guards the consolidation: the shared tail is used by all three entry
/// points, so a `create` still emits exactly `session.created`.
#[test]
fn create_emits_one_created_event_with_its_payload() {
    let harness = Harness::new();
    let session = harness.create_session();
    assert_eq!(harness.events.kinds(), vec!["session.created"]);
    let envelope = &harness.events.envelopes()[0];
    assert_eq!(envelope.kind.as_str(), "session.created");
    assert_eq!(envelope.session_id.as_ref(), Some(&session));
    assert_eq!(envelope.sequence, Some(1));
    assert!(envelope.payload.contains_key("workspace_id"));
    assert!(envelope.payload.contains_key("principal_id"));
}

/// The service must stay constructible through its public constructor; a test
/// harness that only works through crate-private wiring proves nothing.
#[test]
fn service_is_constructible_through_the_public_constructor() {
    let harness = Harness::new();
    let service = SessionService::new(
        std::sync::Arc::clone(&harness.storage),
        Arc::clone(&harness.ids) as Arc<dyn wind_kernel::IdSource>,
        Arc::clone(&harness.clock) as Arc<dyn wind_kernel::Clock>,
        Arc::clone(&harness.events) as Arc<dyn crate::ports::SessionEventLog>,
        Arc::clone(&harness.store) as Arc<dyn crate::ports::SessionStore>,
    );
    let principal = harness.principal.clone();
    let workspace = harness.workspace.clone();
    let correlation = harness.correlation.clone();
    let created = harness
        .commit(move |_, tx| {
            service.create_session(
                tx,
                &principal,
                &workspace,
                crate::domain::SessionMode::New,
                &correlation,
            )
        })
        .expect("create through the public constructor");
    assert_eq!(created.state, SessionState::Created);
    assert_eq!(created.revision, 0);
}
