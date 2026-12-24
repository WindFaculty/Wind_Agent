//! Skill versions, the current head of each skill, and bindings to employees.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use windagent_extension_api::{SkillBinding, SkillVersion};
use windagent_types::EmployeeId;

use super::*;

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS skill_versions (
    name TEXT NOT NULL,
    version TEXT NOT NULL,
    body TEXT NOT NULL,
    note TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    PRIMARY KEY (name, version)
);
CREATE INDEX IF NOT EXISTS skill_versions_name_created ON skill_versions(name, created_ms);
CREATE TABLE IF NOT EXISTS skill_heads (
    name TEXT PRIMARY KEY,
    version TEXT NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS skill_bindings (
    employee_id TEXT NOT NULL,
    skill TEXT NOT NULL,
    version TEXT NOT NULL,
    override_reason TEXT NOT NULL,
    PRIMARY KEY (employee_id, skill)
);
";

pub(super) fn ensure_schema(conn: &Connection) -> StoreResult<()> {
    conn.execute_batch(SCHEMA_SQL)?;
    Ok(())
}

/// Result of the CAS head move in `skills/restore`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillRestoreOutcome {
    Restored { version: SkillVersion, body: String },
    StaleHead { head: Option<String> },
    NotFound,
}

impl WorkStore {
    /// Records an immutable skill snapshot and makes it the current head.
    /// `version` is the caller-computed SHA-256 hex of `body`; an existing
    /// `(name, version)` row is kept unchanged while the head pointer moves.
    pub fn record_skill_version(
        &self,
        name: &str,
        version: &str,
        body: &str,
        note: &str,
        created_ms: i64,
    ) -> StoreResult<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO skill_versions (name, version, body, note, created_ms) \
             VALUES (?1,?2,?3,?4,?5) ON CONFLICT(name, version) DO NOTHING",
            params![name, version, body, note, created_ms],
        )?;
        tx.execute(
            "INSERT INTO skill_heads (name, version, updated_ms) VALUES (?1,?2,?3) \
             ON CONFLICT(name) DO UPDATE SET version=excluded.version, \
             updated_ms=excluded.updated_ms",
            params![name, version, created_ms],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn get_skill_version(
        &self,
        name: &str,
        version: &str,
    ) -> StoreResult<Option<(SkillVersion, String)>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT name, version, body, note, created_ms FROM skill_versions \
             WHERE name=?1 AND version=?2",
            params![name, version],
            |row| {
                let body: String = row.get("body")?;
                let skill_version = SkillVersion {
                    name: row.get("name")?,
                    version: row.get("version")?,
                    created_ms: num(to_u64(row.get::<_, i64>("created_ms")?)),
                    note: row.get("note")?,
                };
                Ok((skill_version, body))
            },
        )
        .optional()
        .map_err(Into::into)
    }

    /// All versions of `name`, newest first (`created_ms`, then insertion
    /// order for same-millisecond writes).
    pub fn list_skill_versions(&self, name: &str) -> StoreResult<Vec<SkillVersion>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT name, version, note, created_ms FROM skill_versions \
             WHERE name=?1 ORDER BY created_ms DESC, rowid DESC",
        )?;
        let rows = stmt.query_map(params![name], |row| {
            Ok(SkillVersion {
                name: row.get("name")?,
                version: row.get("version")?,
                created_ms: num(to_u64(row.get::<_, i64>("created_ms")?)),
                note: row.get("note")?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn get_skill_head(&self, name: &str) -> StoreResult<Option<String>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT version FROM skill_heads WHERE name=?1",
            params![name],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(Into::into)
    }

    /// CAS restore: moves the head pointer to `version` only when the stored
    /// head equals `expected_head`. Restoring identical content reuses the
    /// hash's existing version row and still moves the head pointer.
    pub fn restore_skill_head(
        &self,
        name: &str,
        version: &str,
        expected_head: &str,
        updated_ms: i64,
    ) -> StoreResult<SkillRestoreOutcome> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let found = tx
            .query_row(
                "SELECT name, version, body, note, created_ms FROM skill_versions \
                 WHERE name=?1 AND version=?2",
                params![name, version],
                |row| {
                    let body: String = row.get("body")?;
                    let skill_version = SkillVersion {
                        name: row.get("name")?,
                        version: row.get("version")?,
                        created_ms: num(to_u64(row.get::<_, i64>("created_ms")?)),
                        note: row.get("note")?,
                    };
                    Ok((skill_version, body))
                },
            )
            .optional()?;
        let Some((skill_version, body)) = found else {
            return Ok(SkillRestoreOutcome::NotFound);
        };
        let head: Option<String> = tx
            .query_row(
                "SELECT version FROM skill_heads WHERE name=?1",
                params![name],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        if head.as_deref() != Some(expected_head) {
            return Ok(SkillRestoreOutcome::StaleHead { head });
        }
        tx.execute(
            "INSERT INTO skill_heads (name, version, updated_ms) VALUES (?1,?2,?3) \
             ON CONFLICT(name) DO UPDATE SET version=excluded.version, \
             updated_ms=excluded.updated_ms",
            params![name, version, updated_ms],
        )?;
        tx.commit()?;
        Ok(SkillRestoreOutcome::Restored {
            version: skill_version,
            body,
        })
    }

    pub fn upsert_skill_binding(&self, binding: &SkillBinding) -> StoreResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO skill_bindings (employee_id, skill, version, override_reason) \
             VALUES (?1,?2,?3,?4) \
             ON CONFLICT(employee_id, skill) DO UPDATE SET version=excluded.version, \
             override_reason=excluded.override_reason",
            params![
                binding.employee_id.as_str(),
                binding.skill.as_str(),
                binding.version.as_str(),
                binding.override_reason.as_str(),
            ],
        )?;
        Ok(())
    }

    pub fn get_skill_binding(
        &self,
        employee_id: &EmployeeId,
        skill: &str,
    ) -> StoreResult<Option<SkillBinding>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT employee_id, skill, version, override_reason FROM skill_bindings \
             WHERE employee_id=?1 AND skill=?2",
            params![employee_id.as_str(), skill],
            |row| {
                Ok(SkillBinding {
                    employee_id: EmployeeId::new(row.get::<_, String>("employee_id")?),
                    skill: row.get("skill")?,
                    version: row.get("version")?,
                    override_reason: row.get("override_reason")?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }
}
