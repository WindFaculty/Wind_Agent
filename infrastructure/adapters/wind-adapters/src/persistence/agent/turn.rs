//! Turns and durable transcript messages.

use crate::persistence::rows::*;
use rusqlite::OptionalExtension;
use wind_agent::{TurnPhase, TurnState};
use wind_kernel::{SessionId, Timestamp, TurnId};
use wind_platform::database::{ReadConn, StorageError, WriteTx};
use wind_session::domain::rows::TurnRow;

#[derive(Debug, Default, Clone, Copy)]
pub struct TurnRepository;

/// Why `start_running_if_nonterminal` did or did not hand the turn over. The
/// caller must tell the two refusals apart: a terminal turn is finished and
/// nothing may write to it, while a leased turn is alive and owned by a
/// different runner that must be named (P01, migration 0017).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartOutcome {
    /// This runner now owns the turn and may run it.
    Started,
    /// The turn is terminal; a terminal state must never be resurrected.
    Terminal,
    /// Another runner holds the lease.
    Leased { owner: String },
}

impl TurnRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &TurnRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO turns(turn_id, session_id, ordinal, state, execution_phase,
                                   revision, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                rusqlite::params![
                    row.turn_id.as_str(),
                    row.session_id.as_str(),
                    row.ordinal as i64,
                    row.state.as_str(),
                    row.execution_phase.map(|phase| phase.as_str()),
                    row.revision as i64,
                    row.created_at.to_rfc3339_utc(),
                    row.updated_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, id: &TurnId) -> Result<Option<TurnRow>> {
        conn.raw()
            .query_row(&turn_select(), rusqlite::params![id.as_str()], map_turn_row)
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn list_by_session(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
    ) -> Result<Vec<TurnRow>> {
        let mut statement = conn
            .raw()
            .prepare(&format!(
                "{} WHERE session_id = ?1 ORDER BY ordinal",
                TURN_COLUMNS
            ))
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![session.as_str()], map_turn_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    /// Every non-terminal turn across all sessions (startup recovery).
    pub fn list_nonterminal(&self, conn: &ReadConn<'_>) -> Result<Vec<TurnRow>> {
        let mut statement = conn
            .raw()
            .prepare(&format!(
                "{} WHERE state IN ('CREATED','RUNNING') ORDER BY session_id, ordinal",
                TURN_COLUMNS
            ))
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![], map_turn_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn max_ordinal(&self, conn: &ReadConn<'_>, session: &SessionId) -> Result<u64> {
        let value: Option<i64> = conn
            .raw()
            .query_row(
                "SELECT MAX(ordinal) FROM turns WHERE session_id = ?1",
                rusqlite::params![session.as_str()],
                |row| row.get(0),
            )
            .map_err(StorageError::from)?;
        Ok(value.unwrap_or(0) as u64)
    }

    pub fn update_state_phase(
        &self,
        tx: &WriteTx<'_>,
        id: &TurnId,
        state: TurnState,
        phase: Option<TurnPhase>,
        updated_at: Timestamp,
    ) -> Result<()> {
        let changed = tx
            .raw()
            .execute(
                "UPDATE turns
                 SET state = ?2, execution_phase = ?3, revision = revision + 1, updated_at = ?4
                 WHERE turn_id = ?1",
                rusqlite::params![
                    id.as_str(),
                    state.as_str(),
                    phase.map(|phase| phase.as_str()),
                    updated_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        if changed == 0 {
            return Err(StorageError::NotFound {
                kind: "turn",
                id: id.to_string(),
            });
        }
        Ok(())
    }

    /// Update the execution phase of a still-RUNNING turn. Returns `false`
    /// when the turn is no longer RUNNING (for example a concurrent
    /// cancellation won), so a terminal state is never resurrected.
    pub fn update_phase_if_running(
        &self,
        tx: &WriteTx<'_>,
        id: &TurnId,
        phase: TurnPhase,
        updated_at: Timestamp,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "UPDATE turns
                 SET execution_phase = ?2, revision = revision + 1, updated_at = ?3
                 WHERE turn_id = ?1 AND state = 'RUNNING'",
                rusqlite::params![id.as_str(), phase.as_str(), updated_at.to_rfc3339_utc()],
            )
            .map_err(StorageError::from)?;
        Ok(changed > 0)
    }

    /// Start (or continue) a turn as RUNNING with the given phase, but only
    /// while it is non-terminal **and** this runner may own it. The lease is
    /// the admission gate: an unowned turn is claimable, a turn already owned
    /// by `owner` is this run continuing, and a turn owned by another runner is
    /// refused (see migration 0017 for why there is no expiry column).
    ///
    /// Returns `false` when a terminal state already won (a concurrent
    /// cancellation must never be resurrected) and the reason a refusal
    /// happened, so the caller can tell a dead turn from a busy one.
    pub fn start_running_if_nonterminal(
        &self,
        tx: &WriteTx<'_>,
        id: &TurnId,
        phase: Option<TurnPhase>,
        updated_at: Timestamp,
        owner: &str,
    ) -> Result<StartOutcome> {
        let changed = tx
            .raw()
            .execute(
                "UPDATE turns
                 SET state = 'RUNNING', execution_phase = ?2, lease_owner = ?4,
                     revision = revision + 1, updated_at = ?3
                 WHERE turn_id = ?1 AND state IN ('CREATED','RUNNING')
                       AND (lease_owner IS NULL OR lease_owner = ?4)",
                rusqlite::params![
                    id.as_str(),
                    phase.map(|phase| phase.as_str()),
                    updated_at.to_rfc3339_utc(),
                    owner
                ],
            )
            .map_err(StorageError::from)?;
        if changed > 0 {
            return Ok(StartOutcome::Started);
        }
        // The UPDATE refused, and the row itself says why: a terminal state
        // outranks a lease, and only a live foreign owner is `Leased`.
        let current: Option<(String, Option<String>)> = tx
            .raw()
            .query_row(
                "SELECT state, lease_owner FROM turns WHERE turn_id = ?1",
                rusqlite::params![id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(StorageError::from)?;
        let Some((state, holder)) = current else {
            return Ok(StartOutcome::Terminal);
        };
        if !state_parse(state.clone(), TurnState::parse, "turn.state")?.is_nonterminal() {
            return Ok(StartOutcome::Terminal);
        }
        match holder {
            Some(owner) => Ok(StartOutcome::Leased { owner }),
            // A non-terminal, unowned row always matches the UPDATE's WHERE
            // clause, so reaching here means the row changed between the two
            // statements — impossible inside one transaction. Fail loudly
            // rather than report a refusal with no cause.
            None => Err(StorageError::Invariant(format!(
                "turn {id} is non-terminal and unowned, yet the lease claim refused"
            ))),
        }
    }

    /// Clear the recovery hold on a non-terminal turn. Returns `false` when
    /// the turn is already terminal or not held, so a terminal state is never
    /// resurrected and a second resume is a no-op.
    ///
    /// Clearing the hold also clears the lease: an explicit resume is the
    /// human asserting the previous runner is dead (the caller refuses while a
    /// model request is still non-terminal), so the next claim may not be
    /// blocked by the dead runner's owner string (P01).
    pub fn clear_phase_if_held(
        &self,
        tx: &WriteTx<'_>,
        id: &TurnId,
        updated_at: Timestamp,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "UPDATE turns
                 SET execution_phase = NULL, lease_owner = NULL,
                     revision = revision + 1, updated_at = ?2
                 WHERE turn_id = ?1 AND state IN ('CREATED','RUNNING')
                       AND execution_phase = 'RECOVERY_HOLD'",
                rusqlite::params![id.as_str(), updated_at.to_rfc3339_utc()],
            )
            .map_err(StorageError::from)?;
        Ok(changed > 0)
    }

    /// P2.1a: record that someone asked for this turn to stop, without
    /// finishing it. Returns `false` when the turn is already terminal, so a
    /// cancel can never resurrect or relabel a turn that already finished.
    ///
    /// This deliberately does *not* touch `state`. The runner that owns the
    /// turn writes the terminal state itself, through `finalize_turn`; a
    /// cancellation recorded from another process is a request, and the loop
    /// honours it at its next model step. Writing `CANCELLED` here is what made
    /// `wind cancel` leave a streaming turn declared-finished (migration 0014).
    ///
    /// Re-requesting is idempotent: the first timestamp wins, because "when did
    /// the ask arrive" is a fact about the first ask.
    pub fn request_cancel(
        &self,
        tx: &WriteTx<'_>,
        id: &TurnId,
        reason: Option<&str>,
        requested_at: Timestamp,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "UPDATE turns
                 SET cancel_requested_at = ?2, cancel_reason = ?3,
                     revision = revision + 1, updated_at = ?2
                 WHERE turn_id = ?1 AND state IN ('CREATED','RUNNING')
                       AND cancel_requested_at IS NULL",
                rusqlite::params![id.as_str(), requested_at.to_rfc3339_utc(), reason],
            )
            .map_err(StorageError::from)?;
        Ok(changed > 0)
    }

    /// Move a non-terminal turn to a terminal state exactly once. Returns
    /// `false` when the turn was already terminal (duplicate terminal states
    /// must be impossible).
    ///
    /// A terminal turn carries no lease: the owner that finishes is the last
    /// one, and clearing the column here is what makes the next claim on the
    /// row impossible rather than merely refused (P01).
    pub fn finish_state(
        &self,
        tx: &WriteTx<'_>,
        id: &TurnId,
        state: TurnState,
        updated_at: Timestamp,
    ) -> Result<bool> {
        if !state.is_terminal() {
            return Err(StorageError::Invariant(
                "finish_state requires a terminal turn state".to_string(),
            ));
        }
        let changed = tx
            .raw()
            .execute(
                "UPDATE turns
                 SET state = ?2, execution_phase = NULL, lease_owner = NULL,
                     revision = revision + 1, updated_at = ?3
                 WHERE turn_id = ?1 AND state IN ('CREATED','RUNNING')",
                rusqlite::params![id.as_str(), state.as_str(), updated_at.to_rfc3339_utc()],
            )
            .map_err(StorageError::from)?;
        Ok(changed > 0)
    }
}

/// The turn column list every reader shares, in the order `map_turn_row`
/// reads it. `map_turn_row` indexes by position, so a reader that names its
/// own subset silently mis-maps rather than failing to compile — P2.1a added
/// `cancel_requested_at`/`cancel_reason` and the session listing had to be
/// found and fixed by a test that failed with `Invalid column index: 8`.
const TURN_COLUMNS: &str = "SELECT turn_id, session_id, ordinal, state, execution_phase, revision,
        created_at, updated_at, cancel_requested_at, cancel_reason FROM turns";

fn turn_select() -> String {
    format!("{TURN_COLUMNS} WHERE turn_id = ?1")
}

fn map_turn_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<TurnRow>> {
    let turn_id: String = row.get(0)?;
    let session_id: String = row.get(1)?;
    let ordinal: i64 = row.get(2)?;
    let state: String = row.get(3)?;
    let phase: Option<String> = row.get(4)?;
    let revision: i64 = row.get(5)?;
    let created_at: String = row.get(6)?;
    let updated_at: String = row.get(7)?;
    let cancel_requested_at: Option<String> = row.get(8)?;
    let cancel_reason: Option<String> = row.get(9)?;
    Ok((|| {
        Ok(TurnRow {
            turn_id: TurnId::new(turn_id).map_err(|e| corrupt("turn_id", e.to_string()))?,
            session_id: SessionId::new(session_id)
                .map_err(|e| corrupt("session_id", e.to_string()))?,
            ordinal: ordinal as u64,
            state: state_parse(state, TurnState::parse, "turn.state")?,
            execution_phase: phase
                .map(|value| {
                    TurnPhase::parse(&value).ok_or_else(|| corrupt("turn.execution_phase", value))
                })
                .transpose()?,
            revision: revision as u64,
            created_at: parse_timestamp(created_at)?,
            updated_at: parse_timestamp(updated_at)?,
            cancel_requested_at: cancel_requested_at
                .map(|value| parse_timestamp(value))
                .transpose()?,
            cancel_reason,
        })
    })())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnMessageRow {
    pub message_id: String,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub ordinal: u64,
    pub role: String,
    pub blocks_json: String,
    pub partial: bool,
    pub created_at: Timestamp,
}

pub struct TurnMessageRepository;

impl TurnMessageRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &TurnMessageRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO turn_messages(message_id, session_id, turn_id, ordinal, role,
                    blocks_json, partial, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                rusqlite::params![
                    row.message_id,
                    row.session_id.as_str(),
                    row.turn_id.as_str(),
                    row.ordinal as i64,
                    row.role,
                    row.blocks_json,
                    if row.partial { 1 } else { 0 },
                    row.created_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn list_by_turn(&self, conn: &ReadConn<'_>, turn: &TurnId) -> Result<Vec<TurnMessageRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT message_id, session_id, turn_id, ordinal, role, blocks_json, partial,
                        created_at
                 FROM turn_messages WHERE turn_id = ?1 ORDER BY ordinal",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![turn.as_str()], map_turn_message_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    /// The newest `limit` messages of a session, oldest-first.
    ///
    /// P1.2: this used to be `ORDER BY created_at, turn_id, ordinal LIMIT ?2`,
    /// which takes the *oldest* `limit` rows. A session that grew past the
    /// window therefore never returned anything newer: every turn after the
    /// first `limit` messages was invisible, permanently, and the agent could
    /// not see the work it had just done. The freeze was silent -- the query
    /// succeeded and returned plausible rows.
    ///
    /// Reversing the ordering and reversing again in Rust keeps the result
    /// ascending for every caller while making the window *slide*. The window
    /// can now open in the middle of a tool exchange, which is why the pairing
    /// downstream is window-aware: see `units_from_windowed_history`.
    pub fn list_by_session(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
        limit: u64,
    ) -> Result<Vec<TurnMessageRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT message_id, session_id, turn_id, ordinal, role, blocks_json, partial,
                        created_at
                 FROM turn_messages WHERE session_id = ?1
                 ORDER BY created_at DESC, turn_id DESC, ordinal DESC LIMIT ?2",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(
                rusqlite::params![session.as_str(), limit as i64],
                map_turn_message_row,
            )
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        out.reverse();
        Ok(out)
    }

    /// Messages of one session strictly older than the cursor message, newest
    /// first internally and reversed before returning (same window contract as
    /// [`Self::list_by_session`]). A cursor that does not exist yields no rows:
    /// there is no message to anchor "older than" to.
    pub fn list_by_session_before(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
        before_message_id: &str,
        limit: u64,
    ) -> Result<Vec<TurnMessageRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT message_id, session_id, turn_id, ordinal, role, blocks_json, partial,
                        created_at
                 FROM turn_messages
                 WHERE session_id = ?1
                   AND (created_at, turn_id, ordinal) < (
                     SELECT created_at, turn_id, ordinal FROM turn_messages
                     WHERE message_id = ?2
                   )
                 ORDER BY created_at DESC, turn_id DESC, ordinal DESC LIMIT ?3",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(
                rusqlite::params![session.as_str(), before_message_id, limit as i64],
                map_turn_message_row,
            )
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        out.reverse();
        Ok(out)
    }

    pub fn max_ordinal(&self, conn: &ReadConn<'_>, turn: &TurnId) -> Result<Option<u64>> {
        let value: Option<i64> = conn
            .raw()
            .query_row(
                "SELECT MAX(ordinal) FROM turn_messages WHERE turn_id = ?1",
                rusqlite::params![turn.as_str()],
                |row| row.get(0),
            )
            .map_err(StorageError::from)?;
        Ok(value.map(|value| value as u64))
    }
}

fn map_turn_message_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<TurnMessageRow>> {
    let message_id: String = row.get(0)?;
    let session_id: String = row.get(1)?;
    let turn_id: String = row.get(2)?;
    let ordinal: i64 = row.get(3)?;
    let role: String = row.get(4)?;
    let blocks_json: String = row.get(5)?;
    let partial: i64 = row.get(6)?;
    let created_at: String = row.get(7)?;
    Ok((|| {
        Ok(TurnMessageRow {
            message_id,
            session_id: SessionId::new(session_id)
                .map_err(|e| corrupt("session_id", e.to_string()))?,
            turn_id: TurnId::new(turn_id).map_err(|e| corrupt("turn_id", e.to_string()))?,
            ordinal: ordinal as u64,
            role,
            blocks_json,
            partial: partial != 0,
            created_at: parse_timestamp(created_at)?,
        })
    })())
}
