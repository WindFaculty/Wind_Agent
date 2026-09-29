use crate::persistence::rows::{corrupt, parse_timestamp, Result};
use rusqlite::OptionalExtension;
use wind_agent::AssignmentId;
use wind_kernel::{TaskId, Timestamp};
use wind_platform::database::{ReadConn, StorageError};

// ---------------------------------------------------------------------------
// Worker results (read side)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerResultRow {
    pub assignment_id: AssignmentId,
    pub task_id: TaskId,
    pub generation: u64,
    pub status: String,
    pub artifacts: String,
    pub evidence: String,
    /// The result was recorded but refused: stale epoch, stale generation or an
    /// unknown assignment. Kept, never dropped — a zombie is evidence.
    pub fenced: bool,
    pub created_at: Timestamp,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct WorkerResultRepository;

impl WorkerResultRepository {
    pub fn get(
        &self,
        conn: &ReadConn<'_>,
        assignment_id: &AssignmentId,
        generation: u64,
    ) -> Result<Option<WorkerResultRow>> {
        conn.raw()
            .query_row(
                "SELECT assignment_id, task_id, generation, status, artifacts, evidence,
                        fenced, created_at
                 FROM worker_results WHERE assignment_id = ?1 AND generation = ?2",
                rusqlite::params![assignment_id.as_str(), generation as i64],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, i64>(6)?,
                        row.get::<_, String>(7)?,
                    ))
                },
            )
            .optional()
            .map_err(StorageError::from)?
            .map(
                |(
                    assignment_id,
                    task_id,
                    generation,
                    status,
                    artifacts,
                    evidence,
                    fenced,
                    created_at,
                )| {
                    Ok(WorkerResultRow {
                        assignment_id: AssignmentId::new(assignment_id),
                        task_id: TaskId::new(task_id)
                            .map_err(|e| corrupt("task_id", e.to_string()))?,
                        generation: generation as u64,
                        status,
                        artifacts,
                        evidence,
                        fenced: fenced == 1,
                        created_at: parse_timestamp(created_at)?,
                    })
                },
            )
            .transpose()
    }

    /// Every result row for one task, in creation order.
    ///
    /// One read for a whole fan-out: "did every child land exactly one record"
    /// is a per-task question the operator asks of the whole graph, and a row per
    /// child is a round trip nobody should have to write. `UNIQUE(assignment_id,
    /// generation)` (0006) is what makes "exactly one" a schema fact rather than
    /// a claim — a retried flush cannot grow this list.
    pub fn list_for_task(
        &self,
        conn: &ReadConn<'_>,
        task_id: &TaskId,
    ) -> Result<Vec<WorkerResultRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT assignment_id, task_id, generation, status, artifacts, evidence,
                        fenced, created_at
                 FROM worker_results WHERE task_id = ?1
                 ORDER BY generation, assignment_id",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![task_id.as_str()], map_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }
}

fn map_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<WorkerResultRow>> {
    let assignment_id: String = row.get(0)?;
    let task_id: String = row.get(1)?;
    let generation: i64 = row.get(2)?;
    let status: String = row.get(3)?;
    let artifacts: String = row.get(4)?;
    let evidence: String = row.get(5)?;
    let fenced: i64 = row.get(6)?;
    let created_at: String = row.get(7)?;
    Ok((|| {
        Ok(WorkerResultRow {
            assignment_id: AssignmentId::new(assignment_id),
            task_id: TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?,
            generation: generation.max(0) as u64,
            status,
            artifacts,
            evidence,
            fenced: fenced == 1,
            created_at: parse_timestamp(created_at)?,
        })
    })())
}
