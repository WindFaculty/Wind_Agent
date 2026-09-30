//! G02-02 migration evidence: fresh DB, previous-version fixture upgrade,
//! idempotent reruns, tampered checksum and unknown-version handling.

use rusqlite::Connection;
use wind_platform::database::{migration, StorageError, StoragePaths};

fn open_writer(root: &std::path::Path) -> Connection {
    let paths = StoragePaths::from_workspace(root, ".wind").unwrap();
    paths.ensure().unwrap();
    let (connection, _) = wind_platform::database::connection::open_writer(
        &paths.database_path(),
        wind_platform::database::connection::ConnectionSettings {
            durability: wind_platform::database::connection::Durability::Normal,
            busy_timeout_ms: 1_000,
        },
    )
    .unwrap();
    connection
}

#[test]
fn fresh_database_reaches_head_with_checksums() {
    let dir = tempfile::tempdir().unwrap();
    let mut connection = open_writer(dir.path());
    let applied = migration::migrate(&mut connection, None).unwrap();
    assert_eq!(applied.len(), migration::MIGRATIONS.len());
    let rows = migration::applied(&connection).unwrap();
    assert_eq!(rows.len(), migration::MIGRATIONS.len());
    for (row, migration) in rows.iter().zip(migration::MIGRATIONS) {
        assert_eq!(row.version, migration.version);
        assert_eq!(row.checksum, migration::checksum(migration.sql));
    }
}

