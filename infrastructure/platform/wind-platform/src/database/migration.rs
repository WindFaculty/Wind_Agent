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
}
