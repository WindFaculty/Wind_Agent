//! Forward-only migration runner (ADR-012).
//!
//! * One migration source: `migrations/sqlite/NNNN_*.sql`, embedded at build
//!   time so the runtime cannot drift from the repository.
//! * Released migrations are immutable: an applied checksum mismatch stops
//!   startup instead of silently repairing history.
//! * Every migration runs in its own controlled transaction.

use super::error::StorageError;
use super::hash::sha256_hex;
use rusqlite::Connection;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Migration {
    pub version: u32,
    pub name: &'static str,
    pub sql: &'static str,
}

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "0001_initial",
        sql: include_str!("../../../../../migrations/sqlite/0001_initial.sql"),
    },
    Migration {
        version: 2,
        name: "0002_task_agent_artifact_snapshot",
        sql: include_str!("../../../../../migrations/sqlite/0002_task_agent_artifact_snapshot.sql"),
    },
    Migration {
        version: 3,
        name: "0003_model_gateway",
        sql: include_str!("../../../../../migrations/sqlite/0003_model_gateway.sql"),
    },
    Migration {
        version: 4,
        name: "0004_tool_runtime",
        sql: include_str!("../../../../../migrations/sqlite/0004_tool_runtime.sql"),
    },
    Migration {
        version: 5,
        name: "0005_working_set",
        sql: include_str!("../../../../../migrations/sqlite/0005_working_set.sql"),
    },
    Migration {
        version: 6,
        name: "0006_delegation",
        sql: include_str!("../../../../../migrations/sqlite/0006_delegation.sql"),
    },
    Migration {
        version: 7,
        name: "0007_control_execution",
        sql: include_str!("../../../../../migrations/sqlite/0007_control_execution.sql"),
    },
    Migration {
        version: 8,
        name: "0008_control_execution_lifecycle",
        sql: include_str!("../../../../../migrations/sqlite/0008_control_execution_lifecycle.sql"),
    },
    Migration {
        version: 9,
        name: "0009_integration_dispatch",
        sql: include_str!("../../../../../migrations/sqlite/0009_integration_dispatch.sql"),
    },
    Migration {
        version: 10,
        name: "0010_control_execution_waiting_approval",
        sql: include_str!(
            "../../../../../migrations/sqlite/0010_control_execution_waiting_approval.sql"
        ),
    },
    Migration {
        version: 11,
        name: "0011_delegation_writer",
        sql: include_str!("../../../../../migrations/sqlite/0011_delegation_writer.sql"),
    },
    Migration {
        version: 12,
        name: "0012_delegation_inbox_epoch",
        sql: include_str!("../../../../../migrations/sqlite/0012_delegation_inbox_epoch.sql"),
    },
    Migration {
        version: 13,
        name: "0013_delegation_attempt_reason",
        sql: include_str!("../../../../../migrations/sqlite/0013_delegation_attempt_reason.sql"),
    },
    Migration {
        version: 14,
        name: "0014_turn_cancel_requested",
        sql: include_str!("../../../../../migrations/sqlite/0014_turn_cancel_requested.sql"),
    },
    Migration {
        version: 15,
        name: "0015_model_request_attempts",
        sql: include_str!("../../../../../migrations/sqlite/0015_model_request_attempts.sql"),
    },
    Migration {
        version: 16,
        name: "0016_model_attempt_caller_provenance",
        sql: include_str!(
            "../../../../../migrations/sqlite/0016_model_attempt_caller_provenance.sql"
        ),
    },
    // 0017 (global asset library) is owned by a sibling worktree and is not in
    // this branch's base. Versions are an allowlist, not a sequence, so the
    // upgrade path 0012 -> head takes whatever is embedded (see migration.rs
    // test `the_attempt_reason_upgrades_an_existing_database_and_round_trips`).
    Migration {
        version: 18,
        name: "0018_film_core",
        sql: include_str!("../../../../../migrations/sqlite/0018_film_core.sql"),
    },
];

pub fn latest_version() -> u32 {
    MIGRATIONS.iter().map(|m| m.version).max().unwrap_or(0)
}

pub fn migration(version: u32) -> Option<&'static Migration> {
    MIGRATIONS.iter().find(|m| m.version == version)
}