#[test]
fn previous_version_fixture_upgrades_and_keeps_history() {
    let dir = tempfile::tempdir().unwrap();
    let mut connection = open_writer(dir.path());

    // Fixture at schema v1: apply only the first migration, then create a
    // session + event as a previous release would have.
    migration::migrate(&mut connection, Some(1)).unwrap();
    assert_eq!(migration::current_version(&connection).unwrap(), 1);
    connection
        .execute_batch(
            "INSERT INTO principals(principal_id, kind, created_at)
               VALUES ('prn_fixture', 'local_user', '2026-09-10T00:00:00Z');
             INSERT INTO workspaces(workspace_id, principal_id, canonical_root, created_at)
               VALUES ('wsp_fixture', 'prn_fixture', 'C:/fixture', '2026-09-10T00:00:00Z');
             INSERT INTO sessions(session_id, principal_id, workspace_id, state, revision, mode, created_at, updated_at)
               VALUES ('ses_fixture', 'prn_fixture', 'wsp_fixture', 'PAUSED', 2, 'new',
                       '2026-09-10T00:00:00Z', '2026-09-10T00:00:00Z');
             INSERT INTO events(event_id, session_id, sequence, kind, schema_version,
                                correlation_id, occurred_at, durability, payload)
               VALUES ('evt_fixture_1', 'ses_fixture', 1, 'session.created', 1,
                       'corr_fixture', '2026-09-10T00:00:00Z', 'durable', '{}');
             INSERT INTO events(event_id, session_id, sequence, kind, schema_version,
                                correlation_id, occurred_at, durability, payload)
               VALUES ('evt_fixture_2', 'ses_fixture', 2, 'session.paused', 1,
                       'corr_fixture', '2026-09-10T00:00:01Z', 'durable', '{}');",
        )
        .unwrap();

    // Current binary upgrades the fixture.
    let applied = migration::migrate(&mut connection, None).unwrap();
    assert!(applied.iter().any(|m| m.version == 2));
    assert_eq!(
        migration::current_version(&connection).unwrap(),
        migration::latest_version()
    );

    let state: String = connection
        .query_row(
            "SELECT state FROM sessions WHERE session_id = 'ses_fixture'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(state, "PAUSED");
    let events: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM events WHERE session_id = 'ses_fixture'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(events, 2);

    // New v2 tables exist and enforce the one-active-turn invariant.
    connection
        .execute(
            "INSERT INTO turns(turn_id, session_id, ordinal, state, revision, created_at, updated_at)
             VALUES ('trn_fixture', 'ses_fixture', 1, 'RUNNING', 0,
                     '2026-09-10T00:00:02Z', '2026-09-10T00:00:02Z')",
            [],
        )
        .unwrap();
    let duplicate = connection.execute(
        "INSERT INTO turns(turn_id, session_id, ordinal, state, revision, created_at, updated_at)
         VALUES ('trn_fixture_2', 'ses_fixture', 2, 'CREATED', 0,
                 '2026-09-10T00:00:03Z', '2026-09-10T00:00:03Z')",
        [],
    );
    assert!(
        duplicate.is_err(),
        "at most one non-terminal turn per session"
    );
}

/// P2.1a: 0014 adds the cancel-request columns to an existing `turns` table
/// without touching the rows already there.
///
/// The pre-0014 fixture has a RUNNING turn. After the upgrade it must still be
/// RUNNING, and its cancel columns must read NULL — NULL meaning "no cancel was
/// ever requested", which is the truth for a row written before the column
/// existed, and not a reason named "unknown".
#[test]
fn the_turn_cancel_request_columns_upgrade_an_existing_database() {
    let dir = tempfile::tempdir().unwrap();
    let mut connection = open_writer(dir.path());

    migration::migrate(&mut connection, Some(1)).unwrap();
    connection
        .execute_batch(
            "INSERT INTO principals(principal_id, kind, created_at)
               VALUES ('prn_cancel', 'local_user', '2026-09-10T00:00:00Z');
             INSERT INTO workspaces(workspace_id, principal_id, canonical_root, created_at)
               VALUES ('wsp_cancel', 'prn_cancel', 'C:/cancel', '2026-09-10T00:00:00Z');
             INSERT INTO sessions(session_id, principal_id, workspace_id, state, created_at, updated_at)
               VALUES ('ses_cancel', 'prn_cancel', 'wsp_cancel', 'ACTIVE',
                       '2026-09-10T00:00:00Z', '2026-09-10T00:00:00Z');
             INSERT INTO turns(turn_id, session_id, ordinal, state, revision, created_at, updated_at)
               VALUES ('trn_cancel', 'ses_cancel', 1, 'RUNNING', 0,
                       '2026-09-10T00:00:02Z', '2026-09-10T00:00:02Z');",
        )
        .unwrap();

    let applied = migration::migrate(&mut connection, None).unwrap();
    assert!(
        applied.iter().any(|m| m.version == 14),
        "the upgrade must include 0014"
    );

    let (state, at, reason): (String, Option<String>, Option<String>) = connection
        .query_row(
            "SELECT state, cancel_requested_at, cancel_reason
             FROM turns WHERE turn_id = 'trn_cancel'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(state, "RUNNING", "0014 is additive; the row is untouched");
    assert!(
        at.is_none() && reason.is_none(),
        "a pre-0014 row reads NULL, which means no cancel was requested"
    );

    // The columns are writable, and the one-non-terminal-per-session index is
    // unaffected: it is partial on `state`, and neither new column is in it.
    connection
        .execute(
            "UPDATE turns
             SET cancel_requested_at = '2026-09-10T00:00:09Z', cancel_reason = 'user_cancel'
             WHERE turn_id = 'trn_cancel'",
            [],
        )
        .unwrap();
    let (at, reason): (String, String) = connection
        .query_row(
            "SELECT cancel_requested_at, cancel_reason FROM turns WHERE turn_id = 'trn_cancel'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(at, "2026-09-10T00:00:09Z");
    assert_eq!(reason, "user_cancel");
}

#[test]
fn migration_rerun_is_a_no_op() {
    let dir = tempfile::tempdir().unwrap();
    let mut connection = open_writer(dir.path());
    migration::migrate(&mut connection, None).unwrap();
    let again = migration::migrate(&mut connection, None).unwrap();
    assert!(again.is_empty());
}

#[test]
fn tampered_checksum_stops_startup() {
    let dir = tempfile::tempdir().unwrap();
    let mut connection = open_writer(dir.path());
    migration::migrate(&mut connection, None).unwrap();
    connection
        .execute(
            "UPDATE schema_versions SET checksum = 'tampered' WHERE version = 1",
            [],
        )
        .unwrap();
    let error = migration::migrate(&mut connection, None).unwrap_err();
    assert!(matches!(error, StorageError::MigrationChecksum { .. }));
}

#[test]
fn unknown_migration_state_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let mut connection = open_writer(dir.path());
    migration::migrate(&mut connection, None).unwrap();
    connection
        .execute(
            "INSERT INTO schema_versions(version, name, checksum, applied_at)
             VALUES (77, 'from-the-future', 'x', '2026-09-11T00:00:00Z')",
            [],
        )
        .unwrap();
    let error = migration::migrate(&mut connection, None).unwrap_err();
    assert!(matches!(error, StorageError::Corrupt(_)));
}

#[test]
fn foreign_key_and_unique_constraints_are_active() {
    let dir = tempfile::tempdir().unwrap();
    let mut connection = open_writer(dir.path());
    migration::migrate(&mut connection, None).unwrap();
    let foreign_keys: i64 = connection
        .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
        .unwrap();
    assert_eq!(foreign_keys, 1);

    let bad_fk = connection.execute(
        "INSERT INTO sessions(session_id, principal_id, workspace_id, state, revision, mode,
                              created_at, updated_at)
         VALUES ('ses_bad', 'prn_missing', 'wsp_missing', 'CREATED', 0, 'new',
                 '2026-09-11T00:00:00Z', '2026-09-11T00:00:00Z')",
        [],
    );
    assert!(bad_fk.is_err());

    connection
        .execute_batch(
            "INSERT INTO principals(principal_id, kind, created_at)
               VALUES ('prn_pk', 'local_user', '2026-09-11T00:00:00Z');",
        )
        .unwrap();
    let duplicate = connection.execute(
        "INSERT INTO principals(principal_id, kind, created_at)
         VALUES ('prn_pk', 'local_user', '2026-09-11T00:00:00Z')",
        [],
    );
    assert!(duplicate.is_err());
}
