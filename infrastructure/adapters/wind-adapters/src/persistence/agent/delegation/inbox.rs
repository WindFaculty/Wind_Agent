use super::results::{WorkerResultRepository, WorkerResultRow};
use super::{Fence, FenceLoss};
use crate::persistence::agent::task::TaskRepository;
use crate::persistence::rows::{corrupt, Result};
use rusqlite::OptionalExtension;
use std::sync::Arc;
use wind_agent::scheduler::driver::{InboxError, InboxEvent, TaskEventInbox};
use wind_agent::{TaskState, WorkerResult};
use wind_kernel::{SessionId, TaskId, Timestamp};
use wind_platform::database::{ReadConn, Storage, StorageError, WriteTx};

// ---------------------------------------------------------------------------
// task_event_inbox — the lost-wakeup guard
// ---------------------------------------------------------------------------

/// Epoch carried by a result row. A fresh scheduler always reports at least 1
/// (`DelegationWriter::scheduler_epoch` is `1 + MAX(generation)`), so the
/// unknown epoch refuses against every real one.
const UNKNOWN_EPOCH: u64 = 0;

/// The two kinds the driver loop has an `InboxEvent` variant for. A row with any
/// other kind is not delivered by [`TaskEventInboxRepository::backlog`] and
/// therefore never consumed either: an unreadable row is an operator's problem,
/// not something to delete on a guess.
pub const WORKER_RESULT_KIND: &str = "worker_result";
pub const WORKER_HEARTBEAT_KIND: &str = "worker_heartbeat";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxEventRow {
    pub seq: i64,
    pub task_id: TaskId,
    pub generation: u64,
    /// Incarnation that wrote the row. `None` for a row written before 0012, and
    /// read as [`UNKNOWN_EPOCH`] by the driver.
    pub epoch: Option<u64>,
    pub kind: String,
    pub payload: String,
    pub received_at_ms: u64,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct TaskEventInboxRepository;

// ---------------------------------------------------------------------------
// The restart-side read
// ---------------------------------------------------------------------------

/// One durable task row, as a restarted process can see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurableTaskRow {
    pub task_id: TaskId,
    pub goal: String,
    /// The `role` the newest assignment of this task was issued under. `None`
    /// for a task that has never been dispatched.
    pub role: Option<String>,
    pub state: String,
    pub results: Vec<WorkerResultRow>,
}

/// One `task_assignments` row: which task, the lease state it ended in, and the
/// generation it was issued at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurableAssignmentRow {
    pub task_id: TaskId,
    pub assignment_id: String,
    pub role: String,
    pub generation: u64,
    pub state: String,
}

/// The whole delegation branch as a restarted process reads it: every task with
/// its results, every assignment with the lease state it ended in, and the count
/// of attempts still open.
///
/// The `tasks` table is a lifecycle table, not a graph table, so these reads are
/// session-scoped where the graph does not need to be and global only where the
/// question itself is global (open attempts). That is the same trade
/// `SqliteTaskGraphStore::all_task_states` states.
#[derive(Debug, Default, Clone, Copy)]
pub struct DelegationSnapshot;

