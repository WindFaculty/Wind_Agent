//! Orchestration mailbox: send, FIFO batch delivery, acknowledgement, group
//! addresses and task progress notes (DOC-AUTO-005 · DES-ORCH-001, DES-ORCH-006).
//!
//! Design (agreed in PH06 step 0):
//! - `orch_deliveries` is the single source of truth for `delivered_ms` /
//!   `acknowledged_ms` per recipient mailbox. `orch_messages.delivered_ms` is
//!   the first delivery and `orch_messages.acknowledged_ms` exists only once
//!   every recipient acknowledged; both are derived columns updated inside the
//!   same transaction by [`recompute_message_times`].
//! - Group addresses (`@all`, `@idle`, `@<agent>`) expand **at send time** into
//!   concrete mailboxes stored in `orch_message_recipients(message_id, mailbox)`;
//!   `orch_messages.to` keeps the address the sender wrote. A mailbox has at
//!   most one open (unacknowledged) batch; receiving an open batch again
//!   returns the same batch (also after a host restart), acknowledging it
//!   removes it from the pending set.
//! - FIFO order per mailbox uses the monotonic insertion order
//!   (`orch_messages.rowid`), never `created_ms`, so two messages sent in the
//!   same millisecond keep their send order.

use std::collections::HashSet;

use rusqlite::{Connection, Transaction};
use windagent_orchestration_api::{
    OrchDispatch, OrchDispatchState, OrchMessage, OrchMessageKind, OrchTask, OrchWorkerState,
};
use windagent_types::{ErrorCode, OrchDispatchId, OrchMessageId, OrchRunId, OrchTaskId, SafeU64};

use crate::store::{
    OrchDeliveryRow, ack_batch_rows, batch_messages_for, fetch_orch_dispatch,
    fetch_orch_dispatches, fetch_orch_message, fetch_orch_run, fetch_orch_task,
    insert_orch_delivery_row, insert_orch_message_row, insert_orch_recipient_row,
    new_orch_message_id, open_batch_for, pending_for_mailbox, recompute_message_times, to_i64,
};
use crate::{OrchStore, StoreError};

/// Maximum number of characters accepted in a task progress note (`orch_note`).
pub const MAX_NOTE_CHARS: usize = 500;

/// Mailbox error carrying the protocol [`ErrorCode`] the RPC/tool layer maps
/// it to. Declared in this module so PH06 does not depend on `lifecycle.rs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailboxError {
    pub code: Box<ErrorCode>,
    pub message: String,
}

impl MailboxError {
    #[must_use]
    pub fn code(&self) -> &ErrorCode {
        &self.code
    }

    #[must_use]
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self {
            code: Box::new(ErrorCode::InvalidParams),
            message: message.into(),
        }
    }

    #[must_use]
    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            code: Box::new(ErrorCode::NotFound),
            message: message.into(),
        }
    }

    #[must_use]
    pub fn policy_denied(message: impl Into<String>) -> Self {
        Self {
            code: Box::new(ErrorCode::PolicyDenied),
            message: message.into(),
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Self {
            code: Box::new(ErrorCode::Internal),
            message: message.into(),
        }
    }
}

impl From<StoreError> for MailboxError {
    fn from(error: StoreError) -> Self {
        Self::internal(error.to_string())
    }
}

impl From<rusqlite::Error> for MailboxError {
    fn from(error: rusqlite::Error) -> Self {
        Self::internal(StoreError::from(error).to_string())
    }
}

impl std::fmt::Display for MailboxError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for MailboxError {}

/// `run:<run_id>` — the coordinator inbox of a run.
#[must_use]
pub fn run_mailbox(run_id: &OrchRunId) -> String {
    format!("run:{}", run_id.as_str())
}

/// `dispatch:<dispatch_id>` — the worker inbox of one dispatch.
#[must_use]
pub fn dispatch_mailbox(dispatch_id: &OrchDispatchId) -> String {
    format!("dispatch:{}", dispatch_id.as_str())
}

