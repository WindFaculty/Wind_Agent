//! Command runtime (G02-06): validation, scoped idempotency and dispatch.
//!
//! Guarantees:
//! * same scope + key + payload → the stored receipt is returned verbatim and
//!   no new mutation/event is created (including after a restart);
//! * same scope + key + different payload → `IDEMPOTENCY_PAYLOAD_MISMATCH`;
//! * the receipt and the mutation commit in the *same* transaction, so a crash
//!   after commit but before the response still yields the original result on
//!   retry;
//! * failed commands do not persist an idempotency record: nothing committed,
//!   so a retry is allowed.

pub mod error;

pub use error::CommandError;
pub use wind_event_runtime::EventPointer;

use serde_json::Value;
use std::sync::Arc;
use wind_contracts::{Clock, CommandEnvelope, CommandKind, EventCursor, ReceiptDisposition};
use wind_domain::{ErrorCategory, PrincipalId, RuntimeError, WorkspaceId};
use wind_storage::{CommandIdempotencyRepository, IdempotencyRow, Storage, StorageError, WriteTx};

/// Idempotency scope: principal + workspace + command kind (idempotency.md §2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandScope {
    pub principal_id: PrincipalId,
    pub workspace_id: WorkspaceId,
    pub command_kind: CommandKind,
}

impl CommandScope {
    pub fn key(&self) -> String {
        format!(
            "prn:{}|wsp:{}|cmd:{}",
            self.principal_id.as_str(),
            self.workspace_id.as_str(),
            self.command_kind.as_str()
        )
    }
}

/// Authoritative outcome produced by a handler inside the unit of work.
#[derive(Debug, Clone, PartialEq)]
pub struct CommandOutcome {
    /// Serializable logical result (e.g. `{"session_id": "..."}`).
    pub result: Value,
    /// Authority revision after the mutation.
    pub committed_version: u64,
    /// Cursor of the primary event, when the command emitted one.
    pub event_cursor: Option<EventCursor>,
    /// Committed event pointers, published only after `COMMIT` by the caller.
    pub events: Vec<wind_event_runtime::EventPointer>,
}

/// Receipt plus the committed events (empty for duplicates/rejections).
#[derive(Debug, Clone, PartialEq)]
pub struct CommandExecution {
    pub receipt: wind_contracts::CommandReceipt,
    pub events: Vec<wind_event_runtime::EventPointer>,
}

/// Command dispatch port implemented by the application layer.
pub trait CommandHandler: Send + Sync {
    /// Resolve and authorize the idempotency scope. Reads allowed; mutations
    /// are not. Returns a typed error for unknown/unauthorized targets.
    fn authorize(&self, envelope: &CommandEnvelope) -> Result<CommandScope, RuntimeError>;

    /// Mutate state and append events inside the caller's transaction.
    fn handle(
        &self,
        tx: &WriteTx<'_>,
        envelope: &CommandEnvelope,
    ) -> Result<CommandOutcome, RuntimeError>;
}

/// Command runtime bound to one storage root.
#[derive(Clone)]
pub struct CommandRuntime {
    storage: Arc<Storage>,
    clock: Arc<dyn Clock>,
}

impl CommandRuntime {
    pub fn new(storage: Arc<Storage>, clock: Arc<dyn Clock>) -> Self {
        Self { storage, clock }
    }

