//! Skill versions, the current head of each skill, and bindings to employees.

use windagent_db::rusqlite::{OptionalExtension, params};
use windagent_extension_api::{SkillBinding, SkillVersion};
use windagent_types::{EmployeeId, SafeU64};

use crate::db::Store;

/// Result of the CAS head move in `skills/restore`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillRestoreOutcome {
    Restored { version: SkillVersion, body: String },
    StaleHead { head: Option<String> },
    NotFound,
}

fn stored_ms(value: i64) -> SafeU64 {
    SafeU64::saturating(u64::try_from(value).unwrap_or(0))
}

fn version_from_row(row: &windagent_db::rusqlite::Row<'_>) -> rusqlite::Result<SkillVersion> {
    Ok(SkillVersion {
        name: row.get("name")?,
        version: row.get("version")?,
        created_ms: stored_ms(row.get("created_ms")?),
        note: row.get("note")?,
    })
}

use windagent_db::rusqlite;

impl Store {
    /// Records an immutable skill snapshot and makes it the current head.
    /// `version` is the caller-computed SHA-256 hex of `body`; an existing
    /// `(name, version)` row is kept unchanged while the head pointer moves.
    pub(crate) fn record_skill_version(
        &self,
        name: &str,
        version: &str,
        body: &str,
        note: &str,
        created_ms: i64,
    ) -> Result<(), windagent_db::DbError> {
        self.0.immediate(|tx| {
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
            Ok(())
        })
    }

    pub(crate) fn get_skill_version(
        &self,
        name: &str,
        version: &str,
    ) -> Result<Option<(SkillVersion, String)>, windagent_db::DbError> {
        self.0.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT name, version, body, note, created_ms FROM skill_versions \
                     WHERE name=?1 AND version=?2",
                    params![name, version],
                    |row| {
                        let body: String = row.get("body")?;
                        Ok((version_from_row(row)?, body))
                    },
                )
                .optional()?)
        })
    }

    /// All versions of `name`, newest first (`created_ms`, then insertion
    /// order for same-millisecond writes).
    pub(crate) fn list_skill_versions(
        &self,
        name: &str,
    ) -> Result<Vec<SkillVersion>, windagent_db::DbError> {
        self.0.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT name, version, note, created_ms FROM skill_versions \
                 WHERE name=?1 ORDER BY created_ms DESC, rowid DESC",
            )?;
            let rows = stmt.query_map(params![name], version_from_row)?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
    }

    pub(crate) fn get_skill_head(
        &self,
        name: &str,
    ) -> Result<Option<String>, windagent_db::DbError> {
        self.0.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT version FROM skill_heads WHERE name=?1",
                    params![name],
                    |row| row.get::<_, String>(0),
                )
                .optional()?)
        })
    }

    /// CAS restore: moves the head pointer to `version` only when the stored
    /// head equals `expected_head`. Restoring identical content reuses the
    /// hash's existing version row and still moves the head pointer.
    pub(crate) fn restore_skill_head(
        &self,
        name: &str,
        version: &str,
        expected_head: &str,
        updated_ms: i64,
    ) -> Result<SkillRestoreOutcome, windagent_db::DbError> {
        self.0.immediate(|tx| {
            let found = tx
                .query_row(
                    "SELECT name, version, body, note, created_ms FROM skill_versions \
                     WHERE name=?1 AND version=?2",
                    params![name, version],
                    |row| {
                        let body: String = row.get("body")?;
                        Ok((version_from_row(row)?, body))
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
            Ok(SkillRestoreOutcome::Restored {
                version: skill_version,
                body,
            })
        })
    }

    pub(crate) fn upsert_skill_binding(
        &self,
        binding: &SkillBinding,
    ) -> Result<(), windagent_db::DbError> {
        self.0.immediate(|tx| {
            tx.execute(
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
        })
    }

    #[allow(dead_code)]
    pub(crate) fn get_skill_binding(
        &self,
        employee_id: &EmployeeId,
        skill: &str,
    ) -> Result<Option<SkillBinding>, windagent_db::DbError> {
        self.0.read(|conn| {
            Ok(conn
                .query_row(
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
                .optional()?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_extension_api::SkillBinding;
    use windagent_types::EmployeeId;

    fn open_store() -> (Store, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = windagent_db::Db::open(dir.path().join("library.db")).expect("open database");
        let store = Store::open(std::sync::Arc::new(db)).expect("open store");
        (store, dir)
    }

    #[test]
    fn skill_version_store_records_heads_orders_and_cas_restores() {
        let (store, _dir) = open_store();
        store
            .record_skill_version("rust", "v1", "body-1", "upsert", 100)
            .unwrap();
        store
            .record_skill_version("rust", "v2", "body-2", "upsert", 200)
            .unwrap();
        store
            .record_skill_version("rust", "v3", "body-3", "install", 200)
            .unwrap();
        let versions = store.list_skill_versions("rust").unwrap();
        assert_eq!(
            versions
                .iter()
                .map(|version| version.version.as_str())
                .collect::<Vec<_>>(),
            vec!["v3", "v2", "v1"]
        );
        assert_eq!(store.get_skill_head("rust").unwrap().as_deref(), Some("v3"));
        let (meta, body) = store.get_skill_version("rust", "v1").unwrap().unwrap();
        assert_eq!((meta.version.as_str(), body.as_str()), ("v1", "body-1"));

        assert_eq!(
            store.restore_skill_head("rust", "v1", "v2", 300).unwrap(),
            SkillRestoreOutcome::StaleHead {
                head: Some("v3".to_string())
            }
        );
        match store.restore_skill_head("rust", "v1", "v3", 300).unwrap() {
            SkillRestoreOutcome::Restored { version, body } => {
                assert_eq!(version.version, "v1");
                assert_eq!(body, "body-1");
            }
            other => panic!("expected restored, got {other:?}"),
        }
        assert_eq!(store.get_skill_head("rust").unwrap().as_deref(), Some("v1"));
        // Same-hash content keeps the immutable row and still moves the head.
        store
            .record_skill_version("rust", "v1", "body-1", "ignored", 400)
            .unwrap();
        assert_eq!(store.get_skill_head("rust").unwrap().as_deref(), Some("v1"));
        let versions = store.list_skill_versions("rust").unwrap();
        assert_eq!(versions.len(), 3);
        let v1 = versions
            .iter()
            .find(|version| version.version == "v1")
            .unwrap();
        assert_eq!(v1.created_ms, SafeU64::new(100));
        assert_eq!(v1.note, "upsert");
        assert_eq!(
            store
                .restore_skill_head("rust", "missing", "v1", 500)
                .unwrap(),
            SkillRestoreOutcome::NotFound
        );
    }

    #[test]
    fn skill_binding_round_trips_and_updates() {
        let (store, _dir) = open_store();
        let binding = SkillBinding {
            employee_id: EmployeeId::from("emp-1"),
            skill: "rust".to_string(),
            version: "v1".to_string(),
            override_reason: "owner".to_string(),
        };
        store.upsert_skill_binding(&binding).unwrap();
        assert_eq!(
            store
                .get_skill_binding(&EmployeeId::from("emp-1"), "rust")
                .unwrap(),
            Some(binding.clone())
        );
        let mut updated = binding.clone();
        updated.version = "v2".to_string();
        updated.override_reason = String::new();
        store.upsert_skill_binding(&updated).unwrap();
        assert_eq!(
            store
                .get_skill_binding(&EmployeeId::from("emp-1"), "rust")
                .unwrap(),
            Some(updated)
        );
    }
}
