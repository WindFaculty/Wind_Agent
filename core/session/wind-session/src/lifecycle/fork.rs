//! `session fork`: create a new session with lineage, never mutate the source.

use super::{payload, SessionService};
use crate::domain::{SessionMode, SessionMutation, SessionState};
use crate::error::SessionError;
use serde_json::json;
use wind_contracts::IdKind;
use wind_domain::{CorrelationId, PrincipalId, SessionId};
use wind_storage::{SessionRepository, SessionRow, StorageError};

impl SessionService {
    /// Fork a session into a new `CREATED` session with lineage. The source is
    /// never mutated and no historical side effect is re-executed.
    pub fn fork_session(
        &self,
        tx: &wind_storage::WriteTx<'_>,
        source_id: &SessionId,
        principal_id: &PrincipalId,
        correlation_id: &CorrelationId,
    ) -> Result<SessionMutation, SessionError> {
        let source = self.load(tx, source_id)?;
        if source.principal_id != *principal_id {
            return Err(StorageError::NotFound {
                kind: "session",
                id: source_id.to_string(),
            }
            .into());
        }
        let session_id = SessionId::new(self.ids.next_id(IdKind::Session))
            .map_err(|error| StorageError::Invariant(error.to_string()))?;
        let now = self.clock.now();
        let row = SessionRow {
            session_id: session_id.clone(),
            principal_id: source.principal_id.clone(),
            workspace_id: source.workspace_id.clone(),
            state: SessionState::Created,
            revision: 0,
            mode: SessionMode::New,
            forked_from_session_id: Some(source_id.clone()),
            archived_at: None,
            created_at: now,
            updated_at: now,
        };
        SessionRepository.insert(tx, &row)?;
        wind_storage::crash_if(wind_storage::FaultPoint::AfterMutation);
        let event = self.events.append(
            tx,
            self.events
                .draft(
                    "session.forked",
                    &session_id,
                    correlation_id,
                    payload([
                        ("source_session_id", json!(source_id.as_str())),
                        ("workspace_id", json!(source.workspace_id.as_str())),
                    ]),
                )
                .map_err(SessionError::from)?,
        )?;
        Ok(SessionMutation {
            session_id,
            state: SessionState::Created,
            revision: 0,
            archived_at: None,
            event,
        })
    }
}
