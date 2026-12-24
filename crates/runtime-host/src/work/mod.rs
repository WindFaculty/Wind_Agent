//! The database of work: schedules, runs, worktrees, the company tier and
//! orchestration (DES-G5-302/303, ADR-G5-010).
//!
//! These parts share one WAL database because they change together in one
//! transaction. Each file here owns its tables; nothing in this module knows
//! the services built on top. The services reach it as `Base::work`.

pub mod attention;
pub mod catalog;
pub mod company;
pub(crate) mod company_runs;
pub mod evals;
pub mod maintenance;
pub mod orchestration;
pub mod schedules;
pub mod skills;
pub(crate) mod triggers;

use std::ops::Deref;
use std::path::Path;
use std::sync::Arc;

use rusqlite::Connection;
use windagent_db::{Db, DbOptions};
pub use windagent_db::{DbError as StoreError, DbResult as StoreResult};
pub(crate) use windagent_db::{
    enum_text, opt_u64, parse_enum as parse_company_enum, parse_json as parse_company_json, to_i64,
    to_safe as num_i64, to_u64,
};
use windagent_run::RunLedger;

pub const SECRET_PROMPT_WARNING: &str =
    "Prompt chứa mẫu giống bí mật đã biết; hãy chuyển sang biến môi trường hoặc credential.";

pub(crate) fn ensure_columns(
    conn: &Connection,
    table: &str,
    columns: &[(&str, &str)],
) -> StoreResult<()> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let existing: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    for (name, ddl) in columns {
        if !existing.iter().any(|column| column == name) {
            conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {ddl}"), [])?;
        }
    }
    Ok(())
}

pub(crate) fn bare<T: serde::Serialize>(value: &T) -> String {
    enum_text(value).unwrap_or_default()
}

pub(crate) fn num(value: u64) -> windagent_types::SafeU64 {
    windagent_types::SafeU64::saturating(value)
}

pub(crate) fn json_text<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

/// Reaches the run tables through [`RunLedger`]; the other tables have their
/// functions here.
pub struct WorkStore {
    db: Arc<Db>,
    runs: RunLedger,
}

impl Deref for WorkStore {
    type Target = RunLedger;

    fn deref(&self) -> &RunLedger {
        &self.runs
    }
}

impl WorkStore {
    pub fn open(path: &Path) -> StoreResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| StoreError::Rejected(error.to_string()))?;
        }
        let options = DbOptions {
            foreign_keys: false,
            ..DbOptions::default()
        };
        let db = Arc::new(Db::open_with(path, options)?);
        let runs = RunLedger::open(Arc::clone(&db))?;
        let conn = db.lock()?;
        schedules::ensure_schema(&conn)?;
        company::ensure_schema(&conn)?;
        catalog::ensure_schema(&conn)?;
        skills::ensure_schema(&conn)?;
        evals::ensure_schema(&conn)?;
        maintenance::ensure_schema(&conn)?;
        orchestration::ensure_schema(&conn)?;
        triggers::ensure_schema(&conn)?;
        company_runs::ensure_schema(&conn)?;
        crate::session_config::ensure_schema(&conn)?;
        drop(conn);
        Ok(Self { db, runs })
    }

    fn lock(&self) -> StoreResult<std::sync::MutexGuard<'_, Connection>> {
        self.db.lock()
    }

    /// Runs `f` on the shared connection under the store lock; used by the
    /// orchestration tables that live in this same SQLite database.
    pub(crate) fn with_conn<T>(
        &self,
        f: impl FnOnce(&Connection) -> StoreResult<T>,
    ) -> StoreResult<T> {
        self.db.read(f)
    }
}

#[cfg(test)]
mod tests;
