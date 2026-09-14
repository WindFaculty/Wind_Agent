//! Agents and agent runs.

use crate::persistence::rows::*;
use rusqlite::OptionalExtension;
use wind_domain::{AgentId, AgentRunId, AgentState, SessionId, Timestamp, TurnId};
use wind_platform::database::{ReadConn, StorageError, WriteTx};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRow {
    pub agent_id: AgentId,
    pub session_id: SessionId,
    pub state: AgentState,
    pub revision: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRunRow {
    pub run_id: AgentRunId,
    pub agent_id: AgentId,
    pub turn_id: Option<TurnId>,
    pub state: AgentState,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct AgentRepository;

impl AgentRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &AgentRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO agents(agent_id, session_id, state, revision, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    row.agent_id.as_str(),
                    row.session_id.as_str(),
                    row.state.as_str(),
                    row.revision as i64,
                    row.created_at.to_rfc3339_utc(),
                    row.updated_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, id: &AgentId) -> Result<Option<AgentRow>> {
        conn.raw()
            .query_row(
                "SELECT agent_id, session_id, state, revision, created_at, updated_at
                 FROM agents WHERE agent_id = ?1",
                rusqlite::params![id.as_str()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                },
            )
            .optional()
            .map_err(StorageError::from)?
            .map(|(id, session, state, revision, created, updated)| {
                Ok(AgentRow {
                    agent_id: AgentId::new(id).map_err(|e| corrupt("agent_id", e.to_string()))?,
                    session_id: SessionId::new(session)
                        .map_err(|e| corrupt("session_id", e.to_string()))?,
                    state: state_parse(state, AgentState::parse, "agent.state")?,
                    revision: revision as u64,
                    created_at: parse_timestamp(created)?,
                    updated_at: parse_timestamp(updated)?,
                })
            })
            .transpose()
    }

    pub fn list_by_session(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
    ) -> Result<Vec<AgentRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT agent_id, session_id, state, revision, created_at, updated_at
                 FROM agents WHERE session_id = ?1 ORDER BY created_at, agent_id",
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
                    row.get::<_, String>(5)?,
                ))
            })
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            let (id, session, state, revision, created, updated) =
                row.map_err(StorageError::from)?;
            out.push(AgentRow {
                agent_id: AgentId::new(id).map_err(|e| corrupt("agent_id", e.to_string()))?,
                session_id: SessionId::new(session)
                    .map_err(|e| corrupt("session_id", e.to_string()))?,
                state: state_parse(state, AgentState::parse, "agent.state")?,
                revision: revision as u64,
                created_at: parse_timestamp(created)?,
                updated_at: parse_timestamp(updated)?,
            });
        }
        Ok(out)
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct AgentRunRepository;

impl AgentRunRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &AgentRunRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO agent_runs(run_id, agent_id, turn_id, state, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    row.run_id.as_str(),
                    row.agent_id.as_str(),
                    row.turn_id.as_ref().map(|id| id.as_str()),
                    row.state.as_str(),
                    row.created_at.to_rfc3339_utc(),
                    row.updated_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, id: &AgentRunId) -> Result<Option<AgentRunRow>> {
        conn.raw()
            .query_row(
                "SELECT run_id, agent_id, turn_id, state, created_at, updated_at
                 FROM agent_runs WHERE run_id = ?1",
                rusqlite::params![id.as_str()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                },
            )
            .optional()
            .map_err(StorageError::from)?
            .map(|(id, agent, turn, state, created, updated)| {
                Ok(AgentRunRow {
                    run_id: AgentRunId::new(id).map_err(|e| corrupt("run_id", e.to_string()))?,
                    agent_id: AgentId::new(agent)
                        .map_err(|e| corrupt("agent_id", e.to_string()))?,
                    turn_id: turn
                        .map(|value| {
                            TurnId::new(value).map_err(|e| corrupt("turn_id", e.to_string()))
                        })
                        .transpose()?,
                    state: state_parse(state, AgentState::parse, "agent_run.state")?,
                    created_at: parse_timestamp(created)?,
                    updated_at: parse_timestamp(updated)?,
                })
            })
            .transpose()
    }
}
