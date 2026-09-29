//! Tasks and task attempts.

use crate::persistence::rows::*;
use rusqlite::OptionalExtension;
use wind_agent::tasks::AttemptState;
use wind_agent::{TaskSpec, TaskState};
use wind_kernel::{SessionId, TaskAttemptId, TaskId, Timestamp, TurnId};
use wind_platform::database::{ReadConn, StorageError, WriteTx};
use wind_session::domain::rows::TaskRow;

/// States an attempt occupies before it reports anything terminal. A value
/// outside this set is already finished, which is what makes every
/// `task_attempts` writer a compare-and-set instead of a blind write.
pub(crate) const ATTEMPT_OPEN_STATES: &str = "'CREATED','DISPATCHED','RUNNING'";

/// SQL spelling of `TaskState::is_terminal`.
///
/// Used by `format!` so the five fenced writers in this module and
/// `delegation.rs` cannot drift apart on which states are final. The list is a
/// literal because it has to appear VERBATIM in a `WHERE` clause, and it is
/// checked against the `TaskState` vocabulary by
/// `terminal_state_list_matches_the_task_state_vocabulary`.
pub(crate) const TASK_TERMINAL_STATES: &str = "'COMPLETED','FAILED','CANCELLED'";

/// There is deliberately **no** `update_state(id, state)` on `TaskRepository`.
///
/// One existed: no `from` CAS, no `state NOT IN (...)`, zero callers. A
/// CAS-less state writer is the single shape that can resurrect a terminal task,
/// and adding a `from` plus the guard would make it byte-for-byte
/// [`TaskRepository::transition_state`], which already existed. If you need to
/// move a task, use `transition_state` (guarded, CAS on `from`) or
/// `DelegationWriter::advance_state` (guarded, CAS on generation **and** epoch).
#[cfg(test)]
mod terminal_state_list_tests {
    use super::TASK_TERMINAL_STATES;
    use wind_agent::TaskState;

    /// The SQL literal and the Rust vocabulary are two spellings of one fact, and
    /// a `TaskState` variant that is terminal in Rust but absent from the
    /// literal would silently resurrect every terminal task in the tree.
    #[test]
    fn terminal_state_list_matches_the_task_state_vocabulary() {
        let literal: std::collections::BTreeSet<String> = TASK_TERMINAL_STATES
            .split(',')
            .map(|value| value.trim().trim_matches('\'').to_string())
            .collect();
        let vocabulary: std::collections::BTreeSet<String> = TaskState::ALL
            .iter()
            .filter(|state| state.is_terminal())
            .map(|state| state.as_str().to_string())
            .collect();

        assert_eq!(
            literal, vocabulary,
            "TASK_TERMINAL_STATES drifted from TaskState::is_terminal; a terminal \
             state missing from the literal lets a fenced writer move a terminal \
             task"
        );
    }

    /// A guard is only worth having if it refuses. Prove the literal, pasted
    /// into the `WHERE` clause the five writers use, actually excludes every
    /// terminal state.
    #[test]
    fn the_guard_excludes_every_terminal_state_and_nothing_else() {
        let guard = format!("state NOT IN ({TASK_TERMINAL_STATES})");
        for state in TaskState::ALL {
            let rendered = format!("state = '{}'", state.as_str());
            let excluded = guard.contains(&format!("'{}'", state.as_str()));
            assert_eq!(
                excluded,
                state.is_terminal(),
                "{rendered} disagrees with the guard: excluded={excluded}"
            );
        }
    }
}

