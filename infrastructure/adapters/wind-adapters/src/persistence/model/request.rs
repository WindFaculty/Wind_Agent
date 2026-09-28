//! Model requests: dispatch marker, completion, terminal state.

use crate::persistence::rows::*;
use rusqlite::OptionalExtension;
use wind_kernel::{CorrelationId, SessionId, Timestamp, TurnId};
use wind_platform::database::{ReadConn, StorageError, WriteTx};

#[derive(Debug, Clone, PartialEq)]
pub struct ModelRequestRow {
    pub request_id: String,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub provider_instance: String,
    pub provider: String,
    pub model_id: String,
    pub provider_model_id: String,
    pub strategy: String,
    pub state: String,
    pub attempt: u32,
    pub correlation_id: CorrelationId,
    pub committed: bool,
    pub committed_at: Option<Timestamp>,
    pub requested_at: Timestamp,
    pub dispatched_at: Option<Timestamp>,
    pub first_token_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
    pub finish_reason: Option<String>,
    pub error_kind: Option<String>,
    pub error_code: Option<String>,
    pub error_message_safe: Option<String>,
    pub response_json: Option<String>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ModelRequestRepository;

impl ModelRequestRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &ModelRequestRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO model_requests(request_id, session_id, turn_id, provider_instance,
                    provider, model_id, provider_model_id, strategy, state, attempt, correlation_id,
                    committed, committed_at, requested_at, dispatched_at, first_token_at,
                    finished_at, finish_reason, error_kind, error_code, error_message_safe,
                    response_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                         ?17, ?18, ?19, ?20, ?21, ?22)",
                rusqlite::params![
                    row.request_id,
                    row.session_id.as_str(),
                    row.turn_id.as_str(),
                    row.provider_instance,
                    row.provider,
                    row.model_id,
                    row.provider_model_id,
                    row.strategy,
                    row.state,
                    row.attempt as i64,
                    row.correlation_id.as_str(),
                    if row.committed { 1 } else { 0 },
                    row.committed_at.map(|value| value.to_rfc3339_utc()),
                    row.requested_at.to_rfc3339_utc(),
                    row.dispatched_at.map(|value| value.to_rfc3339_utc()),
                    row.first_token_at.map(|value| value.to_rfc3339_utc()),
                    row.finished_at.map(|value| value.to_rfc3339_utc()),
                    row.finish_reason,
                    row.error_kind,
                    row.error_code,
                    row.error_message_safe,
                    row.response_json,
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, request_id: &str) -> Result<Option<ModelRequestRow>> {
        conn.raw()
            .query_row(
                MODEL_REQUEST_SELECT,
                rusqlite::params![request_id],
                map_model_request_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn get_tx(&self, tx: &WriteTx<'_>, request_id: &str) -> Result<Option<ModelRequestRow>> {
        tx.raw()
            .query_row(
                MODEL_REQUEST_SELECT,
                rusqlite::params![request_id],
                map_model_request_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn list_by_turn(&self, conn: &ReadConn<'_>, turn: &TurnId) -> Result<Vec<ModelRequestRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT request_id, session_id, turn_id, provider_instance, provider, model_id,
                        provider_model_id, strategy, state, attempt, correlation_id, committed,
                        committed_at, requested_at, dispatched_at, first_token_at, finished_at,
                        finish_reason, error_kind, error_code, error_message_safe, response_json
                 FROM model_requests WHERE turn_id = ?1 ORDER BY requested_at, request_id",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![turn.as_str()], map_model_request_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    /// Requests that are not terminal. Recovery reconciles them; it must never
    /// assume a provider is still executing after restart.
    pub fn list_nonterminal(&self, conn: &ReadConn<'_>) -> Result<Vec<ModelRequestRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT request_id, session_id, turn_id, provider_instance, provider, model_id,
                        provider_model_id, strategy, state, attempt, correlation_id, committed,
                        committed_at, requested_at, dispatched_at, first_token_at, finished_at,
                        finish_reason, error_kind, error_code, error_message_safe, response_json
                 FROM model_requests
                 WHERE state IN ('REQUESTED','DISPATCHED','STREAMING')
                 ORDER BY requested_at, request_id",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], map_model_request_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn list_by_session(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
    ) -> Result<Vec<ModelRequestRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT request_id, session_id, turn_id, provider_instance, provider, model_id,
                        provider_model_id, strategy, state, attempt, correlation_id, committed,
                        committed_at, requested_at, dispatched_at, first_token_at, finished_at,
                        finish_reason, error_kind, error_code, error_message_safe, response_json
                 FROM model_requests WHERE session_id = ?1 ORDER BY requested_at, request_id",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![session.as_str()], map_model_request_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn mark_dispatched(
        &self,
        tx: &WriteTx<'_>,
        request_id: &str,
        at: Timestamp,
    ) -> Result<bool> {
        self.transition(
            tx,
            request_id,
            "state = 'DISPATCHED', dispatched_at = ?2",
            &[("?2", at.to_rfc3339_utc())],
        )
    }

    /// Record when the request produced its first *visible* output.
    ///
    /// The agent cannot call this while the stream is open: it needs a
    /// `&WriteTx`, and G03 §49 forbids a transaction around the network call.
    /// So the agent stamps the moment in memory and the commit transaction
    /// writes it here, next to the terminal state it belongs to.
    ///
    /// This replaces `mark_streaming`, which wrote `state = 'STREAMING'` and
    /// had no caller — the only honest writer of a terminal-state column is
    /// the one running in the transaction that sets that state. A row that
    /// never leaves the request open never reaches `STREAMING`, and
    /// `model_requests_nonterminal_idx` does not pretend otherwise.
    ///
    /// `COALESCE` keeps the earliest stamp: a re-commit must not move it.
    pub fn record_first_token(
        &self,
        tx: &WriteTx<'_>,
        request_id: &str,
        at: Timestamp,
    ) -> Result<bool> {
        self.transition(
            tx,
            request_id,
            "first_token_at = COALESCE(first_token_at, ?2)",
            &[("?2", at.to_rfc3339_utc())],
        )
    }

    pub fn mark_committed(
        &self,
        tx: &WriteTx<'_>,
        request_id: &str,
        at: Timestamp,
    ) -> Result<bool> {
        self.transition(
            tx,
            request_id,
            "committed = 1, committed_at = COALESCE(committed_at, ?2)",
            &[("?2", at.to_rfc3339_utc())],
        )
    }

    /// Record the actually-used route (a fallback candidate may have served the
    /// request even though the primary was persisted first).
    pub fn update_route(
        &self,
        tx: &WriteTx<'_>,
        request_id: &str,
        provider_instance: &str,
        provider: &str,
        model_id: &str,
        provider_model_id: &str,
    ) -> Result<()> {
        tx.raw()
            .execute(
                "UPDATE model_requests
                 SET provider_instance = ?2, provider = ?3, model_id = ?4, provider_model_id = ?5
                 WHERE request_id = ?1",
                rusqlite::params![
                    request_id,
                    provider_instance,
                    provider,
                    model_id,
                    provider_model_id
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn complete(
        &self,
        tx: &WriteTx<'_>,
        request_id: &str,
        finish_reason: &str,
        response_json: &str,
        at: Timestamp,
    ) -> Result<bool> {
        self.transition(
            tx,
            request_id,
            "state = 'COMPLETED', finished_at = ?2, finish_reason = ?3, response_json = ?4",
            &[
                ("?2", at.to_rfc3339_utc()),
                ("?3", finish_reason.to_string()),
                ("?4", response_json.to_string()),
            ],
        )
    }

    pub fn fail(
        &self,
        tx: &WriteTx<'_>,
        request_id: &str,
        error_kind: &str,
        error_code: &str,
        message_safe: &str,
        at: Timestamp,
    ) -> Result<bool> {
        self.transition(
            tx,
            request_id,
            "state = 'FAILED', finished_at = ?2, error_kind = ?3, error_code = ?4,
             error_message_safe = ?5",
            &[
                ("?2", at.to_rfc3339_utc()),
                ("?3", error_kind.to_string()),
                ("?4", error_code.to_string()),
                ("?5", message_safe.to_string()),
            ],
        )
    }

    pub fn cancel(&self, tx: &WriteTx<'_>, request_id: &str, at: Timestamp) -> Result<bool> {
        self.transition(
            tx,
            request_id,
            "state = 'CANCELLED', finished_at = ?2",
            &[("?2", at.to_rfc3339_utc())],
        )
    }

    pub fn interrupt(&self, tx: &WriteTx<'_>, request_id: &str, at: Timestamp) -> Result<bool> {
        self.transition(
            tx,
            request_id,
            "state = 'INTERRUPTED', finished_at = ?2",
            &[("?2", at.to_rfc3339_utc())],
        )
    }

    /// Transition a non-terminal request; returns false when it was already
    /// terminal (duplicate terminal states are impossible).
    fn transition(
        &self,
        tx: &WriteTx<'_>,
        request_id: &str,
        assignments: &str,
        params: &[(&str, String)],
    ) -> Result<bool> {
        let mut values: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        values.push(Box::new(request_id.to_string()));
        for (_, value) in params {
            values.push(Box::new(value.clone()));
        }
        let refs: Vec<&dyn rusqlite::ToSql> = values.iter().map(|value| value.as_ref()).collect();
        let sql = format!(
            "UPDATE model_requests SET {assignments}
             WHERE request_id = ?1
               AND state NOT IN ('COMPLETED','FAILED','CANCELLED','INTERRUPTED')"
        );
        let changed = tx
            .raw()
            .execute(&sql, refs.as_slice())
            .map_err(StorageError::from)?;
        Ok(changed > 0)
    }

    pub fn count_nonterminal_by_turn(&self, conn: &ReadConn<'_>, turn: &TurnId) -> Result<u64> {
        let count: i64 = conn
            .raw()
            .query_row(
                "SELECT COUNT(*) FROM model_requests
                 WHERE turn_id = ?1
                   AND state NOT IN ('COMPLETED','FAILED','CANCELLED','INTERRUPTED')",
                rusqlite::params![turn.as_str()],
                |row| row.get(0),
            )
            .map_err(StorageError::from)?;
        Ok(count as u64)
    }
}

const MODEL_REQUEST_SELECT: &str =
    "SELECT request_id, session_id, turn_id, provider_instance, provider, model_id,
            provider_model_id, strategy, state, attempt, correlation_id, committed,
            committed_at, requested_at, dispatched_at, first_token_at, finished_at,
            finish_reason, error_kind, error_code, error_message_safe, response_json
     FROM model_requests WHERE request_id = ?1";

fn map_model_request_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<ModelRequestRow>> {
    let request_id: String = row.get(0)?;
    let session_id: String = row.get(1)?;
    let turn_id: String = row.get(2)?;
    let provider_instance: String = row.get(3)?;
    let provider: String = row.get(4)?;
    let model_id: String = row.get(5)?;
    let provider_model_id: String = row.get(6)?;
    let strategy: String = row.get(7)?;
    let state: String = row.get(8)?;
    let attempt: i64 = row.get(9)?;
    let correlation_id: String = row.get(10)?;
    let committed: i64 = row.get(11)?;
    let committed_at: Option<String> = row.get(12)?;
    let requested_at: String = row.get(13)?;
    let dispatched_at: Option<String> = row.get(14)?;
    let first_token_at: Option<String> = row.get(15)?;
    let finished_at: Option<String> = row.get(16)?;
    let finish_reason: Option<String> = row.get(17)?;
    let error_kind: Option<String> = row.get(18)?;
    let error_code: Option<String> = row.get(19)?;
    let error_message_safe: Option<String> = row.get(20)?;
    let response_json: Option<String> = row.get(21)?;
    Ok((|| {
        Ok(ModelRequestRow {
            request_id,
            session_id: SessionId::new(session_id)
                .map_err(|e| corrupt("session_id", e.to_string()))?,
            turn_id: TurnId::new(turn_id).map_err(|e| corrupt("turn_id", e.to_string()))?,
            provider_instance,
            provider,
            model_id,
            provider_model_id,
            strategy,
            state,
            attempt: attempt as u32,
            correlation_id: CorrelationId::new(correlation_id)
                .map_err(|e| corrupt("correlation_id", e.to_string()))?,
            committed: committed != 0,
            committed_at: parse_optional_timestamp(committed_at)?,
            requested_at: parse_timestamp(requested_at)?,
            dispatched_at: parse_optional_timestamp(dispatched_at)?,
            first_token_at: parse_optional_timestamp(first_token_at)?,
            finished_at: parse_optional_timestamp(finished_at)?,
            finish_reason,
            error_kind,
            error_code,
            error_message_safe,
            response_json,
        })
    })())
}
