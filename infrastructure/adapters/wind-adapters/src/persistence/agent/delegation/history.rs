use crate::persistence::rows::{corrupt, Result};
use wind_kernel::{TaskAttemptId, TaskId};
use wind_platform::database::{ReadConn, StorageError, WriteTx};

// ---------------------------------------------------------------------------
// task_attempt_history — append-only
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptHistoryRow {
    pub task_id: TaskId,
    pub generation: u64,
    pub attempt_id: TaskAttemptId,
    pub from_state: String,
    pub to_state: String,
    /// Why the attempt moved, when the state pair does not say it.
    ///
    /// `None` means "no reason recorded" and ONLY that — a row written before
    /// migration 0013, or a row whose closure is fully explained by
    /// `from_state`/`to_state`. It is never a reason named "unknown", and
    /// `COALESCE(reason, 'unknown')` is a lie: it invents a cause the row does
    /// not have and makes the column unfalsifiable. The only value any writer
    /// sets today is [`INTERRUPTED_BY_RESTART`](super::INTERRUPTED_BY_RESTART),
    /// because the restart is the one closure that is not a transition anybody
    /// made.
    pub reason: Option<String>,
    pub recorded_at_ms: u64,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct TaskAttemptHistoryRepository;

impl TaskAttemptHistoryRepository {
    /// `false` when `(task_id, generation)` is already recorded: a replayed
    /// write is a no-op, not a duplicate row (0011:222-227).
    pub fn append(
        &self,
        tx: &WriteTx<'_>,
        row: &AttemptHistoryRow,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "INSERT OR IGNORE INTO task_attempt_history(task_id, generation, attempt_id,
                                                            from_state, to_state, reason,
                                                            recorded_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                rusqlite::params![
                    row.task_id.as_str(),
                    row.generation as i64,
                    row.attempt_id.as_str(),
                    row.from_state,
                    row.to_state,
                    row.reason,
                    row.recorded_at_ms as i64
                ],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }

    pub fn history_for(
        &self,
        conn: &ReadConn<'_>,
        task_id: &TaskId,
    ) -> Result<Vec<AttemptHistoryRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT task_id, generation, attempt_id, from_state, to_state, reason,
                        recorded_at_ms
                 FROM task_attempt_history WHERE task_id = ?1 ORDER BY generation",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![task_id.as_str()], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, i64>(6)?,
                ))
            })
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            let (task_id, generation, attempt_id, from_state, to_state, reason, recorded_at_ms) =
                row.map_err(StorageError::from)?;
            out.push(AttemptHistoryRow {
                task_id: TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?,
                generation: generation as u64,
                attempt_id: TaskAttemptId::new(attempt_id)
                    .map_err(|e| corrupt("attempt_id", e.to_string()))?,
                from_state,
                to_state,
                reason,
                recorded_at_ms: recorded_at_ms.max(0) as u64,
            });
        }
        Ok(out)
    }
}
