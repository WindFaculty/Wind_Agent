//! SQLite rows for the Edit-stage state (desktop/12-film-davinci).
//!
//! Same split as the rest of `film`: this module only reads and writes rows.
//! `FilmStudio` owns transaction boundaries and projections, and the Resolve
//! lane runner never touches SQL.

use wind_kernel::Timestamp;
use wind_platform::database::{ReadConn, StorageError, WriteTx};

/// One submitted edit job and what its lane produced.
#[derive(Debug, Clone, PartialEq)]
pub struct EditJobRow {
    pub job_id: String,
    pub film_id: String,
    pub lane: String,
    pub state: String,
    pub timeline_json: String,
    pub output_location: Option<String>,
    pub message: Option<String>,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TransitionRow {
    pub transition_id: String,
    pub film_id: String,
    pub label: String,
    pub at_sec: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleRow {
    pub track_id: String,
    pub film_id: String,
    pub language: String,
    pub lines: u32,
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditColorRow {
    pub film_id: String,
    pub status: String,
    pub updated_at: Timestamp,
}

const JOB_COLUMNS: &str = "job_id, film_id, lane, state, timeline_json, output_location, message, \
                           created_at";

#[derive(Debug, Default, Clone, Copy)]
pub struct EditRepository;

impl EditRepository {
    pub fn insert_job(&self, tx: &WriteTx<'_>, row: &EditJobRow) -> Result<(), StorageError> {
        tx.raw()
            .execute(
                "INSERT INTO film_edit_jobs(job_id, film_id, lane, state, timeline_json,
                                            output_location, message, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                rusqlite::params![
                    row.job_id,
                    row.film_id,
                    row.lane,
                    row.state,
                    row.timeline_json,
                    row.output_location,
                    row.message,
                    row.created_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    /// Every job of one film, oldest first. `rowid` breaks a `created_at` tie
    /// so "the latest job" is insertion order even under a frozen test clock.
    pub fn list_jobs(
        &self,
        conn: &ReadConn<'_>,
        film_id: &str,
    ) -> Result<Vec<EditJobRow>, StorageError> {
        let mut statement = conn
            .raw()
            .prepare(&format!(
                "SELECT {JOB_COLUMNS} FROM film_edit_jobs WHERE film_id = ?1
                 ORDER BY created_at, rowid"
            ))
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![film_id], map_job_row)
            .map_err(StorageError::from)?;
        collect(rows)
    }

    pub fn list_transitions(
        &self,
        conn: &ReadConn<'_>,
        film_id: &str,
    ) -> Result<Vec<TransitionRow>, StorageError> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT transition_id, film_id, label, at_sec FROM film_edit_transitions
                 WHERE film_id = ?1 ORDER BY at_sec, transition_id",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![film_id], |row| {
                Ok(TransitionRow {
                    transition_id: row.get(0)?,
                    film_id: row.get(1)?,
                    label: row.get(2)?,
                    at_sec: row.get(3)?,
                })
            })
            .map_err(StorageError::from)?;
        collect(rows)
    }

    pub fn list_subtitles(
        &self,
        conn: &ReadConn<'_>,
        film_id: &str,
    ) -> Result<Vec<SubtitleRow>, StorageError> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT track_id, film_id, language, lines, done FROM film_edit_subtitles
                 WHERE film_id = ?1 ORDER BY track_id",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![film_id], |row| {
                Ok(SubtitleRow {
                    track_id: row.get(0)?,
                    film_id: row.get(1)?,
                    language: row.get(2)?,
                    lines: row.get::<_, i64>(3)? as u32,
                    done: row.get::<_, i64>(4)? != 0,
                })
            })
            .map_err(StorageError::from)?;
        collect(rows)
    }

    /// The color row, or `None`; the caller defaults to `not_started`.
    pub fn get_color(
        &self,
        conn: &ReadConn<'_>,
        film_id: &str,
    ) -> Result<Option<EditColorRow>, StorageError> {
        use rusqlite::OptionalExtension;
        conn.raw()
            .query_row(
                "SELECT film_id, status, updated_at FROM film_edit_color WHERE film_id = ?1",
                rusqlite::params![film_id],
                |row| {
                    Ok(EditColorRow {
                        film_id: row.get(0)?,
                        status: row.get(1)?,
                        updated_at: parse_timestamp(row.get(2)?)?,
                    })
                },
            )
            .optional()
            .map_err(StorageError::from)
    }
}

fn map_job_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<EditJobRow> {
    Ok(EditJobRow {
        job_id: row.get(0)?,
        film_id: row.get(1)?,
        lane: row.get(2)?,
        state: row.get(3)?,
        timeline_json: row.get(4)?,
        output_location: row.get(5)?,
        message: row.get(6)?,
        created_at: parse_timestamp(row.get(7)?)?,
    })
}

fn collect<T>(
    rows: rusqlite::MappedRows<'_, impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>>,
) -> Result<Vec<T>, StorageError> {
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(StorageError::from)?);
    }
    Ok(out)
}

fn parse_timestamp(value: String) -> rusqlite::Result<Timestamp> {
    Timestamp::parse(&value).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}
