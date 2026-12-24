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
pub mod runs;
pub mod schedules;
pub mod skills;
pub(crate) mod triggers;
pub mod worktrees;

use rusqlite::Connection;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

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

#[derive(Debug)]
pub enum StoreError {
    Sqlite(rusqlite::Error),
    Json(serde_json::Error),
    Io(std::io::Error),
    Lock,
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sqlite(error) => write!(formatter, "scheduler sqlite: {error}"),
            Self::Json(error) => write!(formatter, "scheduler json: {error}"),
            Self::Io(error) => write!(formatter, "scheduler io: {error}"),
            Self::Lock => formatter.write_str("scheduler store lock poisoned"),
        }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<serde_json::Error> for StoreError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

pub type StoreResult<T> = Result<T, StoreError>;

pub(crate) fn to_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

pub(crate) fn to_u64(value: i64) -> u64 {
    u64::try_from(value.max(0)).unwrap_or(0)
}

pub(crate) fn opt_u64(value: Option<i64>) -> Option<u64> {
    value.map(to_u64)
}

/// Bare snake_case text for enum columns (stored without JSON quotes).
pub(crate) fn enum_text<T: serde::Serialize>(value: &T) -> StoreResult<String> {
    Ok(serde_json::to_string(value)?.trim_matches('"').to_string())
}

pub(crate) fn bare<T: serde::Serialize>(value: &T) -> String {
    enum_text(value).unwrap_or_default()
}

pub(crate) fn num(value: u64) -> windagent_protocol::v3::SafeU64 {
    windagent_protocol::v3::SafeU64::saturating(value)
}

pub(crate) fn num_i64(value: i64) -> windagent_protocol::v3::SafeU64 {
    windagent_protocol::v3::SafeU64::saturating(to_u64(value))
}

pub(crate) fn json_or<T: serde::de::DeserializeOwned + Default>(text: &str) -> T {
    serde_json::from_str(text).unwrap_or_default()
}

pub(crate) fn json_text<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

pub(crate) fn parse_company_json<T: serde::de::DeserializeOwned>(
    text: &str,
) -> rusqlite::Result<T> {
    serde_json::from_str(text).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })
}

pub(crate) fn parse_company_enum<T: serde::de::DeserializeOwned>(
    text: &str,
) -> rusqlite::Result<T> {
    parse_company_json(&format!("\"{text}\""))
}

pub struct WorkStore {
    conn: Mutex<Connection>,
}

impl WorkStore {
    pub fn open(path: &Path) -> StoreResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(StoreError::Io)?;
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=OFF;",
        )?;
        schedules::ensure_schema(&conn)?;
        runs::ensure_schema(&conn)?;
        worktrees::ensure_schema(&conn)?;
        company::ensure_schema(&conn)?;
        catalog::ensure_schema(&conn)?;
        skills::ensure_schema(&conn)?;
        evals::ensure_schema(&conn)?;
        maintenance::ensure_schema(&conn)?;
        orchestration::ensure_schema(&conn)?;
        triggers::ensure_schema(&conn)?;
        company_runs::ensure_schema(&conn)?;
        crate::session_config::ensure_schema(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> StoreResult<std::sync::MutexGuard<'_, Connection>> {
        self.conn.lock().map_err(|_| StoreError::Lock)
    }

    /// Runs `f` on the shared connection under the store lock; used by the
    /// orchestration tables that live in this same SQLite database.
    pub(crate) fn with_conn<T>(
        &self,
        f: impl FnOnce(&Connection) -> StoreResult<T>,
    ) -> StoreResult<T> {
        let conn = self.lock()?;
        f(&conn)
    }
}

#[cfg(test)]
mod tests;