/// A message to send. `from` is `agent:<worker>`, `coordinator`, `human` or
/// `system` (host-generated only: escalation, stuck, ...; tool/RPC validators
/// must never accept `system` from a caller). `to` is `run:<id>`,
/// `dispatch:<id>`, `@all`, `@idle` or `@<agent>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendMessage {
    pub run_id: OrchRunId,
    pub from: String,
    /// Sender's dispatch when `from` is `agent:<worker>` (required); for the
    /// host `system` sender it optionally names the related dispatch (e.g.
    /// the dispatch that tripped the circuit breaker); must be `None` for
    /// `coordinator` / `human` senders.
    pub sender_dispatch_id: Option<OrchDispatchId>,
    pub to: String,
    pub kind: OrchMessageKind,
    pub subject: String,
    pub body: String,
    /// Original message of the thread (`question`, `approval`, …), same run.
    pub thread_id: Option<String>,
}

/// Runtime facts the durable tables cannot know: dispatches currently running
/// a turn (excluded from `@idle`). PH09 passes the live set; PH06/tests pass
/// the empty default.
#[derive(Debug, Clone, Copy, Default)]
pub struct SendOptions<'a> {
    pub busy_dispatches: &'a [OrchDispatchId],
}

/// One delivery batch returned to a mailbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryBatch {
    pub batch_id: String,
    pub mailbox: String,
    pub messages: Vec<OrchMessage>,
}

enum Target {
    Run(OrchRunId),
    Dispatch(OrchDispatchId),
    Group(GroupKind),
}

enum GroupKind {
    All,
    Idle,
    Agent(String),
}

fn parse_target(to: &str) -> Result<Target, MailboxError> {
    if to == "@all" {
        return Ok(Target::Group(GroupKind::All));
    }
    if to == "@idle" {
        return Ok(Target::Group(GroupKind::Idle));
    }
    if let Some(agent) = to.strip_prefix('@') {
        if agent.is_empty() || agent.chars().any(char::is_whitespace) {
            return Err(MailboxError::invalid_params(format!(
                "invalid group address {to:?}"
            )));
        }
        return Ok(Target::Group(GroupKind::Agent(agent.to_string())));
    }
    if let Some(id) = to.strip_prefix("run:") {
        if id.is_empty() {
            return Err(MailboxError::invalid_params("empty run mailbox id"));
        }
        return Ok(Target::Run(OrchRunId::from(id)));
    }
    if let Some(id) = to.strip_prefix("dispatch:") {
        if id.is_empty() {
            return Err(MailboxError::invalid_params("empty dispatch mailbox id"));
        }
        return Ok(Target::Dispatch(OrchDispatchId::from(id)));
    }
    Err(MailboxError::invalid_params(format!(
        "unknown mailbox address {to:?}"
    )))
}

/// Sends one message and expands its address into recipient mailboxes, all in
/// one transaction. Group addresses expand among the active dispatches of the
/// sender's run (excluding the sender's own dispatch); `worker_done` cannot be
/// sent to a group; a sender outside the run cannot address a group.
pub fn send_message(
    store: &OrchStore,
    draft: &SendMessage,
    options: &SendOptions<'_>,
    now_ms: SafeU64,
) -> Result<OrchMessage, MailboxError> {
    store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let outcome = send_message_tx(&tx, draft, options, now_ms);
        if outcome.is_ok() {
            tx.commit()?;
        }
        Ok(outcome)
    })?
}