/// Migration identity is line-ending independent.
///
/// `include_str!` embeds the checkout's bytes, and with `core.autocrlf=true` a
/// fresh Windows checkout embeds CRLF while the released database recorded LF.
/// Hashing the LF-normalized SQL gives one checksum per migration on every
/// platform and keeps already-released databases openable (P00 baseline).
pub fn checksum(sql: &str) -> String {
    sha256_hex(normalize_line_endings(sql).as_bytes())
}

fn normalize_line_endings(sql: &str) -> String {
    if sql.contains('\r') {
        sql.replace("\r\n", "\n")
    } else {
        sql.to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedMigration {
    pub version: u32,
    pub name: String,
    pub checksum: String,
}

pub const SCHEMA_VERSIONS_TABLE: &str = "schema_versions";

fn ensure_version_table(connection: &Connection) -> Result<(), StorageError> {
    connection
        .execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS {SCHEMA_VERSIONS_TABLE}(
               version INTEGER PRIMARY KEY,
               name TEXT NOT NULL,
               checksum TEXT NOT NULL,
               applied_at TEXT NOT NULL
             );"
        ))
        .map_err(StorageError::from)
}

/// Applied migrations, ordered by version.
pub fn applied(connection: &Connection) -> Result<Vec<AppliedMigration>, StorageError> {
    ensure_version_table(connection)?;
    let mut statement = connection
        .prepare(&format!(
            "SELECT version, name, checksum FROM {SCHEMA_VERSIONS_TABLE} ORDER BY version"
        ))
        .map_err(StorageError::from)?;
    let rows = statement
        .query_map([], |row| {
            Ok(AppliedMigration {
                version: row.get(0)?,
                name: row.get(1)?,
                checksum: row.get(2)?,
            })
        })
        .map_err(StorageError::from)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(StorageError::from)?);
    }
    Ok(out)
}

pub fn current_version(connection: &Connection) -> Result<u32, StorageError> {
    Ok(applied(connection)?.last().map(|m| m.version).unwrap_or(0))
}

fn apply_one(connection: &mut Connection, migration: &Migration) -> Result<(), StorageError> {
    let tx = connection
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(StorageError::from)?;
    tx.execute_batch(migration.sql)
        .map_err(|error| StorageError::Migration {
            version: migration.version,
            name: migration.name.to_string(),
            reason: error.to_string(),
        })?;
    tx.execute(
        &format!(
            "INSERT INTO {SCHEMA_VERSIONS_TABLE}(version, name, checksum, applied_at)
             VALUES (?1, ?2, ?3, ?4)"
        ),
        rusqlite::params![
            migration.version,
            migration.name,
            checksum(migration.sql),
            wind_kernel::Timestamp::now_utc().to_rfc3339_utc()
        ],
    )
    .map_err(|error| StorageError::Migration {
        version: migration.version,
        name: migration.name.to_string(),
        reason: error.to_string(),
    })?;
    tx.commit().map_err(|error| StorageError::Migration {
        version: migration.version,
        name: migration.name.to_string(),
        reason: error.to_string(),
    })
}

