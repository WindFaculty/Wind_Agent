//! Session command handler bridging the command runtime to the session runtime.
//!
//! Only session lifecycle commands are supported at G02; turn/task/approval
//! commands return `CAPABILITY_UNSUPPORTED` instead of silently doing nothing.

use serde_json::json;
use std::sync::Arc;
use wind_adapters::messaging::{CommandHandler, CommandOutcome, CommandScope};
use wind_adapters::persistence::SessionRepository;
use wind_kernel::{ErrorCode, PrincipalId, RuntimeError, SessionId, WorkspaceId};
use wind_platform::database::Storage;
use wind_protocol::{CommandEnvelope, CommandKind, EventCursor};
use wind_session::{SessionCommand, SessionMode};
use wind_session::{SessionError, SessionMutation, SessionService};
use wind_workspace::WorkspaceService;

pub struct SessionCommandHandler {
    storage: Arc<Storage>,
    sessions: SessionService,
    workspace: WorkspaceService,
}

impl SessionCommandHandler {
    pub fn new(
        storage: Arc<Storage>,
        sessions: SessionService,
        workspace: WorkspaceService,
    ) -> Self {
        Self {
            storage,
            sessions,
            workspace,
        }
    }

    fn error(
        code: ErrorCode,
        message: impl Into<String>,
        envelope: &CommandEnvelope,
    ) -> RuntimeError {
        RuntimeError::new(code, message, envelope.correlation_id.as_str())
    }

    fn payload_str<'a>(
        envelope: &'a CommandEnvelope,
        field: &str,
    ) -> Result<&'a str, RuntimeError> {
        envelope
            .payload
            .get(field)
            .and_then(|value| value.as_str())
            .ok_or_else(|| {
                Self::error(
                    ErrorCode::InvalidCommand,
                    format!("payload field {field} must be a string"),
                    envelope,
                )
            })
    }

    fn payload_session_id(envelope: &CommandEnvelope) -> Result<SessionId, RuntimeError> {
        let raw = Self::payload_str(envelope, "session_id")?;
        SessionId::new(raw).map_err(|error| {
            Self::error(
                ErrorCode::InvalidCommand,
                format!("invalid session_id: {error}"),
                envelope,
            )
        })
    }

    fn payload_workspace_id(envelope: &CommandEnvelope) -> Result<WorkspaceId, RuntimeError> {
        let raw = Self::payload_str(envelope, "workspace_id")?;
        WorkspaceId::new(raw).map_err(|error| {
            Self::error(
                ErrorCode::InvalidCommand,
                format!("invalid workspace_id: {error}"),
                envelope,
            )
        })
    }

    fn load_session(
        &self,
        envelope: &CommandEnvelope,
        session_id: &SessionId,
    ) -> Result<wind_session::domain::rows::SessionRow, RuntimeError> {
        let session = session_id.clone();
        let row = self
            .storage
            .read(move |conn| SessionRepository.get(conn, &session))
            .map_err(|error| error.to_runtime(envelope.correlation_id.as_str()))?;
        let row = row.ok_or_else(|| {
            Self::error(
                ErrorCode::NotFound,
                format!("session {session_id} was not found"),
                envelope,
            )
        })?;
        if row.principal_id != envelope.principal.principal_id {
            return Err(Self::error(
                ErrorCode::NotFound,
                format!("session {session_id} was not found for this principal"),
                envelope,
            ));
        }
        Ok(row)
    }

    fn check_expected_version(
        &self,
        envelope: &CommandEnvelope,
        row: &wind_session::domain::rows::SessionRow,
    ) -> Result<(), RuntimeError> {
        if let Some(expected) = envelope.expected_version {
            if expected.get() != row.revision {
                return Err(Self::error(
                    ErrorCode::VersionConflict,
                    format!(
                        "expected session revision {} but found {}",
                        expected.get(),
                        row.revision
                    ),
                    envelope,
                ));
            }
        }
        Ok(())
    }

    fn mutation_outcome(mutation: SessionMutation) -> CommandOutcome {
        let result = json!({
            "session_id": mutation.session_id.as_str(),
            "state": mutation.state.as_str(),
            "revision": mutation.revision,
            "archived": mutation.archived_at.is_some(),
        });
        CommandOutcome {
            result,
            committed_version: mutation.revision,
            event_cursor: Some(EventCursor {
                session_id: mutation.session_id,
                sequence: mutation.event.sequence,
            }),
            events: vec![mutation.event],
        }
    }

    fn lifecycle_command(kind: CommandKind) -> Option<SessionCommand> {
        match kind {
            CommandKind::SessionStart => Some(SessionCommand::Start),
            CommandKind::SessionPause => Some(SessionCommand::Pause),
            CommandKind::SessionResume => Some(SessionCommand::Resume),
            CommandKind::SessionComplete => Some(SessionCommand::Complete),
            CommandKind::SessionCancel => Some(SessionCommand::Cancel),
            CommandKind::SessionArchive => Some(SessionCommand::Archive),
            _ => None,
        }
    }

    fn map_session_error(error: SessionError, envelope: &CommandEnvelope) -> RuntimeError {
        match error {
            SessionError::Domain(domain) => domain.to_runtime(envelope.correlation_id.as_str()),
            SessionError::Event(event) => RuntimeError::new(
                ErrorCode::StorageError,
                event.to_string(),
                envelope.correlation_id.as_str(),
            ),
            SessionError::Storage(storage) => storage.to_runtime(envelope.correlation_id.as_str()),
        }
    }
}

