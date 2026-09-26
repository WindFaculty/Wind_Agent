//! Durable event append and replay reads.

use crate::persistence::rows::*;
use wind_kernel::{CommandId, CorrelationId, EventId, SessionId, Timestamp};
use wind_platform::database::{ReadConn, StorageError, WriteTx};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRow {
    pub event_id: EventId,
    pub session_id: SessionId,
    pub sequence: u64,
    pub kind: String,
    pub schema_version: u32,
    pub correlation_id: CorrelationId,
    pub causation_id: Option<CommandId>,
    pub occurred_at: Timestamp,
    pub durability: String,
    pub payload: String,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct EventRepository;

impl EventRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &EventRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO events(event_id, session_id, sequence, kind, schema_version,
                                    correlation_id, causation_id, occurred_at, durability, payload)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                rusqlite::params![
                    row.event_id.as_str(),
                    row.session_id.as_str(),
                    row.sequence as i64,
                    row.kind,
                    row.schema_version,
                    row.correlation_id.as_str(),
                    row.causation_id.as_ref().map(|c| c.as_str()),
                    row.occurred_at.to_rfc3339_utc(),
                    row.durability,
                    row.payload
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn last_sequence(&self, tx: &WriteTx<'_>, session: &SessionId) -> Result<u64> {
        let value: Option<i64> = tx
            .raw()
            .query_row(
                "SELECT MAX(sequence) FROM events WHERE session_id = ?1",
                rusqlite::params![session.as_str()],
                |row| row.get(0),
            )
            .map_err(StorageError::from)?;
        Ok(value.unwrap_or(0) as u64)
    }

    pub fn last_sequence_read(&self, conn: &ReadConn<'_>, session: &SessionId) -> Result<u64> {
        let value: Option<i64> = conn
            .raw()
            .query_row(
                "SELECT MAX(sequence) FROM events WHERE session_id = ?1",
                rusqlite::params![session.as_str()],
                |row| row.get(0),
            )
            .map_err(StorageError::from)?;
        Ok(value.unwrap_or(0) as u64)
    }

    pub fn read_after(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
        after_sequence: u64,
        limit: u64,
    ) -> Result<Vec<EventRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT event_id, session_id, sequence, kind, schema_version, correlation_id,
                        causation_id, occurred_at, durability, payload
                 FROM events WHERE session_id = ?1 AND sequence > ?2
                 ORDER BY sequence LIMIT ?3",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(
                rusqlite::params![session.as_str(), after_sequence as i64, limit as i64],
                map_event_row,
            )
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn count(&self, conn: &ReadConn<'_>, session: &SessionId) -> Result<u64> {
        let count: i64 = conn
            .raw()
            .query_row(
                "SELECT COUNT(*) FROM events WHERE session_id = ?1",
                rusqlite::params![session.as_str()],
                |row| row.get(0),
            )
            .map_err(StorageError::from)?;
        Ok(count as u64)
    }

    pub fn count_duplicate_sequences(&self, conn: &ReadConn<'_>) -> Result<u64> {
        let count: i64 = conn
            .raw()
            .query_row(
                "SELECT COUNT(*) FROM (
                   SELECT session_id, sequence FROM events
                   GROUP BY session_id, sequence HAVING COUNT(*) > 1
                 )",
                [],
                |row| row.get(0),
            )
            .map_err(StorageError::from)?;
        Ok(count as u64)
    }
}

fn map_event_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<EventRow>> {
    let event_id: String = row.get(0)?;
    let session_id: String = row.get(1)?;
    let sequence: i64 = row.get(2)?;
    let kind: String = row.get(3)?;
    let schema_version: u32 = row.get(4)?;
    let correlation_id: String = row.get(5)?;
    let causation_id: Option<String> = row.get(6)?;
    let occurred_at: String = row.get(7)?;
    let durability: String = row.get(8)?;
    let payload: String = row.get(9)?;
    Ok((|| {
        Ok(EventRow {
            event_id: EventId::new(event_id).map_err(|e| corrupt("event_id", e.to_string()))?,
            session_id: SessionId::new(session_id)
                .map_err(|e| corrupt("session_id", e.to_string()))?,
            sequence: sequence as u64,
            kind,
            schema_version,
            correlation_id: CorrelationId::new(correlation_id)
                .map_err(|e| corrupt("correlation_id", e.to_string()))?,
            causation_id: causation_id
                .map(|raw| CommandId::new(raw).map_err(|e| corrupt("causation_id", e.to_string())))
                .transpose()?,
            occurred_at: parse_timestamp(occurred_at)?,
            durability,
            payload,
        })
    })())
}