/// Transaction-level body of [`send_message`] for callers that already own a
/// transaction (e.g. lifecycle escalation/stuck messages sent in the same
/// transaction as the state change). The caller commits `tx`; on error
/// nothing is written.
pub fn send_message_tx(
    tx: &Transaction<'_>,
    draft: &SendMessage,
    options: &SendOptions<'_>,
    now_ms: SafeU64,
) -> Result<OrchMessage, MailboxError> {
    let conn: &Connection = tx;
    if fetch_orch_run(conn, &draft.run_id)?.is_none() {
        return Err(MailboxError::not_found(format!(
            "run {} not found",
            draft.run_id
        )));
    }
    let from = draft.from.trim();
    let worker_sender = from.starts_with("agent:");
    let system_sender = from == "system";
    let sender_dispatch = if worker_sender {
        if from.len() <= "agent:".len() {
            return Err(MailboxError::invalid_params(
                "agent sender must name the worker after `agent:`",
            ));
        }
        let Some(dispatch_id) = draft.sender_dispatch_id.as_ref() else {
            return Err(MailboxError::invalid_params(
                "worker sender requires sender_dispatch_id",
            ));
        };
        let Some(dispatch) = fetch_orch_dispatch(conn, dispatch_id)? else {
            return Err(MailboxError::policy_denied(
                "sender dispatch is not in this run",
            ));
        };
        if dispatch.run_id != draft.run_id {
            return Err(MailboxError::policy_denied(
                "sender dispatch is not in this run",
            ));
        }
        let declared_agent = from.strip_prefix("agent:").unwrap_or_default();
        if dispatch.worker.agent != declared_agent {
            return Err(MailboxError::invalid_params(format!(
                "agent sender `{from}` does not match dispatch worker `{}`",
                dispatch.worker.agent
            )));
        }
        Some(dispatch_id.clone())
    } else if from == "coordinator" || from == "human" {
        if draft.sender_dispatch_id.is_some() {
            return Err(MailboxError::invalid_params(
                "coordinator/human sender must not pass sender_dispatch_id",
            ));
        }
        None
    } else if system_sender {
        match draft.sender_dispatch_id.as_ref() {
            None => None,
            Some(dispatch_id) => {
                let Some(dispatch) = fetch_orch_dispatch(conn, dispatch_id)? else {
                    return Err(MailboxError::policy_denied(
                        "sender dispatch is not in this run",
                    ));
                };
                if dispatch.run_id != draft.run_id {
                    return Err(MailboxError::policy_denied(
                        "sender dispatch is not in this run",
                    ));
                }
                Some(dispatch_id.clone())
            }
        }
    } else {
        return Err(MailboxError::invalid_params(
            "from must be agent:<worker>, coordinator, human or system",
        ));
    };
    // DES-ORCH-006: worker_done is only sent by a worker (`agent:<worker>`) or
    // by the host on the worker's behalf (`system`).
    if draft.kind == OrchMessageKind::WorkerDone && !(worker_sender || system_sender) {
        return Err(MailboxError::invalid_params(
            "worker_done must be sent by a worker (agent:<worker>) or the host (system)",
        ));
    }

    if let Some(thread_id) = &draft.thread_id {
        let Some(thread) = fetch_orch_message(conn, &OrchMessageId::from(thread_id.clone()))?
        else {
            return Err(MailboxError::not_found(format!(
                "thread message {thread_id} not found"
            )));
        };
        if thread.run_id != draft.run_id {
            return Err(MailboxError::invalid_params(
                "thread_id belongs to another run",
            ));
        }
    }

    let target = parse_target(draft.to.trim())?;
    let run_only_target = matches!(&target, Target::Run(_));
    let (recipients, target_dispatch) = match target {
        Target::Run(id) => {
            if id != draft.run_id {
                return Err(MailboxError::policy_denied(
                    "cannot address another run's mailbox",
                ));
            }
            (vec![run_mailbox(&draft.run_id)], None)
        }
        Target::Dispatch(id) => {
            let Some(dispatch) = fetch_orch_dispatch(conn, &id)? else {
                return Err(MailboxError::not_found(format!("dispatch {id} not found")));
            };
            if dispatch.run_id != draft.run_id {
                return Err(MailboxError::policy_denied(
                    "target dispatch is not in this run",
                ));
            }
            let mailbox = dispatch_mailbox(&id);
            (vec![mailbox], Some(id))
        }
        Target::Group(kind) => {
            if draft.kind == OrchMessageKind::WorkerDone {
                return Err(MailboxError::invalid_params(
                    "worker_done cannot be sent to a group address",
                ));
            }
            let dispatches = fetch_orch_dispatches(conn, &draft.run_id)?;
            let busy: HashSet<&OrchDispatchId> = options.busy_dispatches.iter().collect();
            let recipients = group_recipients(&dispatches, &kind, sender_dispatch.as_ref(), &busy);
            if recipients.is_empty() {
                return Err(MailboxError::invalid_params(format!(
                    "group address {} matches no active dispatch",
                    draft.to
                )));
            }
            (recipients, None)
        }
    };

    let message_dispatch_id = if worker_sender {
        sender_dispatch
    } else {
        target_dispatch.or(sender_dispatch)
    };
    // DES-ORCH-006: these kinds must carry a dispatch_id (sender or target
    // dispatch). The only exceptions are host `stuck` (not in this list) and
    // messages that only go to the Run mailbox from coordinator/human.
    const DISPATCH_REQUIRED_KINDS: &[OrchMessageKind] = &[
        OrchMessageKind::WorkerDone,
        OrchMessageKind::Question,
        OrchMessageKind::Answer,
        OrchMessageKind::Approval,
        OrchMessageKind::Escalation,
        OrchMessageKind::Status,
        OrchMessageKind::Gate,
    ];
    if message_dispatch_id.is_none() && DISPATCH_REQUIRED_KINDS.contains(&draft.kind) {
        let run_only_from_coordinator_or_human =
            (from == "coordinator" || from == "human") && run_only_target;
        if !run_only_from_coordinator_or_human {
            return Err(MailboxError::invalid_params(format!(
                "message kind {:?} requires a dispatch_id (sender or target dispatch)",
                draft.kind
            )));
        }
    }
    let message = OrchMessage {
        id: new_orch_message_id(),
        run_id: draft.run_id.clone(),
        dispatch_id: message_dispatch_id,
        kind: draft.kind,
        r#from: draft.from.clone(),
        to: draft.to.clone(),
        subject: draft.subject.clone(),
        body: draft.body.clone(),
        thread_id: draft.thread_id.clone(),
        created_ms: now_ms,
        delivered_ms: None,
        acknowledged_ms: None,
    };
    insert_orch_message_row(conn, &message)?;
    for mailbox in &recipients {
        insert_orch_recipient_row(conn, &message.id, mailbox)?;
    }
    Ok(message)
}

