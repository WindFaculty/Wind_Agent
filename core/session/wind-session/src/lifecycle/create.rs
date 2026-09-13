//! `session create`: insert a session in `CREATED` plus its durable event.

use super::{payload, SessionService};
use crate::domain::{SessionMode, SessionMutation, SessionState};
use crate::error::SessionError;
use serde_json::json;
use wind_contracts::IdKind;
use wind_domain::{CorrelationId, PrincipalId, SessionId, WorkspaceId};
use wind_storage::{SessionRepository, SessionRow, StorageError};

impl SessionService {
    /// Insert a session in `CREATED` plus its `session.created` event.
    pub fn create_session(
        &self,
        tx: &wind_storage::WriteTx<'_>,
        principal_id: &PrincipalId,
        workspace_id: &WorkspaceId,
        mode: SessionMode,
        correlation_id: &CorrelationId,
    ) -> Result<SessionMutation, SessionError> {
        let session_id = SessionId::new(self.ids.next_id(IdKind::Session))
            .map_err(|error| StorageError::Invariant(error.to_string()))?;
        let now = self.clock.now();
        let row = SessionRow {
            session_id: session_id.clone(),
            principal_id: principal_id.clone(),
            workspace_id: workspace_id.clone(),
            state: SessionState::Created,
            revision: 0,
            mode,
            forked_from_session_id: None,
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
                    "session.created",
                    &session_id,
                    correlation_id,
                    payload([
                        ("workspace_id", json!(workspace_id.as_str())),
                        ("principal_id", json!(principal_id.as_str())),
                        ("mode", json!(mode.as_str())),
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