/// The `tasks` row a delegated [`TaskSpec`] needs.
///
/// SCOPE — read this before adding a second task creator. This exists for one
/// caller, the delegation writer, and for one reason: `task_specs.task_id`
/// references `tasks(task_id)` (0006:6) and *no production path writes
/// `tasks`* — the only `insert_task` caller in the tree is the test-only
/// `seed_turn_fixture`. It is not a general task-creation API and deliberately
/// does not become one: the turn path has no delegation lifecycle, so
/// `dispatch_at_ms` and the spec rows would be meaningless there, and a second
/// general-purpose creator is a second set of invariants to keep in step with
/// [`TaskRepository::insert`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegatedTaskRow {
    /// The specification this row exists for. `task_id`/`session_id` are the
    /// row's identity and `revision` seeds `tasks.revision` so the first read
    /// agrees with `task_specs.revision`.
    pub spec: TaskSpec,
    pub turn_id: Option<TurnId>,
    pub state: TaskState,
    /// `tasks.dispatch_at_ms` (0011:65). `None` is a first-class value, not
    /// "unset": the task is never auto-dispatched and the due sweep never sees
    /// it. That is the fail-closed direction.
    pub dispatch_at_ms: Option<u64>,
    /// Written to both `created_at` and `updated_at`.
    pub now: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskAttemptRow {
    pub attempt_id: TaskAttemptId,
    pub task_id: TaskId,
    pub attempt_number: u64,
    pub state: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// An attempt that was still open when the process stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterruptedAttemptRow {
    pub attempt_id: TaskAttemptId,
    pub task_id: TaskId,
    pub attempt_number: u64,
    /// The state it was left in. The *reason* it is being closed is
    /// [`super::delegation::INTERRUPTED_BY_RESTART`].
    pub from_state: String,
    /// Highest assignment generation ever issued for this attempt, i.e. the one
    /// it was working under when the process stopped. `0` for an attempt that
    /// was created but never assigned.
    pub generation: u64,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct TaskRepository;

impl TaskRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &TaskRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO tasks(task_id, session_id, turn_id, state, revision, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                rusqlite::params![
                    row.task_id.as_str(),
                    row.session_id.as_str(),
                    row.turn_id.as_ref().map(|id| id.as_str()),
                    row.state.as_str(),
                    row.revision as i64,
                    row.created_at.to_rfc3339_utc(),
                    row.updated_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, id: &TaskId) -> Result<Option<TaskRow>> {
        conn.raw()
            .query_row(
                "SELECT task_id, session_id, turn_id, state, revision, created_at, updated_at
                 FROM tasks WHERE task_id = ?1",
                rusqlite::params![id.as_str()],
                map_task_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn list_by_session(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
    ) -> Result<Vec<TaskRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT task_id, session_id, turn_id, state, revision, created_at, updated_at
                 FROM tasks WHERE session_id = ?1 ORDER BY created_at, task_id",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![session.as_str()], map_task_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn count_nonterminal(&self, conn: &ReadConn<'_>, session: &SessionId) -> Result<u64> {
        let count: i64 = conn
            .raw()
            .query_row(
                "SELECT COUNT(*) FROM tasks
                 WHERE session_id = ?1 AND state NOT IN ('COMPLETED','FAILED','CANCELLED')",
                rusqlite::params![session.as_str()],
                |row| row.get(0),
            )
            .map_err(StorageError::from)?;
        Ok(count as u64)
    }

    /// Step 2 of the insert-order contract (0011:28-37): the `tasks` row that
    /// `task_specs.task_id` (0006:6) cannot be inserted without.
    ///
    /// See [`DelegatedTaskRow`] for why this is not a general task-creation
    /// API. A `dispatch_at_ms` outside `i64` is written as NULL, which the due
    /// sweep never sees — the same fail-closed answer as "never dispatched".
    pub fn insert_delegated(&self, tx: &WriteTx<'_>, row: &DelegatedTaskRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO tasks(task_id, session_id, turn_id, state, revision,
                                   dispatch_at_ms, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
                rusqlite::params![
                    row.spec.task_id.as_str(),
                    row.spec.session_id.as_str(),
                    row.turn_id.as_ref().map(|id| id.as_str()),
                    row.state.as_str(),
                    row.spec.revision as i64,
                    row.dispatch_at_ms.and_then(|ms| i64::try_from(ms).ok()),
                    row.now.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    /// Compare-and-set a task's state.
    ///
    /// `false` means the row is no longer in `from`: a lost race, a writer
    /// acting on a stale read, or a terminal task. Per the house CAS idiom that
    /// is never an error and never a panic — the caller re-reads.
    ///
    /// The terminal guard lives in the SQL and not only in the Rust transition
    /// table: `state NOT IN (...)` makes a terminal task un-resumable for every
    /// writer of this table, including one that never consults
    /// `wind_agent::can_transition`. A `BEFORE UPDATE` trigger would extend the
    /// same guarantee to writers of other tables, but that is DDL and belongs in
    /// a new migration, not in an adapter.
    pub fn transition_state(
        &self,
        tx: &WriteTx<'_>,
        id: &TaskId,
        from: TaskState,
        to: TaskState,
        now: Timestamp,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                &format!(
                    "UPDATE tasks
                     SET state = ?2, revision = revision + 1, updated_at = ?3
                     WHERE task_id = ?1 AND state = ?4
                       AND state NOT IN ({TASK_TERMINAL_STATES})"
                ),
                rusqlite::params![
                    id.as_str(),
                    to.as_str(),
                    now.to_rfc3339_utc(),
                    from.as_str()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }

    /// Stamp (or clear) the scheduler's due clock.
    ///
    /// `false` when the task is terminal: a finished task is never scheduled
    /// again, and the same statement refuses to stamp one.
    pub fn set_dispatch_at(
        &self,
        tx: &WriteTx<'_>,
        id: &TaskId,
        dispatch_at_ms: Option<u64>,
        now: Timestamp,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                &format!(
                    "UPDATE tasks
                     SET dispatch_at_ms = ?2, updated_at = ?3
                     WHERE task_id = ?1 AND state NOT IN ({TASK_TERMINAL_STATES})"
                ),
                rusqlite::params![
                    id.as_str(),
                    dispatch_at_ms.and_then(|ms| i64::try_from(ms).ok()),
                    now.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }

    /// The `tasks` row a delegated spec lands in when the caller has no
    /// dispatch decision yet: `PENDING` with `dispatch_at_ms` NULL, the exact
    /// pair migration 0011:31 prescribes.
    pub fn pending_row(spec: &TaskSpec, now: Timestamp) -> DelegatedTaskRow {
        DelegatedTaskRow {
            spec: spec.clone(),
            turn_id: None,
            state: TaskState::Pending,
            dispatch_at_ms: None,
            now,
        }
    }
}

fn map_task_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<TaskRow>> {
    let task_id: String = row.get(0)?;
    let session_id: String = row.get(1)?;
    let turn_id: Option<String> = row.get(2)?;
    let state: String = row.get(3)?;
    let revision: i64 = row.get(4)?;
    let created_at: String = row.get(5)?;
    let updated_at: String = row.get(6)?;
    Ok((|| {
        Ok(TaskRow {
            task_id: TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?,
            session_id: SessionId::new(session_id)
                .map_err(|e| corrupt("session_id", e.to_string()))?,
            turn_id: turn_id
                .map(|value| TurnId::new(value).map_err(|e| corrupt("turn_id", e.to_string())))
                .transpose()?,
            state: state_parse(state, TaskState::parse, "task.state")?,
            revision: revision as u64,
            created_at: parse_timestamp(created_at)?,
            updated_at: parse_timestamp(updated_at)?,
        })
    })())
}

#[derive(Debug, Default, Clone, Copy)]
pub struct TaskAttemptRepository;

impl TaskAttemptRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &TaskAttemptRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO task_attempts(attempt_id, task_id, attempt_number, state, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    row.attempt_id.as_str(),
                    row.task_id.as_str(),
                    row.attempt_number as i64,
                    row.state,
                    row.created_at.to_rfc3339_utc(),
                    row.updated_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, id: &TaskAttemptId) -> Result<Option<TaskAttemptRow>> {
        conn.raw()
            .query_row(
                "SELECT attempt_id, task_id, attempt_number, state, created_at, updated_at
                 FROM task_attempts WHERE attempt_id = ?1",
                rusqlite::params![id.as_str()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                },
            )
            .optional()
            .map_err(StorageError::from)?
            .map(|(id, task, number, state, created, updated)| {
                Ok(TaskAttemptRow {
                    attempt_id: TaskAttemptId::new(id)
                        .map_err(|e| corrupt("attempt_id", e.to_string()))?,
                    task_id: TaskId::new(task).map_err(|e| corrupt("task_id", e.to_string()))?,
                    attempt_number: number as u64,
                    state,
                    created_at: parse_timestamp(created)?,
                    updated_at: parse_timestamp(updated)?,
                })
            })
            .transpose()
    }

    /// Commit one attempt terminally, and only from an open state.
    ///
    /// The `state IN (...)` predicate is the whole fencing story for
    /// `task_attempts`: a replayed or late write finds the row already finished
    /// and changes nothing, so `false` is the answer rather than a second copy
    /// of a terminal state.
    pub fn finish(
        &self,
        tx: &WriteTx<'_>,
        attempt_id: &TaskAttemptId,
        state: AttemptState,
        now: Timestamp,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                &format!(
                    "UPDATE task_attempts SET state = ?2, updated_at = ?3
                     WHERE attempt_id = ?1
                       AND state IN ({ATTEMPT_OPEN_STATES})"
                ),
                rusqlite::params![attempt_id.as_str(), state.as_str(), now.to_rfc3339_utc()],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }

    /// Attempts that never reported a terminal state.
    ///
    /// Airflow's `task_instance_history` rule: an attempt with no terminal state
    /// and no end time cannot be told apart from one that never ran, so recovery
    /// closes it as failed instead of leaving it open forever. That is why the
    /// predicate is a whitelist of open states and not a blacklist of terminal
    /// ones — a state this writer has never heard of is open by default.
    pub fn list_interrupted(&self, conn: &ReadConn<'_>) -> Result<Vec<InterruptedAttemptRow>> {
        let mut statement = conn
            .raw()
            .prepare(&format!(
                "SELECT t.attempt_id, t.task_id, t.attempt_number, t.state,
                        COALESCE((SELECT MAX(a.generation) FROM task_assignments a
                                  WHERE a.attempt_id = t.attempt_id), 0)
                 FROM task_attempts t
                 WHERE t.state IN ({ATTEMPT_OPEN_STATES})
                 ORDER BY t.task_id, t.attempt_number"
            ))
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            })
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            let (attempt_id, task_id, attempt_number, state, generation) =
                row.map_err(StorageError::from)?;
            out.push(InterruptedAttemptRow {
                attempt_id: TaskAttemptId::new(attempt_id)
                    .map_err(|e| corrupt("attempt_id", e.to_string()))?,
                task_id: TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?,
                attempt_number: attempt_number as u64,
                from_state: state,
                generation: generation as u64,
            });
        }
        Ok(out)
    }
}