/// Expands a group address among the active dispatches (`pending` or
/// `dispatched`) of the run, excluding the sender's own dispatch mailbox.
fn group_recipients(
    dispatches: &[OrchDispatch],
    kind: &GroupKind,
    sender_dispatch: Option<&OrchDispatchId>,
    busy: &HashSet<&OrchDispatchId>,
) -> Vec<String> {
    let mut recipients = Vec::new();
    for dispatch in dispatches {
        if !matches!(
            dispatch.state,
            OrchDispatchState::Pending | OrchDispatchState::Dispatched
        ) {
            continue;
        }
        if sender_dispatch == Some(&dispatch.id) {
            continue;
        }
        let matches = match kind {
            GroupKind::All => true,
            GroupKind::Idle => {
                dispatch.worker.state == OrchWorkerState::Ready && !busy.contains(&dispatch.id)
            }
            GroupKind::Agent(agent) => dispatch.worker.agent == *agent,
        };
        if matches {
            recipients.push(dispatch_mailbox(&dispatch.id));
        }
    }
    recipients
}

/// Returns the mailbox's open (unacknowledged) batch if one exists, otherwise
/// creates a new FIFO batch from the pending messages (optionally capped at
/// `max_messages`). `Some(0)` creates nothing and returns `None`. An empty
/// pending set returns `None` without creating a batch.
pub fn receive_batch(
    store: &OrchStore,
    mailbox: &str,
    max_messages: Option<usize>,
    now_ms: SafeU64,
) -> Result<Option<DeliveryBatch>, MailboxError> {
    store.with_conn(|conn| Ok(receive_batch_tx(conn, mailbox, max_messages, now_ms)))?
}

fn receive_batch_tx(
    conn: &Connection,
    mailbox: &str,
    max_messages: Option<usize>,
    now_ms: SafeU64,
) -> Result<Option<DeliveryBatch>, MailboxError> {
    if mailbox.trim().is_empty() {
        return Err(MailboxError::invalid_params("mailbox must not be empty"));
    }
    let tx = conn.unchecked_transaction()?;
    if let Some((batch_id, messages)) = open_batch_for(&tx, mailbox)? {
        tx.commit()?;
        return Ok(Some(DeliveryBatch {
            batch_id,
            mailbox: mailbox.to_string(),
            messages,
        }));
    }
    let pending = pending_for_mailbox(&tx, mailbox, max_messages)?;
    if pending.is_empty() {
        tx.commit()?;
        return Ok(None);
    }
    let batch_id = format!("batch_{}", uuid::Uuid::new_v4());
    for message in &pending {
        insert_orch_delivery_row(
            &tx,
            &OrchDeliveryRow {
                batch_id: batch_id.clone(),
                message_id: message.id.clone(),
                mailbox: mailbox.to_string(),
                delivered_ms: now_ms,
                acknowledged_ms: None,
            },
        )?;
        recompute_message_times(&tx, &message.id)?;
    }
    tx.commit()?;
    Ok(Some(DeliveryBatch {
        batch_id,
        mailbox: mailbox.to_string(),
        messages: pending,
    }))
}