impl CommandHandler for SessionCommandHandler {
    fn authorize(&self, envelope: &CommandEnvelope) -> Result<CommandScope, RuntimeError> {
        let principal_id: PrincipalId = envelope.principal.principal_id.clone();
        match envelope.kind {
            CommandKind::SessionCreate => {
                let workspace_id = Self::payload_workspace_id(envelope)?;
                self.workspace
                    .resolve(&principal_id, &workspace_id)
                    .map_err(|error| {
                        Self::error(
                            ErrorCode::NotFound,
                            format!("workspace {}: {error}", workspace_id),
                            envelope,
                        )
                    })?;
                Ok(CommandScope {
                    principal_id,
                    workspace_id,
                    command_kind: envelope.kind,
                })
            }
            kind @ (CommandKind::SessionStart
            | CommandKind::SessionPause
            | CommandKind::SessionResume
            | CommandKind::SessionComplete
            | CommandKind::SessionCancel
            | CommandKind::SessionArchive
            | CommandKind::SessionFork) => {
                let session_id = Self::payload_session_id(envelope)?;
                let row = self.load_session(envelope, &session_id)?;
                Ok(CommandScope {
                    principal_id,
                    workspace_id: row.workspace_id,
                    command_kind: kind,
                })
            }
            other => Err(Self::error(
                ErrorCode::CapabilityUnsupported,
                format!("command {} is not supported at G02", other.as_str()),
                envelope,
            )),
        }
    }

    fn handle(
        &self,
        tx: &wind_platform::database::WriteTx<'_>,
        envelope: &CommandEnvelope,
    ) -> Result<CommandOutcome, RuntimeError> {
        match envelope.kind {
            CommandKind::SessionCreate => {
                let workspace_id = Self::payload_workspace_id(envelope)?;
                let mode_raw = Self::payload_str(envelope, "mode")?;
                let mode = SessionMode::parse(mode_raw).ok_or_else(|| {
                    Self::error(
                        ErrorCode::InvalidCommand,
                        format!("unknown session mode {mode_raw:?}"),
                        envelope,
                    )
                })?;
                if let Some(expected) = envelope.expected_version {
                    if expected.get() != 0 {
                        return Err(Self::error(
                            ErrorCode::VersionConflict,
                            "session.create expects revision 0",
                            envelope,
                        ));
                    }
                }
                let mutation = self
                    .sessions
                    .create_session(
                        tx,
                        &envelope.principal.principal_id,
                        &workspace_id,
                        mode,
                        &envelope.correlation_id,
                    )
                    .map_err(|error| Self::map_session_error(error, envelope))?;
                Ok(Self::mutation_outcome(mutation))
            }
            CommandKind::SessionFork => {
                let session_id = Self::payload_session_id(envelope)?;
                let row = self
                    .sessions
                    .load(tx, &session_id)
                    .map_err(|error| Self::map_session_error(error, envelope))?;
                self.check_expected_version(envelope, &row)?;
                let mutation = self
                    .sessions
                    .fork_session(
                        tx,
                        &session_id,
                        &envelope.principal.principal_id,
                        &envelope.correlation_id,
                    )
                    .map_err(|error| Self::map_session_error(error, envelope))?;
                let mut outcome = Self::mutation_outcome(mutation);
                outcome.result = json!({
                    "session_id": outcome.result["session_id"].clone(),
                    "forked_from_session_id": session_id.as_str(),
                    "state": outcome.result["state"].clone(),
                    "revision": outcome.result["revision"].clone(),
                });
                Ok(outcome)
            }
            kind => {
                let Some(command) = Self::lifecycle_command(kind) else {
                    return Err(Self::error(
                        ErrorCode::CapabilityUnsupported,
                        format!("command {} is not supported at G02", kind.as_str()),
                        envelope,
                    ));
                };
                let session_id = Self::payload_session_id(envelope)?;
                let row = self
                    .sessions
                    .load(tx, &session_id)
                    .map_err(|error| Self::map_session_error(error, envelope))?;
                self.check_expected_version(envelope, &row)?;
                let mutation = self
                    .sessions
                    .apply_command(tx, &session_id, command, &envelope.correlation_id)
                    .map_err(|error| Self::map_session_error(error, envelope))?;
                Ok(Self::mutation_outcome(mutation))
            }
        }
    }
}
