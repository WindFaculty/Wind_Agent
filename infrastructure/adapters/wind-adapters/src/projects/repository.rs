//! SQLite rows for the final-output catalog.
//!
//! The repository only reads and writes rows; it never commits and never
//! decides lifecycle. `OutputCatalog` owns the transaction boundaries, the
//! file policy and the JSON projections.

use rusqlite::OptionalExtension;
use wind_kernel::Timestamp;
use wind_platform::database::{ReadConn, StorageError, WriteTx};

#[derive(Debug, Clone, PartialEq)]
pub struct OutputRow {
    pub output_id: String,
    pub title: String,
    pub episode: Option<String>,
    /// Film project id, plain text: the films table does not exist yet
    /// (desktop/03-film-core), so there is nothing to reference.
    pub film_id: Option<String>,
    pub poster_path: Option<String>,
    /// The path the player resolves. `None` is "no render available".
    pub video_path: Option<String>,
    pub duration_sec: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub container: String,
    /// One of `READY`, `EXPORTING`, `FAILED` (stored uppercase).
    pub status: String,
    pub version: u32,
    pub size_bytes: Option<u64>,
    pub rendered_at: Timestamp,
    pub created_at: Timestamp,
    /// Absolute path of the delivered file. The export actions resolve this
    /// path and refuse anything outside the workspace root.
    pub output_location: String,
    pub metadata_json: String,
}

const OUTPUT_COLUMNS: &str = "output_id, title, episode, film_id, poster_path, video_path, \
                              duration_sec, width, height, fps, container, status, version, \
                              size_bytes, rendered_at, created_at, output_location, metadata_json";

#[derive(Debug, Default, Clone, Copy)]
pub struct OutputRepository;

impl OutputRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &OutputRow) -> Result<(), StorageError> {
        tx.raw()
            .execute(
                "INSERT INTO projects_outputs(output_id, title, episode, film_id, poster_path,
                                              video_path, duration_sec, width, height, fps,
                                              container, status, version, size_bytes, rendered_at,
                                              created_at, output_location, metadata_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                         ?17, ?18)",
                rusqlite::params![
                    row.output_id,
                    row.title,
                    row.episode,
                    row.film_id,
                    row.poster_path,
                    row.video_path,
                    row.duration_sec,
                    row.width as i64,
                    row.height as i64,
                    row.fps,
                    row.container,
                    row.status,
                    row.version as i64,
                    row.size_bytes.map(|value| value as i64),
                    row.rendered_at.to_rfc3339_utc(),
                    row.created_at.to_rfc3339_utc(),
                    row.output_location,
                    row.metadata_json,
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(
        &self,
        conn: &ReadConn<'_>,
        output_id: &str,
    ) -> Result<Option<OutputRow>, StorageError> {
        conn.raw()
            .query_row(
                &format!("SELECT {OUTPUT_COLUMNS} FROM projects_outputs WHERE output_id = ?1"),
                rusqlite::params![output_id],
                map_output_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    /// Every row, newest render first. Filtering and sorting are the catalog's
    /// job: the catalog is small, and the status filter is one predicate over
    /// an indexed column either way.
    pub fn list_all(&self, conn: &ReadConn<'_>) -> Result<Vec<OutputRow>, StorageError> {
        let mut statement = conn
            .raw()
            .prepare(&format!(
                "SELECT {OUTPUT_COLUMNS} FROM projects_outputs
                 ORDER BY rendered_at DESC, output_id"
            ))
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], map_output_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }
}

fn map_output_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<OutputRow, StorageError>> {
    let rendered: String = row.get(14)?;
    let created: String = row.get(15)?;
    let metadata: String = row.get(17)?;
    Ok((|| {
        Ok(OutputRow {
            output_id: row.get(0)?,
            title: row.get(1)?,
            episode: row.get(2)?,
            film_id: row.get(3)?,
            poster_path: row.get(4)?,
            video_path: row.get(5)?,
            duration_sec: row.get(6)?,
            width: row.get::<_, i64>(7)? as u32,
            height: row.get::<_, i64>(8)? as u32,
            fps: row.get(9)?,
            container: row.get(10)?,
            status: row.get(11)?,
            version: row.get::<_, i64>(12)? as u32,
            size_bytes: row.get::<_, Option<i64>>(13)?.map(|value| value as u64),
            rendered_at: parse_timestamp(rendered)?,
            created_at: parse_timestamp(created)?,
            output_location: row.get(16)?,
            metadata_json: metadata,
        })
    })())
}

fn parse_timestamp(value: String) -> Result<Timestamp, StorageError> {
    Timestamp::parse(&value).map_err(|error| StorageError::Corrupt(error.to_string()))
}