/// Acknowledges every row of the mailbox's batch (keeping the first
/// acknowledgement timestamp) and recomputes the derived message columns.
/// Acknowledging an already acknowledged batch is an idempotent no-op.
pub fn ack_batch(
    store: &OrchStore,
    mailbox: &str,
    batch_id: &str,
    now_ms: SafeU64,
) -> Result<DeliveryBatch, MailboxError> {
    store.with_conn(|conn| Ok(ack_batch_tx(conn, mailbox, batch_id, now_ms)))?
}

fn ack_batch_tx(
    conn: &Connection,
    mailbox: &str,
    batch_id: &str,
    now_ms: SafeU64,
) -> Result<DeliveryBatch, MailboxError> {
    let tx = conn.unchecked_transaction()?;
    let rows = ack_batch_rows(&tx, mailbox, batch_id, now_ms)?;
    if rows == 0 {
        return Err(MailboxError::not_found(format!(
            "batch {batch_id} not found for mailbox {mailbox}"
        )));
    }
    let messages = batch_messages_for(&tx, mailbox, batch_id)?;
    for message in &messages {
        recompute_message_times(&tx, &message.id)?;
    }
    // Reload after recomputing so the returned DTO carries the derived
    // `acknowledged_ms` of `orch_messages`.
    let messages = batch_messages_for(&tx, mailbox, batch_id)?;
    tx.commit()?;
    Ok(DeliveryBatch {
        batch_id: batch_id.to_string(),
        mailbox: mailbox.to_string(),
        messages,
    })
}

/// Stores a progress note (≤ [`MAX_NOTE_CHARS`] characters) on a task without
/// creating a message; an empty note clears it. Returns the updated task.
pub fn set_task_note(
    store: &OrchStore,
    task_id: &OrchTaskId,
    note: &str,
    now_ms: SafeU64,
) -> Result<OrchTask, MailboxError> {
    store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let outcome = set_task_note_tx(&tx, task_id, note, now_ms);
        if outcome.is_ok() {
            tx.commit()?;
        }
        Ok(outcome)
    })?
}

/// Transaction-level body of [`set_task_note`] (callers that own a receipt
/// transaction, e.g. the worker service `orch_note` receipt).
pub fn set_task_note_tx(
    tx: &Transaction<'_>,
    task_id: &OrchTaskId,
    note: &str,
    now_ms: SafeU64,
) -> Result<OrchTask, MailboxError> {
    if note.chars().count() > MAX_NOTE_CHARS {
        return Err(MailboxError::invalid_params(format!(
            "progress note exceeds {MAX_NOTE_CHARS} characters"
        )));
    }
    // PH17 card status: a leading `[status:<state>]` prefix is validated here
    // and stored verbatim inside the note (no separate column/protocol field).
    if let Some(rest) = note.strip_prefix("[status:") {
        let Some(end) = rest.find(']') else {
            return Err(MailboxError::invalid_params(
                "card status prefix must be [status:<state>]",
            ));
        };
        let value = &rest[..end];
        if !matches!(value, "todo" | "in-progress" | "in-review" | "completed") {
            return Err(MailboxError::invalid_params(format!(
                "unknown card status {value:?}; use todo, in-progress, in-review or completed"
            )));
        }
    }
    let Some(mut task) = fetch_orch_task(tx, task_id)? else {
        return Err(MailboxError::not_found(format!("task {task_id} not found")));
    };
    let stored = if note.is_empty() { None } else { Some(note) };
    tx.execute(
        "UPDATE orch_tasks SET note=?2, updated_ms=?3 WHERE id=?1",
        rusqlite::params![task_id.as_str(), stored, to_i64(now_ms)],
    )?;
    task.note = stored.map(str::to_string);
    task.updated_ms = now_ms;
    Ok(task)
}

#[cfg(test)]
mod tests;
