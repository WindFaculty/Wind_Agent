//! SQLite database with per-domain forward-only migrations.
//!
//! One file may hold several domains (for example work schedules, runs and
//! orchestration). Each domain records its own version in `schema_version`,
//! so a domain can move forward without touching the others.
//!
//! The connection is synchronous and blocking. In async code wrap calls in
//! `tokio::task::spawn_blocking`; [`Db`] is `Send + Sync` and guards its
//! connection with a mutex.
//!
//! Pragmas follow the existing stores in this repository: WAL, synchronous
//! NORMAL, a busy timeout and foreign keys (on by default for new schemas).
//! Migrations and [`Db::immediate`] use `BEGIN IMMEDIATE` so two processes
//! opening the same file cannot run the same migration twice.

mod column;

use std::fmt;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rusqlite::{
    Connection, ErrorCode, OptionalExtension, Transaction, TransactionBehavior, params,
};

pub use column::{
    enum_text, json_or_default, opt_u64, parse_enum, parse_json, to_i64, to_safe, to_u64,
};
pub use rusqlite;

/// Default `busy_timeout` for a new connection.
pub const DEFAULT_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// How [`Db::open_with`] configures a new connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbOptions {
    pub busy_timeout: Duration,
    /// `PRAGMA foreign_keys`; true by default for new schemas.
    pub foreign_keys: bool,
}

impl Default for DbOptions {
    fn default() -> Self {
        Self {
            busy_timeout: DEFAULT_BUSY_TIMEOUT,
            foreign_keys: true,
        }
    }
}

/// A migration callback, for steps that need code rather than plain SQL.
pub type MigrationFn = for<'conn> fn(&'conn Transaction<'conn>) -> Result<(), DbError>;

/// One forward migration of a domain. Versions are strictly increasing and
/// start above zero.
#[derive(Clone, Copy, Debug)]
pub enum Migration {
    Sql { version: u32, sql: &'static str },
    Function { version: u32, apply: MigrationFn },
}

impl Migration {
    /// A migration made of one or more SQL statements.
    pub const fn sql(version: u32, sql: &'static str) -> Self {
        Self::Sql { version, sql }
    }

    /// A migration that runs Rust code inside the migration transaction.
    pub const fn function(version: u32, apply: MigrationFn) -> Self {
        Self::Function { version, apply }
    }

    pub const fn version(&self) -> u32 {
        match self {
            Self::Sql { version, .. } | Self::Function { version, .. } => *version,
        }
    }
}

#[derive(Debug)]
pub enum DbError {
    Sqlite(rusqlite::Error),
    /// SQLite did not enter WAL mode as the existing stores require.
    NotWal(String),
    /// Migration list is empty-named, has version 0, or is not strictly
    /// increasing.
    InvalidMigrations(String),
    /// The file records a version that is not in the supplied list.
    UnknownVersion {
        domain: String,
        found: u32,
    },
    /// The file was written by newer code than this migration list supports.
    SchemaTooNew {
        domain: String,
        found: u32,
        supported: u32,
    },
    /// The connection mutex was poisoned by a panic.
    Poisoned,
    /// A value could not be turned into the JSON its column holds.
    Json(serde_json::Error),
    /// The caller's own reason to give up and roll back.
    Rejected(String),
}

impl fmt::Display for DbError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(error) => write!(formatter, "sqlite error: {error}"),
            Self::NotWal(mode) => write!(formatter, "SQLite did not enter WAL mode (got {mode})"),
            Self::InvalidMigrations(reason) => write!(formatter, "invalid migrations: {reason}"),
            Self::UnknownVersion { domain, found } => {
                write!(
                    formatter,
                    "domain {domain} is at unknown schema version {found}"
                )
            }
            Self::SchemaTooNew {
                domain,
                found,
                supported,
            } => write!(
                formatter,
                "domain {domain} schema version {found} is newer than supported {supported}"
            ),
            Self::Poisoned => formatter.write_str("database connection lock is poisoned"),
            Self::Json(error) => write!(formatter, "json error: {error}"),
            Self::Rejected(reason) => formatter.write_str(reason),
        }
    }
}

impl std::error::Error for DbError {}

impl From<rusqlite::Error> for DbError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<serde_json::Error> for DbError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

pub type DbResult<T> = Result<T, DbError>;

/// Adds the columns that a table from an older version lacks; each entry is a
/// name and its definition.
pub fn ensure_columns(conn: &Connection, table: &str, columns: &[(&str, &str)]) -> DbResult<()> {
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

const VERSION_TABLE: &str = "\
CREATE TABLE IF NOT EXISTS schema_version (
    domain TEXT PRIMARY KEY NOT NULL CHECK (length(domain) > 0),
    version INTEGER NOT NULL CHECK (version >= 0)
) WITHOUT ROWID;";

/// One SQLite database shared by several schema domains.
pub struct Db {
    conn: Mutex<Connection>,
}

impl Db {
    /// Opens or creates a database with [`DbOptions::default`].
    pub fn open(path: impl AsRef<Path>) -> Result<Self, DbError> {
        Self::open_with(path, DbOptions::default())
    }

