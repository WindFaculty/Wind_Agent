//! SQLite rows for the render queue and take log (desktop/11-film-unreal).
//!
//! A sibling of `repository.rs`, not an addition to it: that file is already
//! 872 LOC and this is the render-specific half of the film repository. The
//! methods are `impl FilmRepository` so callers keep one repository type; the
//! type has no fields, so the impl block is legal outside its defining module.

use rusqlite::OptionalExtension;
use wind_kernel::Timestamp;
use wind_platform::database::{ReadConn, StorageError, WriteTx};

use super::repository::FilmRepository;

#[derive(Debug, Clone, PartialEq)]
pub struct RenderJobRow {
    pub job_id: String,
    pub film_id: String,
    pub shot_id: String,
    pub state: String,
    pub progress_pct: u32,
    pub operation_id: Option<String>,
    pub error: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RenderTakeRow {
    pub take_id: String,
    pub film_id: String,
    pub shot_id: String,
    pub take_number: u32,
    pub ok: bool,
    pub note: Option<String>,
    pub artifact_id: Option<String>,
    pub created_at: Timestamp,
}

const RENDER_JOB_COLUMNS: &str = "job_id, film_id, shot_id, state, progress_pct, operation_id, \
                                  error, created_at, updated_at";
const RENDER_TAKE_COLUMNS: &str =
    "take_id, film_id, shot_id, take_number, ok, note, artifact_id, created_at";

impl FilmRepository {
    /* --------------------------------------------------------- render jobs -- */

    pub fn insert_render_job(
        &self,
        tx: &WriteTx<'_>,
        row: &RenderJobRow,
    ) -> Result<(), StorageError> {
        tx.raw()
            .execute(
                "INSERT INTO render_jobs(job_id, film_id, shot_id, state, progress_pct,
                                         operation_id, error, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                rusqlite::params![
                    row.job_id,
                    row.film_id,
                    row.shot_id,
                    row.state,
                    row.progress_pct as i64,
                    row.operation_id,
                    row.error,
                    row.created_at.to_rfc3339_utc(),
                    row.updated_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    /// Terminal transition of one job. Only state/progress/error are mutable;
    /// the enqueue identity never changes.
    pub fn finish_render_job(
        &self,
        tx: &WriteTx<'_>,
        job_id: &str,
        state: &str,
        progress_pct: u32,
        error: Option<&str>,
        updated_at: Timestamp,
    ) -> Result<usize, StorageError> {
        tx.raw()
            .execute(
                "UPDATE render_jobs
                 SET state = ?2, progress_pct = ?3, error = ?4, updated_at = ?5
                 WHERE job_id = ?1",
                rusqlite::params![
                    job_id,
                    state,
                    progress_pct as i64,
                    error,
                    updated_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)
    }

    pub fn get_render_job(
        &self,
        conn: &ReadConn<'_>,
        job_id: &str,
    ) -> Result<Option<RenderJobRow>, StorageError> {
        conn.raw()
            .query_row(
                &format!("SELECT {RENDER_JOB_COLUMNS} FROM render_jobs WHERE job_id = ?1"),
                rusqlite::params![job_id],
                map_render_job_row,
            )
            .optional()
            .map_err(StorageError::from)
    }

    pub fn list_render_jobs(
        &self,
        conn: &ReadConn<'_>,
        film_id: &str,
    ) -> Result<Vec<RenderJobRow>, StorageError> {
        let mut statement = conn
            .raw()
            .prepare(&format!(
                "SELECT {RENDER_JOB_COLUMNS} FROM render_jobs WHERE film_id = ?1
                 ORDER BY created_at, job_id"
            ))
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![film_id], map_render_job_row)
            .map_err(StorageError::from)?;
        collect(rows)
    }

    /* -------------------------------------------------------- render takes -- */

    pub fn insert_render_take(
        &self,
        tx: &WriteTx<'_>,
        row: &RenderTakeRow,
    ) -> Result<(), StorageError> {
        tx.raw()
            .execute(
                "INSERT INTO render_takes(take_id, film_id, shot_id, take_number, ok, note,
                                          artifact_id, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                rusqlite::params![
                    row.take_id,
                    row.film_id,
                    row.shot_id,
                    row.take_number as i64,
                    i64::from(row.ok),
                    row.note,
                    row.artifact_id,
                    row.created_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn list_render_takes(
        &self,
        conn: &ReadConn<'_>,
        film_id: &str,
    ) -> Result<Vec<RenderTakeRow>, StorageError> {
        let mut statement = conn
            .raw()
            .prepare(&format!(
                "SELECT {RENDER_TAKE_COLUMNS} FROM render_takes WHERE film_id = ?1
                 ORDER BY created_at, shot_id, take_number, take_id"
            ))
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![film_id], map_render_take_row)
            .map_err(StorageError::from)?;
        collect(rows)
    }

    /// The take number a new render will produce: highest recorded + 1.
    pub fn next_take_number(
        &self,
        conn: &ReadConn<'_>,
        film_id: &str,
        shot_id: &str,
    ) -> Result<u32, StorageError> {
        conn.raw()
            .query_row(
                "SELECT COALESCE(MAX(take_number), 0) + 1 FROM render_takes
                 WHERE film_id = ?1 AND shot_id = ?2",
                rusqlite::params![film_id, shot_id],
                |row| row.get::<_, i64>(0),
            )
            .map(|next| next as u32)
            .map_err(StorageError::from)
    }

    /* ---------------------------------------------------------- shot update -- */

    /// Bookkeeping after a successful render: take count, status and the real
    /// render location. `selected_take` is deliberately not set — selecting a
    /// take is a review decision, not a render side effect.
    pub fn update_shot_render(
        &self,
        tx: &WriteTx<'_>,
        shot_id: &str,
        take_count: u32,
        status: &str,
        render_url: Option<&str>,
        updated_at: Timestamp,
    ) -> Result<usize, StorageError> {
        tx.raw()
            .execute(
                "UPDATE shots
                 SET take_count = ?2, status = ?3, render_url = ?4, updated_at = ?5
                 WHERE shot_id = ?1",
                rusqlite::params![
                    shot_id,
                    take_count as i64,
                    status,
                    render_url,
                    updated_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)
    }
}

/* ------------------------------------------------------------------ mappers -- */

fn collect<T>(
    rows: rusqlite::MappedRows<'_, impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>>,
) -> Result<Vec<T>, StorageError> {
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(StorageError::from)?);
    }
    Ok(out)
}

fn map_render_job_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RenderJobRow> {
    Ok(RenderJobRow {
        job_id: row.get(0)?,
        film_id: row.get(1)?,
        shot_id: row.get(2)?,
        state: row.get(3)?,
        progress_pct: row.get::<_, i64>(4)? as u32,
        operation_id: row.get(5)?,
        error: row.get(6)?,
        created_at: parse_timestamp(row.get(7)?)?,
        updated_at: parse_timestamp(row.get(8)?)?,
    })
}

fn map_render_take_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RenderTakeRow> {
    Ok(RenderTakeRow {
        take_id: row.get(0)?,
        film_id: row.get(1)?,
        shot_id: row.get(2)?,
        take_number: row.get::<_, i64>(3)? as u32,
        ok: row.get::<_, i64>(4)? != 0,
        note: row.get(5)?,
        artifact_id: row.get(6)?,
        created_at: parse_timestamp(row.get(7)?)?,
    })
}

fn parse_timestamp(value: String) -> rusqlite::Result<Timestamp> {
    Timestamp::parse(&value).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })
}
