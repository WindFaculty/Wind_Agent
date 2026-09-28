//! `session fork`: create a new session with lineage, never mutate the source.

use super::{payload, MutationOutcome, SessionService};
use crate::domain::rows::SessionRow;
use crate::domain::{SessionMode, SessionMutation, SessionState};
use crate::error::SessionError;
use serde_json::json;
use wind_kernel::IdKind;
use wind_kernel::{CorrelationId, PrincipalId, SessionId};
use wind_platform::database::{StorageError, WriteTx};

impl SessionService {
    /// Fork a session into a new `CREATED` session with lineage. The source is
    /// never mutated and no historical side effect is re-executed.
    ///
    /// This is the ONLY entry point for `SessionCommand::Fork`; `apply_command`
    /// rejects it. ARCHITECTURE invariant "Fork is side-effect free" is upheld
    /// by the fact that the only write below targets the freshly minted id.
    pub fn fork_session(
        &self,
        tx: &WriteTx<'_>,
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
        self.store.insert_session(tx, &row)?;
        self.commit_mutation(
            tx,
            MutationOutcome {
                session_id,
                state: SessionState::Created,
                revision: 0,
                archived_at: None,
            },
            "session.forked",
            payload([
                ("source_session_id", json!(source_id.as_str())),
                ("workspace_id", json!(source.workspace_id.as_str())),
            ]),
            correlation_id,
        )
    }
}