    /// Opens or creates a database and applies its pragmas.
    pub fn open_with(path: impl AsRef<Path>, options: DbOptions) -> Result<Self, DbError> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(options.busy_timeout)?;
        let mode = enter_wal(&conn, options.busy_timeout)?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(DbError::NotWal(mode));
        }
        conn.execute_batch("PRAGMA synchronous=NORMAL;")?;
        if options.foreign_keys {
            conn.execute_batch("PRAGMA foreign_keys=ON;")?;
        } else {
            conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
        }
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// The connection itself, for a store that runs several statements. The
    /// guard must not be held across an await.
    pub fn lock(&self) -> Result<MutexGuard<'_, Connection>, DbError> {
        self.conn.lock().map_err(|_| DbError::Poisoned)
    }

    /// Runs `f` with the connection locked (reads and simple writes).
    pub fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T, DbError>) -> Result<T, DbError> {
        let conn = self.lock()?;
        f(&conn)
    }

    /// Runs `f` in a `BEGIN IMMEDIATE` transaction and commits when it
    /// returns `Ok`; any error rolls the whole transaction back.
    pub fn immediate<T>(
        &self,
        f: impl FnOnce(&Transaction<'_>) -> Result<T, DbError>,
    ) -> Result<T, DbError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = f(&tx)?;
        tx.commit()?;
        Ok(value)
    }

    /// Current version recorded for `domain`, or 0 when the domain has not
    /// been migrated yet.
    pub fn version(&self, domain: &str) -> Result<u32, DbError> {
        self.read(|conn| {
            let exists: i64 = conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='schema_version'",
                [],
                |row| row.get(0),
            )?;
            if exists == 0 {
                return Ok(0);
            }
            let found: Option<i64> = conn
                .query_row(
                    "SELECT version FROM schema_version WHERE domain = ?1",
                    params![domain],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(found.map_or(0, stored_version))
        })
    }

    /// Applies every missing migration of `domain` in one `BEGIN IMMEDIATE`
    /// transaction and returns the resulting version.
    ///
    /// The list must have strictly increasing versions greater than zero.
    /// A file newer than the list is refused with [`DbError::SchemaTooNew`],
    /// and a recorded version missing from the list with
    /// [`DbError::UnknownVersion`]. A failed migration leaves neither tables
    /// nor the version row changed.
    pub fn migrate(&self, domain: &str, migrations: &[Migration]) -> Result<u32, DbError> {
        validate_migrations(domain, migrations)?;
        let supported = migrations.last().map_or(0, Migration::version);
        self.immediate(|tx| {
            tx.execute_batch(VERSION_TABLE)?;
            let current: Option<i64> = tx
                .query_row(
                    "SELECT version FROM schema_version WHERE domain = ?1",
                    params![domain],
                    |row| row.get(0),
                )
                .optional()?;
            let current = current.map_or(0, stored_version);
            if current > supported {
                return Err(DbError::SchemaTooNew {
                    domain: domain.to_owned(),
                    found: current,
                    supported,
                });
            }
            if current > 0 && !migrations.iter().any(|m| m.version() == current) {
                return Err(DbError::UnknownVersion {
                    domain: domain.to_owned(),
                    found: current,
                });
            }
            for migration in migrations
                .iter()
                .filter(|migration| migration.version() > current)
            {
                match migration {
                    Migration::Sql { sql, .. } => tx.execute_batch(sql)?,
                    Migration::Function { apply, .. } => apply(tx)?,
                }
            }
            if supported != current {
                tx.execute(
                    "INSERT INTO schema_version (domain, version) VALUES (?1, ?2) \
                     ON CONFLICT(domain) DO UPDATE SET version = excluded.version",
                    params![domain, i64::from(supported)],
                )?;
            }
            Ok(supported)
        })
    }
}

/// SQLite does not wait out `busy_timeout` when a new file changes to WAL
/// while another process does the same; it reports the file busy at once.
fn enter_wal(conn: &Connection, patience: Duration) -> Result<String, DbError> {
    let deadline = Instant::now() + patience;
    loop {
        match conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0)) {
            Err(rusqlite::Error::SqliteFailure(cause, _))
                if cause.code == ErrorCode::DatabaseBusy && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            mode => return Ok(mode?),
        }
    }
}

fn stored_version(value: i64) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

fn validate_migrations(domain: &str, migrations: &[Migration]) -> Result<(), DbError> {
    if domain.trim().is_empty() {
        return Err(DbError::InvalidMigrations(
            "domain must not be empty".to_string(),
        ));
    }
    let mut previous = 0u32;
    for migration in migrations {
        let version = migration.version();
        if version == 0 || version <= previous {
            return Err(DbError::InvalidMigrations(format!(
                "domain {domain}: versions must be positive and strictly increasing"
            )));
        }
        previous = version;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn db_is_send_and_sync() {
        assert_send_sync::<Db>();
    }

    #[test]
    fn migrations_accept_sql_and_functions() {
        let sql = Migration::sql(1, "CREATE TABLE t (id INTEGER);");
        assert_eq!(sql.version(), 1);
        let function = Migration::function(2, |tx| {
            tx.execute_batch("CREATE TABLE u (id INTEGER);")?;
            Ok(())
        });
        assert_eq!(function.version(), 2);
    }
}