impl DelegationSnapshot {
    /// Every task of one session with its results, task id order.
    pub fn results_for_session(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
    ) -> Result<Vec<DurableTaskRow>> {
        let mut tasks = Vec::new();
        {
            let mut statement = conn
                .raw()
                .prepare(
                    "SELECT t.task_id, s.goal, t.state
                     FROM tasks t
                     JOIN task_specs s ON s.task_id = t.task_id
                     WHERE t.session_id = ?1
                     ORDER BY t.task_id",
                )
                .map_err(StorageError::from)?;
            let rows = statement
                .query_map(rusqlite::params![session.as_str()], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })
                .map_err(StorageError::from)?;
            for row in rows {
                let (task_id, goal, state) = row.map_err(StorageError::from)?;
                tasks.push(DurableTaskRow {
                    task_id: TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?,
                    goal,
                    role: None,
                    state,
                    results: Vec::new(),
                });
            }
        }
        for task in tasks.iter_mut() {
            task.role = self.newest_role(conn, &task.task_id)?;
            task.results = WorkerResultRepository.list_for_task(conn, &task.task_id)?;
        }
        Ok(tasks)
    }

    /// Every assignment of one session, with the lease state it ended in.
    pub fn assignments_for_session(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
    ) -> Result<Vec<DurableAssignmentRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT a.task_id, a.assignment_id, a.role, a.generation, a.state
                 FROM task_assignments a
                 JOIN tasks t ON t.task_id = a.task_id
                 WHERE t.session_id = ?1
                 ORDER BY a.task_id, a.generation",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![session.as_str()], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            let (task_id, assignment_id, role, generation, state) =
                row.map_err(StorageError::from)?;
            out.push(DurableAssignmentRow {
                task_id: TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?,
                assignment_id,
                role,
                generation: generation.max(0) as u64,
                state,
            });
        }
        Ok(out)
    }

    /// `task_specs.parent_task_id` for every child task of one session.
    ///
    /// `results_for_session` reads the goal from the same joined row but not the
    /// parent edge: a task tree needs the edge, and re-reading the whole spec
    /// row per task to obtain one id would be the wrong shape. A root task (no
    /// parent, or a parent outside this session) is simply absent.
    pub fn parents_for_session(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
    ) -> Result<std::collections::BTreeMap<TaskId, TaskId>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT s.task_id, s.parent_task_id
                 FROM task_specs s
                 JOIN tasks t ON t.task_id = s.task_id
                 WHERE t.session_id = ?1 AND s.parent_task_id IS NOT NULL",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![session.as_str()], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(StorageError::from)?;
        let mut out = std::collections::BTreeMap::new();
        for row in rows {
            let (task, parent) = row.map_err(StorageError::from)?;
            out.insert(
                TaskId::new(task).map_err(|e| corrupt("task_id", e.to_string()))?,
                TaskId::new(parent).map_err(|e| corrupt("task_id", e.to_string()))?,
            );
        }
        Ok(out)
    }

    /// Attempts still in an open state. Zero means every dispatched turn landed
    /// a terminal record; non-zero after a hard stop is exactly what startup
    /// recovery classifies as `INTERRUPTED` rather than replaying.
    pub fn open_attempts(&self, conn: &ReadConn<'_>) -> Result<i64> {
        conn.raw()
            .query_row(
                "SELECT COUNT(*) FROM task_attempts
                 WHERE state IN ('CREATED', 'DISPATCHED', 'RUNNING')",
                [],
                |row| row.get(0),
            )
            .map_err(StorageError::from)
    }

    fn newest_role(&self, conn: &ReadConn<'_>, task_id: &TaskId) -> Result<Option<String>> {
        conn.raw()
            .query_row(
                "SELECT role FROM task_assignments
                 WHERE task_id = ?1 ORDER BY generation DESC LIMIT 1",
                rusqlite::params![task_id.as_str()],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(StorageError::from)
    }
}

