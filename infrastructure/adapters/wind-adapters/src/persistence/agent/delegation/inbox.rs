use crate::persistence::agent::task::TaskRepository;
use super::{Fence, FenceLoss};
use crate::persistence::rows::{corrupt, Result};
use rusqlite::OptionalExtension;
use wind_agent::TaskState;
use wind_kernel::{TaskId, Timestamp};
use wind_platform::database::{ReadConn, StorageError, WriteTx};

// ---------------------------------------------------------------------------
// task_event_inbox — the lost-wakeup guard
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxEventRow {
    pub seq: i64,
    pub task_id: TaskId,
    pub generation: u64,
    pub kind: String,
    pub payload: String,
    pub received_at_ms: u64,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct TaskEventInboxRepository;

impl TaskEventInboxRepository {
    /// Append an early worker result. `false` when the same
    /// `(task_id, generation, kind)` is already there — first write wins, which
    /// is the fencing rule (0011:192-196).
    pub fn append(
        &self,
        tx: &WriteTx<'_>,
        task_id: &TaskId,
        generation: u64,
        kind: &str,
        payload: &str,
        received_at_ms: u64,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "INSERT OR IGNORE INTO task_event_inbox(task_id, generation, kind, payload,
                                                         received_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![
                    task_id.as_str(),
                    generation as i64,
                    kind,
                    payload,
                    received_at_ms as i64
                ],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }

    /// The unconsumed backlog for one task. The query is copied verbatim from
    /// migration 0011:204-209 — an ordered walk of exactly the unconsumed rows,
    /// no sort and no scan of the consumed ones.
    pub fn unconsumed(
        &self,
        conn: &ReadConn<'_>,
        task_id: &TaskId,
        batch: u32,
    ) -> Result<Vec<InboxEventRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT seq, task_id, generation, kind, payload, received_at_ms
                 FROM task_event_inbox
                 WHERE task_id = :task_id
                   AND consumed_at_ms IS NULL
                 ORDER BY seq
                 LIMIT :batch",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(
                rusqlite::named_params! {":task_id": task_id.as_str(), ":batch": batch},
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, i64>(5)?,
                    ))
                },
            )
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, task_id, generation, kind, payload, received_at_ms) =
                row.map_err(StorageError::from)?;
            out.push(InboxEventRow {
                seq,
                task_id: TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?,
                generation: generation as u64,
                kind,
                payload,
                received_at_ms: received_at_ms.max(0) as u64,
            });
        }
        Ok(out)
    }

    /// Apply one inbox event and consume it, in the caller's transaction.
    ///
    /// The ordering is the whole point: the task advance is attempted FIRST and
    /// the event is only stamped consumed when it landed. A crash before commit
    /// replays the batch; a crash after commit has already applied it. Neither
    /// "consumed without applying" nor "applied without consuming" is reachable.
    pub fn consume_with_advance(
        &self,
        tx: &WriteTx<'_>,
        seq: i64,
        from: TaskState,
        to: TaskState,
        consumed_at_ms: u64,
        now: Timestamp,
    ) -> Result<Fence> {
        let task_id: Option<String> = tx
            .raw()
            .query_row(
                "SELECT task_id FROM task_event_inbox
                 WHERE seq = ?1 AND consumed_at_ms IS NULL",
                rusqlite::params![seq],
                |row| row.get(0),
            )
            .optional()
            .map_err(StorageError::from)?;
        let Some(task_id) = task_id else {
            // Already consumed: the replay of a batch that landed. Report the
            // loss rather than advancing a second time.
            return Ok(Fence::Refused(FenceLoss::LostRace));
        };
        let task_id = TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?;

        if !TaskRepository.transition_state(tx, &task_id, from, to, now)? {
            return Ok(Fence::Refused(FenceLoss::LostRace));
        }
        let consumed = tx
            .raw()
            .execute(
                "UPDATE task_event_inbox SET consumed_at_ms = ?2
                 WHERE seq = ?1 AND consumed_at_ms IS NULL",
                rusqlite::params![seq, consumed_at_ms as i64],
            )
            .map_err(StorageError::from)?;
        if consumed != 1 {
            return Ok(Fence::Refused(FenceLoss::LostRace));
        }
        Ok(Fence::Applied)
    }
}