    /// Execute a fully validated command with idempotency semantics.
    ///
    /// Logical rejections return `Ok(receipt)` with `disposition` =
    /// `rejected`/`conflict`; only infrastructure failures return `Err`.
    pub fn execute(
        &self,
        envelope: &CommandEnvelope,
        handler: Arc<dyn CommandHandler>,
    ) -> Result<CommandExecution, RuntimeError> {
        envelope
            .validate()
            .map_err(|error| invalid_command(&envelope.correlation_id, error.to_string()))?;
        let scope = handler.authorize(envelope)?;
        let payload_hash = wind_storage::payload_hash(&Value::Object(envelope.payload.clone()));
        let scope_key = scope.key();
        let command = envelope.clone();
        let clock = Arc::clone(&self.clock);
        let correlation = envelope.correlation_id.clone();

        let outcome = self.storage.commit(move |tx| {
            let existing =
                CommandIdempotencyRepository.get(tx, &scope_key, &command.idempotency_key)?;
            if let Some(row) = existing {
                if row.payload_hash == payload_hash {
                    return Ok(Outcome::Duplicate(row));
                }
                return Err(StorageError::CommandRejected(RuntimeError::new(
                    wind_domain::ErrorCode::IdempotencyPayloadMismatch,
                    "idempotency key reused with a different payload",
                    correlation.as_str(),
                )));
            }
            match handler.handle(tx, &command) {
                Ok(handler_outcome) => {
                    let result_json = serde_json::to_string(&handler_outcome.result)
                        .map_err(|error| StorageError::Invariant(error.to_string()))?;
                    let cursor_json = handler_outcome
                        .event_cursor
                        .as_ref()
                        .map(|cursor| {
                            serde_json::to_string(cursor)
                                .map_err(|error| StorageError::Invariant(error.to_string()))
                        })
                        .transpose()?;
                    let row = IdempotencyRow {
                        scope: scope_key.clone(),
                        idempotency_key: command.idempotency_key.clone(),
                        command_id: command.command_id.clone(),
                        command_kind: command.kind.as_str().to_string(),
                        payload_hash: payload_hash.clone(),
                        disposition: "accepted".to_string(),
                        committed_version: handler_outcome.committed_version,
                        event_cursor: cursor_json,
                        result: Some(result_json),
                        received_at: clock.now(),
                    };
                    CommandIdempotencyRepository.insert(tx, &row)?;
                    Ok(Outcome::Accepted(handler_outcome))
                }
                Err(error) => Err(StorageError::CommandRejected(error)),
            }
        });

        let result = match outcome {
            Ok(Outcome::Accepted(handler_outcome)) => {
                let events = handler_outcome.events.clone();
                Ok(CommandExecution {
                    receipt: self.accepted_receipt(
                        envelope,
                        handler_outcome,
                        ReceiptDisposition::Accepted,
                    ),
                    events,
                })
            }
            Ok(Outcome::Duplicate(row)) => Ok(CommandExecution {
                receipt: receipt_from_row(envelope, row, self.clock.now()),
                events: Vec::new(),
            }),
            Err(StorageError::CommandRejected(error)) => Ok(CommandExecution {
                receipt: rejected_receipt(envelope, error, self.clock.now()),
                events: Vec::new(),
            }),
            Err(other) => Err(other.to_runtime(envelope.correlation_id.as_str())),
        };

        if let Ok(execution) = &result {
            tracing::info!(
                component = "wind-command-runtime",
                event = "command.processed",
                correlation_id = %envelope.correlation_id,
                command_id = %envelope.command_id,
                workspace_id = %scope.workspace_id,
                session_id = %envelope
                    .payload
                    .get("session_id")
                    .and_then(|value| value.as_str())
                    .unwrap_or("-"),
                command_kind = %envelope.kind.as_str(),
                disposition = ?execution.receipt.disposition,
                committed_version = execution.receipt.committed_version
            );
        }
        result
    }

    fn accepted_receipt(
        &self,
        envelope: &CommandEnvelope,
        outcome: CommandOutcome,
        disposition: ReceiptDisposition,
    ) -> wind_contracts::CommandReceipt {
        wind_contracts::CommandReceipt {
            command_id: envelope.command_id.clone(),
            disposition,
            committed_version: outcome.committed_version,
            event_cursor: outcome.event_cursor,
            result: Some(outcome.result),
            error: None,
            received_at: self.clock.now(),
        }
    }
}

enum Outcome {
    Accepted(CommandOutcome),
    Duplicate(IdempotencyRow),
}

fn invalid_command(correlation_id: &wind_domain::CorrelationId, message: String) -> RuntimeError {
    RuntimeError::new(
        wind_domain::ErrorCode::InvalidCommand,
        message,
        correlation_id.as_str(),
    )
}

fn receipt_from_row(
    envelope: &CommandEnvelope,
    row: IdempotencyRow,
    received_at: wind_domain::Timestamp,
) -> wind_contracts::CommandReceipt {
    let result = row
        .result
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok());
    let event_cursor = row
        .event_cursor
        .as_deref()
        .and_then(|raw| serde_json::from_str::<EventCursor>(raw).ok());
    wind_contracts::CommandReceipt {
        command_id: envelope.command_id.clone(),
        disposition: ReceiptDisposition::Duplicate,
        committed_version: row.committed_version,
        event_cursor,
        result,
        error: None,
        received_at,
    }
}

fn rejected_receipt(
    envelope: &CommandEnvelope,
    error: RuntimeError,
    received_at: wind_domain::Timestamp,
) -> wind_contracts::CommandReceipt {
    let disposition = if error.code.category() == ErrorCategory::ConflictError {
        ReceiptDisposition::Conflict
    } else {
        ReceiptDisposition::Rejected
    };
    wind_contracts::CommandReceipt {
        command_id: envelope.command_id.clone(),
        disposition,
        committed_version: 0,
        event_cursor: None,
        result: None,
        error: Some(error),
        received_at,
    }
}