impl TaskEventInboxRepository {
    /// Append an early worker result. `false` when the same
    /// `(task_id, generation, kind)` is already there — first write wins, which
    /// is the fencing rule (0011:192-196).
    ///
    /// `epoch` is the incarnation the writer ran under and is the only token that
    /// can refuse a pre-restart zombie, so it is stored rather than derived
    /// (migration 0012).
    // Eight parameters, one over clippy's limit. They are the row, field by
    // field: grouping them into a struct would move the same eight fields into a
    // type whose only purpose is to be destructured here.
    #[allow(clippy::too_many_arguments)]
    pub fn append(
        &self,
        tx: &WriteTx<'_>,
        task_id: &TaskId,
        generation: u64,
        epoch: u64,
        kind: &str,
        payload: &str,
        received_at_ms: u64,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "INSERT OR IGNORE INTO task_event_inbox(task_id, generation, kind, payload,
                                                         received_at_ms, scheduler_epoch)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    task_id.as_str(),
                    generation as i64,
                    kind,
                    payload,
                    received_at_ms as i64,
                    epoch as i64
                ],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }

    /// The driver's drain: the WHOLE unconsumed backlog in `seq` order, not one
    /// task's. The query is migration 0012's documented walk verbatim, so it is
    /// an ordered index scan with no sort.
    ///
    /// This is the only inbox read production has. There is deliberately no
    /// per-task variant: the driver has no way to name one task's backlog, and a
    /// `pub` per-task query on a re-exported type is API surface waiting for a
    /// caller that would be reading the wrong set. The released index
    /// `task_event_inbox_unconsumed_idx` (0011:213-215) therefore has no
    /// production query behind it; it is not dropped, because 0011 is released
    /// (ADR-012), and a repair tool that does know its task id can still use it.
    pub fn backlog(&self, conn: &ReadConn<'_>, batch: u32) -> Result<Vec<InboxEventRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT seq, task_id, generation, kind, payload, received_at_ms, scheduler_epoch
                 FROM task_event_inbox
                 WHERE consumed_at_ms IS NULL
                   AND kind IN ('worker_result', 'worker_heartbeat')
                 ORDER BY seq
                 LIMIT :batch",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::named_params! {":batch": batch}, map_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    /// Stamp one row consumed. `false` when it was already consumed, which the
    /// caller reads as "someone else got there first", not as an error.
    pub fn consume(&self, tx: &WriteTx<'_>, seq: i64, consumed_at_ms: u64) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "UPDATE task_event_inbox SET consumed_at_ms = ?2
                 WHERE seq = ?1 AND consumed_at_ms IS NULL",
                rusqlite::params![seq, consumed_at_ms as i64],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }

    /// Apply one inbox event and consume it, in the caller's transaction.
    ///
    /// The ordering is the whole point: the task advance is attempted FIRST and
    /// the event is only stamped consumed when it landed. A crash before commit
    /// replays the batch; a crash after commit has already applied it. Neither
    /// "consumed without applying" nor "applied without consuming" is reachable.
    ///
    /// RETAINED FOR OTHER CALLERS — this is NOT a pending wiring job.
    /// `SqliteInbox` does not call it and must not: the driver's decision is
    /// in-memory, so a driver route through here would make `tasks.state` a
    /// third source of truth for the same fact. See the type-level note on
    /// [`SqliteInbox`] for the full argument. A caller that already knows both
    /// states in SQL — a repair tool, a fixture, a store that owns the
    /// transition — is exactly the caller this is for.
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

fn map_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<InboxEventRow>> {
    let task_id: String = row.get(1)?;
    let generation: i64 = row.get(2)?;
    let epoch: Option<i64> = row.get(6)?;
    let received_at_ms: i64 = row.get(5)?;
    Ok((|| {
        Ok(InboxEventRow {
            seq: row.get(0)?,
            task_id: TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?,
            generation: generation.max(0) as u64,
            epoch: epoch.map(|value| value.max(0) as u64),
            kind: row.get(3)?,
            payload: row.get(4)?,
            received_at_ms: received_at_ms.max(0) as u64,
        })
    })())
}

// ---------------------------------------------------------------------------
// The driver's durable inbox
// ---------------------------------------------------------------------------

/// [`TaskEventInbox`] over `task_event_inbox`.
///
/// A projection and nothing else: `worker_result` becomes
/// `InboxEvent::WorkerResult`, `worker_heartbeat` becomes
/// `InboxEvent::Heartbeat`, and the row's `scheduler_epoch` is the incarnation
/// token the driver refuses stale results with.
///
/// # Why the apply is NOT made transactional
///
/// `Driver::apply_inbox` reads a batch, decides, and only then stamps it
/// consumed. A crash in that window leaves the row pending, so the ROW is
/// **at-least-once**. That used to be written up here as a gap the adapter
/// should close with `consume_with_advance`, and it should not be.
///
/// The failure direction is the opposite of what that framing assumed. What
/// `apply_event` calls is `Scheduler::complete_from`, which is pure in-memory —
/// receipts, the `LeaseTable`, the DAG, the worker pool, zero SQL. So the
/// **decision is at-most-once and not durable at all**: a crash before the
/// consume loses the advance, and nothing in the database ever recorded that it
/// happened. Routing the apply through `consume_with_advance` would not make
/// that decision durable — it would write an in-memory scheduler verdict into
/// `tasks.state`, a THIRD source of truth beside the durable state machine and
/// the `LeaseTable`, to protect a property nothing depends on.
///
/// And the answer is not at risk. The inbox carries LIVENESS, not the answer:
/// `buffer_early_result` only runs after `record_result` has already stored the
/// result (with `fenced = 1` if the CAS lost, because a zombie is evidence). A
/// redelivered row therefore re-runs a decision that has no answer to lose, and
/// the generation CAS fences it. The cost when the process stops between apply
/// and consume is DUPLICATED WORK, never a lost answer — which is the cheap
/// direction.
///
/// So [`TaskEventInboxRepository::consume_with_advance`] is retained because
/// other callers use it, not as a pending task. Do not "finish" it by wiring it
/// into the driver.
pub struct SqliteInbox {
    storage: Arc<Storage>,
}

impl SqliteInbox {
    pub fn new(storage: Arc<Storage>) -> Self {
        Self { storage }
    }
}

impl TaskEventInbox for SqliteInbox {
    fn unconsumed(&mut self, batch: u32) -> std::result::Result<Vec<InboxEvent>, InboxError> {
        let rows = self
            .storage
            .read(move |conn| TaskEventInboxRepository.backlog(conn, batch))
            .map_err(|error| InboxError::new(error.to_string()))?;
        rows.into_iter().map(project).collect()
    }

    fn consume(&mut self, seq: i64, now_ms: u64) -> std::result::Result<bool, InboxError> {
        self.storage
            .commit(move |tx| TaskEventInboxRepository.consume(tx, seq, now_ms))
            .map_err(|error| InboxError::new(error.to_string()))
    }
}

/// One durable row as the driver's vocabulary. A row whose `epoch` is NULL reads
/// as [`UNKNOWN_EPOCH`], which the driver refuses against every real
/// incarnation; a `worker_result` whose payload cannot be decoded is an error,
/// not a fabricated result, so the row stays pending for an operator instead of
/// being consumed and lost.
fn project(row: InboxEventRow) -> std::result::Result<InboxEvent, InboxError> {
    let epoch = row.epoch.unwrap_or(UNKNOWN_EPOCH);
    match row.kind.as_str() {
        WORKER_RESULT_KIND => {
            let result: WorkerResult = serde_json::from_str(&row.payload).map_err(|error| {
                InboxError::new(format!(
                    "task_event_inbox row {} carries an unreadable worker_result: {error}",
                    row.seq
                ))
            })?;
            Ok(InboxEvent::WorkerResult {
                seq: row.seq,
                epoch,
                result,
                received_at_ms: row.received_at_ms,
            })
        }
        WORKER_HEARTBEAT_KIND => {
            let generation = row.generation;
            let payload: serde_json::Value =
                serde_json::from_str(&row.payload).unwrap_or(serde_json::Value::Null);
            let observed = payload
                .get("observed_at_ms")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(row.received_at_ms);
            Ok(InboxEvent::Heartbeat {
                seq: row.seq,
                epoch,
                task_id: row.task_id,
                generation,
                received_at_ms: observed,
            })
        }
        other => Err(InboxError::new(format!(
            "task_event_inbox row {} has kind {other:?}, which the driver has no variant for",
            row.seq
        ))),
    }
}
