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
}