/// Apply all pending migrations (or up to `target`, used by fixture builders).
///
/// Verification rules:
/// * an applied version missing from the embedded set is corruption;
/// * an applied checksum differing from the embedded checksum stops startup;
/// * a recorded version newer than the embedded head stops startup.
pub fn migrate(
    connection: &mut Connection,
    target: Option<u32>,
) -> Result<Vec<AppliedMigration>, StorageError> {
    ensure_version_table(connection)?;
    let applied_rows = applied(connection)?;
    let head = latest_version();

    for row in &applied_rows {
        let Some(known) = migration(row.version) else {
            return Err(StorageError::Corrupt(format!(
                "schema_versions contains unknown migration {} ({})",
                row.version, row.name
            )));
        };
        let expected = checksum(known.sql);
        if expected != row.checksum {
            return Err(StorageError::MigrationChecksum {
                version: row.version,
                expected,
                found: row.checksum.clone(),
            });
        }
    }

    if let Some(last) = applied_rows.last() {
        if last.version > head {
            return Err(StorageError::SchemaTooNew {
                found: last.version,
                supported: head,
            });
        }
    }

    let ceiling = target.unwrap_or(head);
    let mut newly_applied = Vec::new();
    for migration in MIGRATIONS {
        if migration.version > ceiling {
            break;
        }
        if applied_rows
            .iter()
            .any(|row| row.version == migration.version)
        {
            continue;
        }
        apply_one(connection, migration)?;
        newly_applied.push(AppliedMigration {
            version: migration.version,
            name: migration.name.to_string(),
            checksum: checksum(migration.sql),
        });
    }
    Ok(newly_applied)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .pragma_update(None, "foreign_keys", "ON")
            .unwrap();
        connection
    }

    #[test]
    fn checksum_is_line_ending_independent() {
        // Regression for the P00 baseline finding: a fresh Windows checkout
        // embeds CRLF while the released database recorded LF; the checksum
        // must not depend on the checkout's line endings.
        assert_eq!(
            checksum("CREATE TABLE t(a TEXT);\r\nCREATE INDEX i ON t(a);\r\n"),
            checksum("CREATE TABLE t(a TEXT);\nCREATE INDEX i ON t(a);\n")
        );
        assert_ne!(checksum("a\n"), checksum("b\n"));
    }

    #[test]
    fn fresh_database_reaches_head_idempotently() {
        let mut connection = memory();
        let applied = migrate(&mut connection, None).unwrap();
        assert_eq!(applied.len(), MIGRATIONS.len());
        assert_eq!(current_version(&connection).unwrap(), latest_version());
        let again = migrate(&mut connection, None).unwrap();
        assert!(again.is_empty(), "second run must not mutate");
    }

    #[test]
    fn target_limited_migration_supports_old_fixtures() {
        let mut connection = memory();
        migrate(&mut connection, Some(1)).unwrap();
        assert_eq!(current_version(&connection).unwrap(), 1);
        migrate(&mut connection, None).unwrap();
        assert_eq!(current_version(&connection).unwrap(), latest_version());
    }

    #[test]
    fn waiting_approval_migration_preserves_existing_rows() {
        let mut connection = memory();
        migrate(&mut connection, Some(9)).unwrap();
        connection
            .execute_batch(
                "INSERT INTO principals(principal_id, kind, created_at)
                 VALUES ('prn_mig', 'local_user', '2026-01-01T00:00:00Z');
                 INSERT INTO workspaces(workspace_id, principal_id, canonical_root, created_at)
                 VALUES ('wsp_mig', 'prn_mig', 'C:/migration', '2026-01-01T00:00:00Z');
                 INSERT INTO sessions(session_id, principal_id, workspace_id, state, created_at, updated_at)
                 VALUES ('ses_mig', 'prn_mig', 'wsp_mig', 'ACTIVE', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
                 INSERT INTO turns(turn_id, session_id, ordinal, state, execution_phase, created_at, updated_at)
                 VALUES ('trn_mig', 'ses_mig', 1, 'RUNNING', 'WAITING_APPROVAL', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
                 INSERT INTO control_executions(operation_id, scope, idempotency_key, payload_hash,
                     session_id, turn_id, workspace_root, goal, state, accepted_at, updated_at)
                 VALUES ('cex_mig', 'prn_mig', 'mig-key', 'hash', 'ses_mig', 'trn_mig',
                     'C:/migration', 'goal', 'QUEUED', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');",
            )
            .unwrap();
        migrate(&mut connection, None).unwrap();
        let state: String = connection
            .query_row(
                "SELECT state FROM control_executions WHERE operation_id = 'cex_mig'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(state, "QUEUED");
        connection
            .execute(
                "UPDATE control_executions SET state = 'WAITING_APPROVAL'
                 WHERE operation_id = 'cex_mig'",
                [],
            )
            .unwrap();
        let completed: Option<String> = connection
            .query_row(
                "SELECT completed_at FROM control_executions WHERE operation_id = 'cex_mig'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(completed, None);
    }

    #[test]
    fn tampered_checksum_stops_migration() {
        let mut connection = memory();
        migrate(&mut connection, Some(1)).unwrap();
        connection
            .execute(
                "UPDATE schema_versions SET checksum = 'tampered' WHERE version = 1",
                [],
            )
            .unwrap();
        let error = migrate(&mut connection, None).unwrap_err();
        assert!(matches!(error, StorageError::MigrationChecksum { .. }));
    }

    #[test]
    fn delegation_tables_exist_at_head() {
        let mut connection = memory();
        migrate(&mut connection, None).unwrap();
        for table in [
            "task_specs",
            "task_edges",
            "task_assignments",
            "worker_results",
            "budget_reservations",
            "resource_leases",
            "resource_grants",
        ] {
            let count: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    rusqlite::params![table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 1, "missing delegation table {table}");
        }
    }

    #[test]
    fn delegation_migration_preserves_old_task_rows() {
        let mut connection = memory();
        migrate(&mut connection, Some(5)).unwrap();
        connection
            .execute(
                "INSERT INTO principals(principal_id, kind, created_at)
                 VALUES ('prn_1', 'local_user', '2026-09-18T00:00:00Z')",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO workspaces(workspace_id, principal_id, canonical_root, created_at)
                 VALUES ('wsp_1', 'prn_1', 'c:/repo', '2026-09-18T00:00:00Z')",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO sessions(session_id, principal_id, workspace_id, state, created_at, updated_at)
                 VALUES ('ses_1', 'prn_1', 'wsp_1', 'ACTIVE', '2026-09-18T00:00:00Z', '2026-09-18T00:00:00Z')",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO tasks(task_id, session_id, state, created_at, updated_at)
                 VALUES ('tsk_1', 'ses_1', 'PENDING', '2026-09-18T00:00:00Z', '2026-09-18T00:00:00Z')",
                [],
            )
            .unwrap();

        migrate(&mut connection, None).unwrap();

        let state: String = connection
            .query_row(
                "SELECT state FROM tasks WHERE task_id = 'tsk_1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(state, "PENDING", "old task rows survive the WA04 migration");
        let applied = current_version(&connection).unwrap();
        assert_eq!(applied, latest_version());
    }

    #[test]
    fn unknown_applied_version_is_corruption() {
        let mut connection = memory();
        migrate(&mut connection, None).unwrap();
        connection
            .execute(
                "INSERT INTO schema_versions(version, name, checksum, applied_at)
                 VALUES (99, 'future', 'x', '2026-09-11T00:00:00Z')",
                [],
            )
            .unwrap();
        let error = migrate(&mut connection, None).unwrap_err();
        assert!(matches!(error, StorageError::Corrupt(_)));
    }

    /// principals -> workspaces -> sessions, the FK chain every `tasks` row hangs
    /// off. Returns the session id so each test names its own rows.
    fn seed_session(connection: &Connection, suffix: &str) {
        connection
            .execute_batch(&format!(
                "INSERT INTO principals(principal_id, kind, created_at)
                 VALUES ('prn_{suffix}', 'local_user', '2026-09-29T00:00:00Z');
                 INSERT INTO workspaces(workspace_id, principal_id, canonical_root, created_at)
                 VALUES ('wsp_{suffix}', 'prn_{suffix}', 'c:/{suffix}', '2026-09-29T00:00:00Z');
                 INSERT INTO sessions(session_id, principal_id, workspace_id, state, created_at, updated_at)
                 VALUES ('ses_{suffix}', 'prn_{suffix}', 'wsp_{suffix}', 'ACTIVE',
                         '2026-09-29T00:00:00Z', '2026-09-29T00:00:00Z');"
            ))
            .unwrap();
    }

    fn query_plan(connection: &Connection, sql: &str) -> String {
        let mut statement = connection
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap();
        let details = statement
            .query_map([], |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<String>, _>>()
            .unwrap();
        details.join(" | ")
    }

    #[test]
    fn delegation_writer_indexes_exist_at_head() {
        let mut connection = memory();
        migrate(&mut connection, None).unwrap();
        for index in [
            "tasks_ready_idx",
            "tasks_ready_due_idx",
            "task_assignments_lease_idx",
            "task_event_inbox_unconsumed_idx",
        ] {
            let count: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
                    rusqlite::params![index],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 1, "missing delegation writer index {index}");
        }
        for table in ["task_event_inbox", "task_attempt_history"] {
            let count: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    rusqlite::params![table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 1, "missing delegation writer table {table}");
        }
        // The two columns the hot queries order by, and no datetime in sight.
        for (table, column) in [
            ("tasks", "dispatch_at_ms"),
            ("task_assignments", "lease_expires_at_ms"),
        ] {
            let declared: String = connection
                .query_row(
                    "SELECT type FROM pragma_table_info(?1) WHERE name = ?2",
                    rusqlite::params![table, column],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(declared, "INTEGER", "{table}.{column} must be epoch ms");
        }
    }

    #[test]
    fn delegation_migration_preserves_existing_rows() {
        let mut connection = memory();
        migrate(&mut connection, Some(10)).unwrap();
        seed_session(&connection, "keep");
        connection
            .execute_batch(
                "INSERT INTO tasks(task_id, session_id, state, created_at, updated_at)
                 VALUES ('tsk_keep', 'ses_keep', 'RUNNING', '2026-09-29T00:00:00Z', '2026-09-29T00:00:00Z');
                 INSERT INTO task_attempts(attempt_id, task_id, attempt_number, state, created_at, updated_at)
                 VALUES ('att_keep_1', 'tsk_keep', 1, 'ACTIVE', '2026-09-29T00:00:00Z', '2026-09-29T00:00:00Z');
                 INSERT INTO task_assignments(assignment_id, task_id, attempt_id, role, generation, state,
                     created_at, updated_at)
                 VALUES ('asg_keep_1', 'tsk_keep', 'att_keep_1', 'coder', 1, 'RUNNING',
                     '2026-09-29T00:00:00Z', '2026-09-29T00:00:00Z');",
            )
            .unwrap();

        migrate(&mut connection, None).unwrap();
        assert_eq!(current_version(&connection).unwrap(), latest_version());

        // All three pre-0011 rows survive, byte for byte.
        let task_state: String = connection
            .query_row(
                "SELECT state FROM tasks WHERE task_id = 'tsk_keep'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(task_state, "RUNNING");
        let attempt_number: i64 = connection
            .query_row(
                "SELECT attempt_number FROM task_attempts WHERE attempt_id = 'att_keep_1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(attempt_number, 1);
        let generation: i64 = connection
            .query_row(
                "SELECT generation FROM task_assignments WHERE assignment_id = 'asg_keep_1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(generation, 1);

        // A row written before 0011 lands with NULL dispatch time and is
        // invisible to the due sweep: fail-closed, never run by surprise.
        let due_before: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM tasks
                 WHERE state = 'READY' AND dispatch_at_ms IS NOT NULL
                   AND (dispatch_at_ms, task_id) > (-1, '') AND dispatch_at_ms <= 999",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(due_before, 0, "an unstamped task is never due");

        // Same for the lease: the released TEXT column is not orderable, so
        // until lease_expires_at_ms is stamped the reaper sweep is empty.
        let lease_before: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM task_assignments
                 WHERE lease_expires_at_ms IS NOT NULL AND lease_expires_at_ms <= 999",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(lease_before, 0, "an unstamped lease is never expired");

        // Now the pre-0011 rows are stamped and both new indexes see them.
        connection
            .execute_batch(
                "UPDATE tasks SET state = 'READY', dispatch_at_ms = 500 WHERE task_id = 'tsk_keep';
                 UPDATE task_assignments SET lease_expires_at_ms = 400 WHERE assignment_id = 'asg_keep_1';",
            )
            .unwrap();

        // The documented due query, verbatim, page one from the (-1, '') cursor.
        let due: String = connection
            .query_row(
                "SELECT task_id FROM tasks
                 WHERE state = 'READY'
                   AND dispatch_at_ms IS NOT NULL
                   AND (dispatch_at_ms, task_id) > (-1, '')
                   AND dispatch_at_ms <= 999
                 ORDER BY dispatch_at_ms, task_id
                 LIMIT 10",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(due, "tsk_keep");

        // ... and it does not re-read that row on the next page.
        let next_page: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM tasks
                 WHERE state = 'READY'
                   AND dispatch_at_ms IS NOT NULL
                   AND (dispatch_at_ms, task_id) > (500, 'tsk_keep')
                   AND dispatch_at_ms <= 999",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(next_page, 0, "row-value cursor must not repeat a page");

        let expired: String = connection
            .query_row(
                "SELECT assignment_id FROM task_assignments
                 WHERE lease_expires_at_ms IS NOT NULL
                   AND (lease_expires_at_ms, assignment_id) > (-1, '')
                   AND lease_expires_at_ms <= 999
                 ORDER BY lease_expires_at_ms, assignment_id
                 LIMIT 10",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(expired, "asg_keep_1");
    }

    #[test]
    fn due_and_lease_sweeps_are_ordered_index_scans() {
        let mut connection = memory();
        migrate(&mut connection, None).unwrap();
        let plan = query_plan(
            &connection,
            "SELECT task_id FROM tasks
             WHERE state = 'READY'
               AND dispatch_at_ms IS NOT NULL
               AND (dispatch_at_ms, task_id) > (-1, '')
               AND dispatch_at_ms <= 999
             ORDER BY dispatch_at_ms, task_id
             LIMIT 10",
        );
        assert!(
            plan.contains("COVERING INDEX tasks_ready_due_idx"),
            "due sweep must be a covering index scan, got: {plan}"
        );
        assert!(
            !plan.contains("TEMP B-TREE"),
            "due sweep must not sort, got: {plan}"
        );

        let plan = query_plan(
            &connection,
            "SELECT assignment_id, task_id, attempt_id, generation FROM task_assignments
             WHERE lease_expires_at_ms IS NOT NULL
               AND (lease_expires_at_ms, assignment_id) > (-1, '')
               AND lease_expires_at_ms <= 999
             ORDER BY lease_expires_at_ms, assignment_id
             LIMIT 10",
        );
        assert!(
            plan.contains("INDEX task_assignments_lease_idx"),
            "lease sweep must be an index scan, got: {plan}"
        );
        assert!(
            !plan.contains("TEMP B-TREE"),
            "lease sweep must not sort, got: {plan}"
        );

        let plan = query_plan(
            &connection,
            "SELECT seq, task_id, generation, kind, payload, received_at_ms
             FROM task_event_inbox
             WHERE task_id = 'tsk_keep' AND consumed_at_ms IS NULL
             ORDER BY seq
             LIMIT 10",
        );
        // The per-task drain below is RETAINED, NOT PENDING. 0011 shipped
        // `task_event_inbox_unconsumed_idx` and its reader; the reader was deleted
        // once the driver moved to the whole-backlog `backlog` query served by
        // `task_event_inbox_backlog_idx` (0012). The index cannot be dropped — 0011
        // is released (ADR-012) — so this assertion stays as a shape check. Do
        // NOT read it as "someone still needs the per-task query": nothing issues
        // it, and re-adding the reader would be re-introducing the at-least-once
        // confusion the inbox docs now rule out.
        assert!(
            plan.contains("task_event_inbox_unconsumed_idx"),
            "inbox drain must use the unconsumed index, got: {plan}"
        );
        assert!(
            !plan.contains("TEMP B-TREE"),
            "inbox drain must not sort, got: {plan}"
        );
    }

    #[test]
    fn early_worker_result_is_retrievable_until_consumed() {
        let mut connection = memory();
        migrate(&mut connection, None).unwrap();
        seed_session(&connection, "inbox");
        connection
            .execute_batch(
                "INSERT INTO tasks(task_id, session_id, state, created_at, updated_at)
                 VALUES ('tsk_inbox', 'ses_inbox', 'WAITING_CHILDREN', '2026-09-29T00:00:00Z', '2026-09-29T00:00:00Z');",
            )
            .unwrap();
        // The worker reports before the parent advanced. The report is stored,
        // not dropped, and not written to worker_results where nobody looks.
        connection
            .execute_batch(
                "INSERT INTO task_event_inbox(task_id, generation, kind, payload, received_at_ms)
                 VALUES ('tsk_inbox', 1, 'WORKER_RESULT', '{\"status\":\"ok\"}', 700);
                 INSERT INTO task_event_inbox(task_id, generation, kind, payload, received_at_ms)
                 VALUES ('tsk_inbox', 1, 'HEARTBEAT', '{}', 710);",
            )
            .unwrap();
        // A second task's backlog must not bleed into the first's drain.
        connection
            .execute(
                "INSERT INTO tasks(task_id, session_id, state, created_at, updated_at)
                 VALUES ('tsk_other', 'ses_inbox', 'WAITING_CHILDREN', '2026-09-29T00:00:00Z', '2026-09-29T00:00:00Z')",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO task_event_inbox(task_id, generation, kind, payload, received_at_ms)
                 VALUES ('tsk_other', 1, 'WORKER_RESULT', '{\"status\":\"ok\"}', 705)",
                [],
            )
            .unwrap();

        let pending = |connection: &Connection, task_id: &str| -> Vec<(i64, String)> {
            let mut statement = connection
                .prepare(
                    "SELECT seq, kind FROM task_event_inbox
                     WHERE task_id = ?1 AND consumed_at_ms IS NULL
                     ORDER BY seq
                     LIMIT 10",
                )
                .unwrap();
            let rows = statement
                .query_map(rusqlite::params![task_id], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            rows
        };

        let backlog = pending(&connection, "tsk_inbox");
        assert_eq!(
            backlog,
            vec![
                (1, "WORKER_RESULT".to_string()),
                (2, "HEARTBEAT".to_string())
            ],
            "an early result must be retrievable in order, for its own task only"
        );
        assert_eq!(pending(&connection, "tsk_other").len(), 1);

        // Draining marks the rows consumed; a re-drain is empty, and the row
        // count never changed.
        connection
            .execute(
                "UPDATE task_event_inbox SET consumed_at_ms = 800
                 WHERE task_id = 'tsk_inbox' AND consumed_at_ms IS NULL",
                [],
            )
            .unwrap();
        assert!(pending(&connection, "tsk_inbox").is_empty());
        let total: i64 = connection
            .query_row("SELECT COUNT(*) FROM task_event_inbox", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(total, 3, "draining marks rows consumed, it never deletes");

        // A re-delivery of the same (task, generation, kind) is a no-op, not an
        // error, so a worker retrying its report cannot fail the DAG.
        connection
            .execute(
                "INSERT OR IGNORE INTO task_event_inbox(task_id, generation, kind, payload, received_at_ms)
                 VALUES ('tsk_inbox', 1, 'WORKER_RESULT', '{\"status\":\"ok\"}', 900)",
                [],
            )
            .unwrap();
        let total: i64 = connection
            .query_row("SELECT COUNT(*) FROM task_event_inbox", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(total, 3);
    }

    #[test]
    fn inbox_backlog_drain_is_an_ordered_index_scan_and_keeps_the_per_task_one() {
        let mut connection = memory();
        migrate(&mut connection, None).unwrap();
        // The new column exists and the released per-task index is still there.
        for index in [
            "task_event_inbox_backlog_idx",
            "task_event_inbox_unconsumed_idx",
        ] {
            let count: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
                    rusqlite::params![index],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 1, "missing inbox index {index}");
        }
        seed_session(&connection, "epoch");
        connection
            .execute_batch(
                "INSERT INTO tasks(task_id, session_id, state, created_at, updated_at)
                 VALUES ('tsk_epoch', 'ses_epoch', 'WAITING_CHILDREN', '2026-09-29T00:00:00Z',
                         '2026-09-29T00:00:00Z');",
            )
            .unwrap();

        // A row written before 0012 lands with a NULL epoch. NULL is "unknown",
        // not "any epoch": the driver refuses it, so it must stay distinguishable.
        connection
            .execute(
                "INSERT INTO task_event_inbox(task_id, generation, kind, payload, received_at_ms)
                 VALUES ('tsk_epoch', 1, 'worker_result', '{}', 10)",
                [],
            )
            .unwrap();
        let pre: Option<i64> = connection
            .query_row(
                "SELECT scheduler_epoch FROM task_event_inbox WHERE task_id = 'tsk_epoch'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pre, None, "a pre-0012 row carries no epoch at all");
        connection
            .execute(
                "UPDATE task_event_inbox SET scheduler_epoch = 4, consumed_at_ms = 20
                 WHERE task_id = 'tsk_epoch'",
                [],
            )
            .unwrap();
        let post: Option<i64> = connection
            .query_row(
                "SELECT scheduler_epoch FROM task_event_inbox WHERE task_id = 'tsk_epoch'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(post, Some(4));

        // The whole-backlog drain is the driver's query verbatim: ordered by seq,
        // no temp b-tree, and the kind filter does not push it off the index.
        let plan = query_plan(
            &connection,
            "SELECT seq, task_id, generation, kind, payload, received_at_ms, scheduler_epoch
             FROM task_event_inbox
             WHERE consumed_at_ms IS NULL
               AND kind IN ('worker_result', 'worker_heartbeat')
             ORDER BY seq
             LIMIT 10",
        );
        assert!(
            plan.contains("task_event_inbox_backlog_idx"),
            "the backlog drain must be an index scan, got: {plan}"
        );
        assert!(
            !plan.contains("TEMP B-TREE"),
            "the backlog drain must not sort, got: {plan}"
        );

        // The released per-task query still uses its own index (ADR-012: nothing
        // released is dropped to make room for the new one).
        let plan = query_plan(
            &connection,
            "SELECT seq, task_id, generation, kind, payload, received_at_ms
             FROM task_event_inbox
             WHERE task_id = 'tsk_epoch' AND consumed_at_ms IS NULL
             ORDER BY seq
             LIMIT 10",
        );
        assert!(
            plan.contains("task_event_inbox_unconsumed_idx"),
            "the per-task drain must keep its index, got: {plan}"
        );
        // Retained shape check, not a pending task - see the note on the sibling
        // assertion in the 0011 migration tests.
    }

    #[test]
    fn duplicate_attempt_generation_is_rejected_so_replay_is_a_no_op() {
        let mut connection = memory();
        migrate(&mut connection, None).unwrap();
        seed_session(&connection, "hist");
        connection
            .execute_batch(
                "INSERT INTO tasks(task_id, session_id, state, created_at, updated_at)
                 VALUES ('tsk_hist', 'ses_hist', 'RUNNING', '2026-09-29T00:00:00Z', '2026-09-29T00:00:00Z');
                 INSERT INTO task_attempts(attempt_id, task_id, attempt_number, state, created_at, updated_at)
                 VALUES ('att_hist_1', 'tsk_hist', 1, 'ACTIVE', '2026-09-29T00:00:00Z', '2026-09-29T00:00:00Z');
                 INSERT INTO task_attempt_history(task_id, generation, attempt_id, from_state, to_state, recorded_at_ms)
                 VALUES ('tsk_hist', 1, 'att_hist_1', 'PENDING', 'CLAIMED', 600);",
            )
            .unwrap();

        // A replayed record for the same (task_id, generation) is refused by
        // the UNIQUE constraint. A second generation for the same task is not:
        // UNIQUE(task_id, generation) is not UNIQUE(task_id).
        let duplicate = connection.execute(
            "INSERT INTO task_attempt_history(task_id, generation, attempt_id, from_state, to_state, recorded_at_ms)
             VALUES ('tsk_hist', 1, 'att_hist_1', 'CLAIMED', 'RUNNING', 601)",
            [],
        );
        assert!(
            duplicate.is_err(),
            "one attempt record per (task_id, generation)"
        );

        connection
            .execute(
                "INSERT OR IGNORE INTO task_attempt_history(task_id, generation, attempt_id, from_state, to_state, recorded_at_ms)
                 VALUES ('tsk_hist', 1, 'att_hist_1', 'CLAIMED', 'RUNNING', 601)",
                [],
            )
            .unwrap();
        connection
            .execute_batch(
                "INSERT INTO task_attempts(attempt_id, task_id, attempt_number, state, created_at, updated_at)
                 VALUES ('att_hist_2', 'tsk_hist', 2, 'ACTIVE', '2026-09-29T00:00:00Z', '2026-09-29T00:00:00Z');
                 INSERT OR IGNORE INTO task_attempt_history(task_id, generation, attempt_id, from_state, to_state, recorded_at_ms)
                 VALUES ('tsk_hist', 2, 'att_hist_2', 'RETRY_PENDING', 'CLAIMED', 700);",
            )
            .unwrap();

        let history: Vec<(i64, String)> = {
            let mut statement = connection
                .prepare(
                    "SELECT generation, to_state FROM task_attempt_history
                     WHERE task_id = 'tsk_hist' ORDER BY generation",
                )
                .unwrap();
            let rows = statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            rows
        };
        assert_eq!(
            history,
            vec![(1, "CLAIMED".to_string()), (2, "CLAIMED".to_string()),],
            "a replay is a no-op and a retry appends"
        );
    }
}
