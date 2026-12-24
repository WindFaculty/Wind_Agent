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

use crate::work::orchestration::{
    OrchDeliveryRow, ack_batch_rows, batch_messages_for, fetch_orch_dispatch,
    fetch_orch_dispatches, fetch_orch_message, fetch_orch_run, fetch_orch_task,
    insert_orch_delivery_row, insert_orch_message_row, insert_orch_recipient_row,
    new_orch_message_id, open_batch_for, pending_for_mailbox, recompute_message_times, to_i64,
};
use crate::work::{StoreError, WorkStore};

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
    store: &WorkStore,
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
pub(crate) fn send_message_tx(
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
    store: &WorkStore,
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
    store: &WorkStore,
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
    store: &WorkStore,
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
pub(crate) fn set_task_note_tx(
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
mod tests {
    use tempfile::TempDir;
    use tempfile::tempdir;
    use windagent_orchestration_api::{OrchIsolation, OrchRun, OrchTaskState, OrchWorker};
    use windagent_types::SessionId;

    use super::*;

    fn open_store() -> (WorkStore, TempDir) {
        let dir = tempdir().unwrap();
        let store = WorkStore::open(&dir.path().join("scheduler.sqlite")).unwrap();
        (store, dir)
    }

    fn insert_run(store: &WorkStore, id: &str) -> OrchRunId {
        let run_id = OrchRunId::from(id);
        store
            .insert_orch_run(&OrchRun {
                id: run_id.clone(),
                objective: "mailbox test".to_string(),
                coordinator_session_id: SessionId::from("sess-coord"),
                created_ms: SafeU64::new(1_000),
                updated_ms: SafeU64::new(1_000),
            })
            .unwrap();
        run_id
    }

    fn make_task(run_id: &OrchRunId, id: &str) -> OrchTask {
        OrchTask {
            id: OrchTaskId::from(id),
            run_id: run_id.clone(),
            kind: Default::default(),
            parent_id: None,
            title: format!("Task {id}"),
            spec: "spec".to_string(),
            deps: Vec::new(),
            state: OrchTaskState::Ready,
            result: None,
            note: None,
            attempt: SafeU64::new(0),
            created_ms: SafeU64::new(100),
            updated_ms: SafeU64::new(100),
        }
    }

    fn insert_dispatch(
        store: &WorkStore,
        run_id: &OrchRunId,
        id: &str,
        state: OrchDispatchState,
        worker_state: OrchWorkerState,
        agent: &str,
    ) -> OrchDispatchId {
        let dispatch_id = OrchDispatchId::from(id);
        store
            .insert_orch_dispatch(&OrchDispatch {
                id: dispatch_id.clone(),
                run_id: run_id.clone(),
                task_id: OrchTaskId::from("task_any"),
                retry_of: None,
                state,
                worker: OrchWorker {
                    agent: agent.to_string(),
                    model_ref: None,
                    effort: None,
                    kind: None,
                    isolation: OrchIsolation::Shared,
                    worktree_id: None,
                    session_id: None,
                    state: worker_state,
                    last_error: None,
                },
                depth: SafeU64::new(0),
                outcome: None,
                summary: None,
                files_modified: Vec::new(),
                changeset_id: None,
                created_ms: SafeU64::new(100),
                updated_ms: SafeU64::new(100),
            })
            .unwrap();
        dispatch_id
    }

    fn coordinator_send(
        run_id: &OrchRunId,
        to: &str,
        kind: OrchMessageKind,
        subject: &str,
    ) -> SendMessage {
        SendMessage {
            run_id: run_id.clone(),
            from: "coordinator".to_string(),
            sender_dispatch_id: None,
            to: to.to_string(),
            kind,
            subject: subject.to_string(),
            body: format!("body of {subject}"),
            thread_id: None,
        }
    }

    fn worker_send(
        run_id: &OrchRunId,
        sender: &OrchDispatchId,
        agent: &str,
        to: &str,
        kind: OrchMessageKind,
        subject: &str,
    ) -> SendMessage {
        SendMessage {
            run_id: run_id.clone(),
            from: format!("agent:{agent}"),
            sender_dispatch_id: Some(sender.clone()),
            to: to.to_string(),
            kind,
            subject: subject.to_string(),
            body: format!("body of {subject}"),
            thread_id: None,
        }
    }

    fn subjects(batch: &DeliveryBatch) -> Vec<&str> {
        batch
            .messages
            .iter()
            .map(|message| message.subject.as_str())
            .collect()
    }

    #[test]
    fn fifo_order_follows_send_order_even_with_the_same_created_ms() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_1");
        let dispatch = insert_dispatch(
            &store,
            &run_id,
            "disp_1",
            OrchDispatchState::Dispatched,
            OrchWorkerState::Ready,
            "internal",
        );
        let mailbox = dispatch_mailbox(&dispatch);
        let now = SafeU64::new(5_000);
        let first = send_message(
            &store,
            &coordinator_send(&run_id, &mailbox, OrchMessageKind::Status, "first"),
            &SendOptions::default(),
            now,
        )
        .unwrap();
        let second = send_message(
            &store,
            &coordinator_send(&run_id, &mailbox, OrchMessageKind::Status, "second"),
            &SendOptions::default(),
            now,
        )
        .unwrap();
        let third = send_message(
            &store,
            &coordinator_send(&run_id, &mailbox, OrchMessageKind::Status, "third"),
            &SendOptions::default(),
            now,
        )
        .unwrap();
        assert_eq!(first.created_ms, second.created_ms);
        assert_eq!(second.created_ms, third.created_ms);

        let batch = receive_batch(&store, &mailbox, None, SafeU64::new(6_000))
            .unwrap()
            .expect("batch");
        assert_eq!(subjects(&batch), vec!["first", "second", "third"]);
        assert_eq!(
            batch
                .messages
                .iter()
                .map(|m| m.id.clone())
                .collect::<Vec<_>>(),
            vec![first.id.clone(), second.id.clone(), third.id.clone()]
        );
        ack_batch(&store, &mailbox, &batch.batch_id, SafeU64::new(6_100)).unwrap();

        // New messages sent in the same millisecond keep their order too.
        send_message(
            &store,
            &coordinator_send(&run_id, &mailbox, OrchMessageKind::Status, "fourth"),
            &SendOptions::default(),
            now,
        )
        .unwrap();
        send_message(
            &store,
            &coordinator_send(&run_id, &mailbox, OrchMessageKind::Status, "fifth"),
            &SendOptions::default(),
            now,
        )
        .unwrap();
        let next = receive_batch(&store, &mailbox, None, SafeU64::new(7_000))
            .unwrap()
            .expect("second batch");
        assert_eq!(subjects(&next), vec!["fourth", "fifth"]);
    }

    #[test]
    fn acked_batch_is_never_redelivered_and_ack_is_idempotent() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_1");
        let dispatch = insert_dispatch(
            &store,
            &run_id,
            "disp_1",
            OrchDispatchState::Dispatched,
            OrchWorkerState::Ready,
            "internal",
        );
        let mailbox = dispatch_mailbox(&dispatch);
        send_message(
            &store,
            &coordinator_send(&run_id, &mailbox, OrchMessageKind::Status, "one"),
            &SendOptions::default(),
            SafeU64::new(1_000),
        )
        .unwrap();
        let batch = receive_batch(&store, &mailbox, None, SafeU64::new(2_000))
            .unwrap()
            .expect("batch");
        assert_eq!(subjects(&batch), vec!["one"]);
        let acked = ack_batch(&store, &mailbox, &batch.batch_id, SafeU64::new(2_100)).unwrap();
        assert_eq!(acked.messages[0].acknowledged_ms, Some(SafeU64::new(2_100)));
        assert!(
            receive_batch(&store, &mailbox, None, SafeU64::new(2_200))
                .unwrap()
                .is_none(),
            "an acknowledged batch must not come back"
        );
        // Acking again keeps the first acknowledgement timestamp.
        let again = ack_batch(&store, &mailbox, &batch.batch_id, SafeU64::new(9_000)).unwrap();
        assert_eq!(again.messages[0].acknowledged_ms, Some(SafeU64::new(2_100)));
        let stored = store
            .get_orch_message(&batch.messages[0].id)
            .unwrap()
            .unwrap();
        assert_eq!(stored.acknowledged_ms, Some(SafeU64::new(2_100)));
        // A new message starts a new batch with only that message.
        send_message(
            &store,
            &coordinator_send(&run_id, &mailbox, OrchMessageKind::Status, "two"),
            &SendOptions::default(),
            SafeU64::new(3_000),
        )
        .unwrap();
        let next = receive_batch(&store, &mailbox, None, SafeU64::new(3_100))
            .unwrap()
            .expect("next batch");
        assert_ne!(next.batch_id, batch.batch_id);
        assert_eq!(subjects(&next), vec!["two"]);
    }

    #[test]
    fn unacked_batch_is_redelivered_after_reopening_the_db() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("scheduler.sqlite");
        let store = WorkStore::open(&path).unwrap();
        let run_id = insert_run(&store, "run_1");
        let dispatch = insert_dispatch(
            &store,
            &run_id,
            "disp_1",
            OrchDispatchState::Dispatched,
            OrchWorkerState::Ready,
            "internal",
        );
        let mailbox = dispatch_mailbox(&dispatch);
        send_message(
            &store,
            &coordinator_send(&run_id, &mailbox, OrchMessageKind::Status, "one"),
            &SendOptions::default(),
            SafeU64::new(1_000),
        )
        .unwrap();
        let batch = receive_batch(&store, &mailbox, None, SafeU64::new(2_000))
            .unwrap()
            .expect("batch");
        drop(store);

        let reopened = WorkStore::open(&path).unwrap();
        let again = receive_batch(&reopened, &mailbox, None, SafeU64::new(3_000))
            .unwrap()
            .expect("redelivered batch");
        assert_eq!(again.batch_id, batch.batch_id);
        assert_eq!(subjects(&again), vec!["one"]);
        assert_eq!(again.messages[0].delivered_ms, Some(SafeU64::new(2_000)));
        assert_eq!(
            reopened.list_orch_deliveries(&mailbox).unwrap().len(),
            1,
            "redelivery reuses the open batch rows"
        );
        ack_batch(&reopened, &mailbox, &again.batch_id, SafeU64::new(3_100)).unwrap();
        assert!(
            receive_batch(&reopened, &mailbox, None, SafeU64::new(3_200))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn worker_done_to_group_is_rejected() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_1");
        let sender = insert_dispatch(
            &store,
            &run_id,
            "disp_a",
            OrchDispatchState::Dispatched,
            OrchWorkerState::Ready,
            "internal",
        );
        insert_dispatch(
            &store,
            &run_id,
            "disp_b",
            OrchDispatchState::Dispatched,
            OrchWorkerState::Ready,
            "codex",
        );
        for to in ["@all", "@idle", "@codex"] {
            let error = send_message(
                &store,
                &worker_send(
                    &run_id,
                    &sender,
                    "internal",
                    to,
                    OrchMessageKind::WorkerDone,
                    "done",
                ),
                &SendOptions::default(),
                SafeU64::new(1_000),
            )
            .unwrap_err();
            assert_eq!(error.code(), &ErrorCode::InvalidParams, "to={to}");
        }
        // Coordinator worker_done to a group is rejected as well.
        let error = send_message(
            &store,
            &coordinator_send(&run_id, "@all", OrchMessageKind::WorkerDone, "done"),
            &SendOptions::default(),
            SafeU64::new(1_000),
        )
        .unwrap_err();
        assert_eq!(error.code(), &ErrorCode::InvalidParams);
    }

    #[test]
    fn sender_outside_run_cannot_send_to_group() {
        let (store, _dir) = open_store();
        let run_1 = insert_run(&store, "run_1");
        let run_2 = insert_run(&store, "run_2");
        let foreign_dispatch = insert_dispatch(
            &store,
            &run_1,
            "disp_foreign",
            OrchDispatchState::Dispatched,
            OrchWorkerState::Ready,
            "internal",
        );
        insert_dispatch(
            &store,
            &run_2,
            "disp_target",
            OrchDispatchState::Dispatched,
            OrchWorkerState::Ready,
            "internal",
        );
        let error = send_message(
            &store,
            &worker_send(
                &run_2,
                &foreign_dispatch,
                "internal",
                "@all",
                OrchMessageKind::Status,
                "cross run",
            ),
            &SendOptions::default(),
            SafeU64::new(1_000),
        )
        .unwrap_err();
        assert_eq!(error.code(), &ErrorCode::PolicyDenied);
        // The foreign dispatch is rejected for direct targets too.
        let error = send_message(
            &store,
            &worker_send(
                &run_2,
                &foreign_dispatch,
                "internal",
                "run:run_2",
                OrchMessageKind::Question,
                "cross run",
            ),
            &SendOptions::default(),
            SafeU64::new(1_000),
        )
        .unwrap_err();
        assert_eq!(error.code(), &ErrorCode::PolicyDenied);
    }

    #[test]
    fn group_addresses_expand_within_the_run_and_exclude_the_sender() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_1");
        let a = insert_dispatch(
            &store,
            &run_id,
            "disp_a",
            OrchDispatchState::Dispatched,
            OrchWorkerState::Ready,
            "internal",
        );
        let b = insert_dispatch(
            &store,
            &run_id,
            "disp_b",
            OrchDispatchState::Dispatched,
            OrchWorkerState::Ready,
            "codex",
        );
        let c = insert_dispatch(
            &store,
            &run_id,
            "disp_c",
            OrchDispatchState::Pending,
            OrchWorkerState::Starting,
            "codex",
        );
        let d = insert_dispatch(
            &store,
            &run_id,
            "disp_d",
            OrchDispatchState::Completed,
            OrchWorkerState::Succeeded,
            "internal",
        );
        let e = insert_dispatch(
            &store,
            &run_id,
            "disp_e",
            OrchDispatchState::Dispatched,
            OrchWorkerState::Ready,
            "internal",
        );
        let f = insert_dispatch(
            &store,
            &run_id,
            "disp_f",
            OrchDispatchState::Dispatched,
            OrchWorkerState::Stopping,
            "codex",
        );
        // Extra dispatch used only as the host sender of group broadcasts
        // (DES-ORCH-006 requires a dispatch_id on status mail; the host
        // `system` sender names the related dispatch).
        let g = insert_dispatch(
            &store,
            &run_id,
            "disp_g",
            OrchDispatchState::Dispatched,
            OrchWorkerState::Ready,
            "internal",
        );
        let boxes = [&a, &b, &c, &d, &e, &f].map(dispatch_mailbox);
        let group_send = |to: &str, subject: &str| {
            let mut draft = coordinator_send(&run_id, to, OrchMessageKind::Status, subject);
            draft.from = "system".to_string();
            draft.sender_dispatch_id = Some(g.clone());
            draft
        };

        // @all from the host: active dispatches A, B, C, E, F (not D, not the
        // sender G).
        let all = send_message(
            &store,
            &group_send("@all", "all"),
            &SendOptions::default(),
            SafeU64::new(1_000),
        )
        .unwrap();
        assert_eq!(all.to, "@all");
        assert_eq!(all.dispatch_id, Some(g.clone()));
        let got: Vec<bool> = boxes
            .iter()
            .map(|mailbox| {
                receive_batch(&store, mailbox, None, SafeU64::new(2_000))
                    .unwrap()
                    .is_some()
            })
            .collect();
        assert_eq!(got, vec![true, true, true, false, true, true]);
        for (index, mailbox) in boxes.iter().enumerate() {
            if got[index] {
                let batch = receive_batch(&store, mailbox, None, SafeU64::new(2_000))
                    .unwrap()
                    .unwrap();
                ack_batch(&store, mailbox, &batch.batch_id, SafeU64::new(2_100)).unwrap();
            }
        }

        // @idle with E busy: only A and B (C starting, F stopping, D inactive).
        let idle = send_message(
            &store,
            &group_send("@idle", "idle"),
            &SendOptions {
                busy_dispatches: std::slice::from_ref(&e),
            },
            SafeU64::new(3_000),
        )
        .unwrap();
        assert_eq!(idle.to, "@idle");
        let got: Vec<bool> = boxes
            .iter()
            .map(|mailbox| {
                receive_batch(&store, mailbox, None, SafeU64::new(3_100))
                    .unwrap()
                    .is_some()
            })
            .collect();
        assert_eq!(got, vec![true, true, false, false, false, false]);
        for (index, mailbox) in boxes.iter().enumerate() {
            if got[index] {
                let batch = receive_batch(&store, mailbox, None, SafeU64::new(3_100))
                    .unwrap()
                    .unwrap();
                assert_eq!(subjects(&batch), vec!["idle"]);
                ack_batch(&store, mailbox, &batch.batch_id, SafeU64::new(3_200)).unwrap();
            }
        }

        // @codex: active codex dispatches B, C, F.
        let codex = send_message(
            &store,
            &group_send("@codex", "codex"),
            &SendOptions::default(),
            SafeU64::new(4_000),
        )
        .unwrap();
        assert_eq!(codex.to, "@codex");
        let got: Vec<bool> = boxes
            .iter()
            .map(|mailbox| {
                receive_batch(&store, mailbox, None, SafeU64::new(4_100))
                    .unwrap()
                    .is_some()
            })
            .collect();
        assert_eq!(got, vec![false, true, true, false, false, true]);
        for (index, mailbox) in boxes.iter().enumerate() {
            if got[index] {
                let batch = receive_batch(&store, mailbox, None, SafeU64::new(4_100))
                    .unwrap()
                    .unwrap();
                ack_batch(&store, mailbox, &batch.batch_id, SafeU64::new(4_200)).unwrap();
            }
        }

        // Worker A sends to @all: its own dispatch mailbox is excluded.
        let broadcast = send_message(
            &store,
            &worker_send(
                &run_id,
                &a,
                "internal",
                "@all",
                OrchMessageKind::Status,
                "from worker",
            ),
            &SendOptions::default(),
            SafeU64::new(5_000),
        )
        .unwrap();
        assert_eq!(broadcast.dispatch_id, Some(a.clone()));
        let got: Vec<bool> = boxes
            .iter()
            .map(|mailbox| {
                receive_batch(&store, mailbox, None, SafeU64::new(5_100))
                    .unwrap()
                    .is_some()
            })
            .collect();
        assert_eq!(got, vec![false, true, true, false, true, true]);

        // A group that matches nobody is rejected instead of leaving an
        // unreadable message behind.
        let lonely = insert_run(&store, "run_2");
        insert_dispatch(
            &store,
            &lonely,
            "disp_only",
            OrchDispatchState::Dispatched,
            OrchWorkerState::Starting,
            "internal",
        );
        let error = send_message(
            &store,
            &coordinator_send(&lonely, "@idle", OrchMessageKind::Status, "nobody"),
            &SendOptions::default(),
            SafeU64::new(6_000),
        )
        .unwrap_err();
        assert_eq!(error.code(), &ErrorCode::InvalidParams);
    }

    #[test]
    fn batch_size_limit_splits_pending_messages() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_1");
        let dispatch = insert_dispatch(
            &store,
            &run_id,
            "disp_1",
            OrchDispatchState::Dispatched,
            OrchWorkerState::Ready,
            "internal",
        );
        let mailbox = dispatch_mailbox(&dispatch);
        for subject in ["one", "two", "three"] {
            send_message(
                &store,
                &coordinator_send(&run_id, &mailbox, OrchMessageKind::Status, subject),
                &SendOptions::default(),
                SafeU64::new(1_000),
            )
            .unwrap();
        }
        assert!(
            receive_batch(&store, &mailbox, Some(0), SafeU64::new(1_500))
                .unwrap()
                .is_none(),
            "a zero limit creates no batch"
        );
        let first = receive_batch(&store, &mailbox, Some(2), SafeU64::new(2_000))
            .unwrap()
            .expect("first batch");
        assert_eq!(subjects(&first), vec!["one", "two"]);
        // The open batch is returned whole regardless of the new limit.
        let open = receive_batch(&store, &mailbox, Some(1), SafeU64::new(2_050))
            .unwrap()
            .expect("open batch");
        assert_eq!(open.batch_id, first.batch_id);
        assert_eq!(subjects(&open), vec!["one", "two"]);
        ack_batch(&store, &mailbox, &first.batch_id, SafeU64::new(2_100)).unwrap();
        let second = receive_batch(&store, &mailbox, Some(2), SafeU64::new(2_200))
            .unwrap()
            .expect("second batch");
        assert_eq!(subjects(&second), vec!["three"]);
        ack_batch(&store, &mailbox, &second.batch_id, SafeU64::new(2_300)).unwrap();
        assert!(
            receive_batch(&store, &mailbox, Some(2), SafeU64::new(2_400))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn derived_message_times_follow_deliveries_across_recipients() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_1");
        let a = insert_dispatch(
            &store,
            &run_id,
            "disp_a",
            OrchDispatchState::Dispatched,
            OrchWorkerState::Ready,
            "internal",
        );
        let b = insert_dispatch(
            &store,
            &run_id,
            "disp_b",
            OrchDispatchState::Dispatched,
            OrchWorkerState::Ready,
            "codex",
        );
        let sender = insert_dispatch(
            &store,
            &run_id,
            "disp_sender",
            OrchDispatchState::Dispatched,
            OrchWorkerState::Ready,
            "internal",
        );
        let message = send_message(
            &store,
            &worker_send(
                &run_id,
                &sender,
                "internal",
                "@all",
                OrchMessageKind::Status,
                "both",
            ),
            &SendOptions::default(),
            SafeU64::new(1_000),
        )
        .unwrap();
        assert_eq!(message.delivered_ms, None);
        assert_eq!(message.acknowledged_ms, None);

        let box_a = dispatch_mailbox(&a);
        let box_b = dispatch_mailbox(&b);
        let batch_a = receive_batch(&store, &box_a, None, SafeU64::new(2_000))
            .unwrap()
            .unwrap();
        let stored = store.get_orch_message(&message.id).unwrap().unwrap();
        assert_eq!(stored.delivered_ms, Some(SafeU64::new(2_000)));
        assert_eq!(stored.acknowledged_ms, None);
        assert_eq!(
            store.list_orch_messages(&run_id, true).unwrap().len(),
            1,
            "still unread while one recipient has not acknowledged"
        );

        ack_batch(&store, &box_a, &batch_a.batch_id, SafeU64::new(2_100)).unwrap();
        let stored = store.get_orch_message(&message.id).unwrap().unwrap();
        assert_eq!(stored.acknowledged_ms, None);

        let batch_b = receive_batch(&store, &box_b, None, SafeU64::new(3_000))
            .unwrap()
            .unwrap();
        let stored = store.get_orch_message(&message.id).unwrap().unwrap();
        assert_eq!(
            stored.delivered_ms,
            Some(SafeU64::new(2_000)),
            "delivered_ms is the first delivery"
        );
        assert_eq!(stored.acknowledged_ms, None);

        ack_batch(&store, &box_b, &batch_b.batch_id, SafeU64::new(3_100)).unwrap();
        let stored = store.get_orch_message(&message.id).unwrap().unwrap();
        assert_eq!(stored.acknowledged_ms, Some(SafeU64::new(3_100)));
        assert!(store.list_orch_messages(&run_id, true).unwrap().is_empty());
        assert_eq!(store.list_orch_messages(&run_id, false).unwrap().len(), 1);
    }

    #[test]
    fn progress_note_updates_task_without_creating_messages() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_1");
        let task = make_task(&run_id, "task_1");
        store.insert_orch_task(&task).unwrap();

        let note = "ế".repeat(MAX_NOTE_CHARS);
        let updated = set_task_note(&store, &task.id, &note, SafeU64::new(2_000)).unwrap();
        assert_eq!(updated.note.as_deref(), Some(note.as_str()));
        assert_eq!(updated.updated_ms, SafeU64::new(2_000));
        let stored = store.get_orch_task(&task.id).unwrap().unwrap();
        assert_eq!(stored.note.as_deref(), Some(note.as_str()));
        assert_eq!(stored.updated_ms, SafeU64::new(2_000));

        let too_long = "a".repeat(MAX_NOTE_CHARS + 1);
        let error = set_task_note(&store, &task.id, &too_long, SafeU64::new(2_500)).unwrap_err();
        assert_eq!(error.code(), &ErrorCode::InvalidParams);
        let stored = store.get_orch_task(&task.id).unwrap().unwrap();
        assert_eq!(stored.note.as_deref(), Some(note.as_str()));
        assert_eq!(stored.updated_ms, SafeU64::new(2_000));

        let cleared = set_task_note(&store, &task.id, "", SafeU64::new(3_000)).unwrap();
        assert_eq!(cleared.note, None);
        // PH17 card status prefix is validated and stored verbatim in the note.
        for status in ["todo", "in-progress", "in-review", "completed"] {
            let prefixed = format!("[status:{status}] đang làm");
            let updated = set_task_note(&store, &task.id, &prefixed, SafeU64::new(3_100)).unwrap();
            assert_eq!(updated.note.as_deref(), Some(prefixed.as_str()));
        }
        for bad in ["[status:bogus] x", "[status:in_progress] x", "[status:todo"] {
            let error = set_task_note(&store, &task.id, bad, SafeU64::new(3_200)).unwrap_err();
            assert_eq!(error.code(), &ErrorCode::InvalidParams, "{bad}");
        }
        let stored = store.get_orch_task(&task.id).unwrap().unwrap();
        assert_eq!(stored.note.as_deref(), Some("[status:completed] đang làm"));
        let error = set_task_note(
            &store,
            &OrchTaskId::from("task_missing"),
            "x",
            SafeU64::new(3_000),
        )
        .unwrap_err();
        assert_eq!(error.code(), &ErrorCode::NotFound);

        let (messages, recipients): (i64, i64) = store
            .with_conn(|conn| {
                Ok((
                    conn.query_row("SELECT COUNT(*) FROM orch_messages", [], |row| row.get(0))?,
                    conn.query_row("SELECT COUNT(*) FROM orch_message_recipients", [], |row| {
                        row.get(0)
                    })?,
                ))
            })
            .unwrap();
        assert_eq!((messages, recipients), (0, 0));
    }

    #[test]
    fn thread_and_direct_target_validation() {
        let (store, _dir) = open_store();
        let run_1 = insert_run(&store, "run_1");
        let run_2 = insert_run(&store, "run_2");
        let a = insert_dispatch(
            &store,
            &run_1,
            "disp_a",
            OrchDispatchState::Dispatched,
            OrchWorkerState::Ready,
            "internal",
        );
        let other = insert_dispatch(
            &store,
            &run_2,
            "disp_other",
            OrchDispatchState::Dispatched,
            OrchWorkerState::Ready,
            "internal",
        );
        let question = send_message(
            &store,
            &worker_send(
                &run_1,
                &a,
                "internal",
                "run:run_1",
                OrchMessageKind::Question,
                "question",
            ),
            &SendOptions::default(),
            SafeU64::new(1_000),
        )
        .unwrap();
        assert_eq!(question.dispatch_id, Some(a.clone()));
        assert_eq!(question.to, "run:run_1");

        // Valid answer on the same run with thread_id.
        let mut answer = SendMessage {
            thread_id: Some(question.id.as_str().to_string()),
            ..coordinator_send(
                &run_1,
                &dispatch_mailbox(&a),
                OrchMessageKind::Answer,
                "answer",
            )
        };
        let sent = send_message(
            &store,
            &answer,
            &SendOptions::default(),
            SafeU64::new(1_100),
        )
        .unwrap();
        assert_eq!(sent.dispatch_id, Some(a.clone()));
        assert_eq!(sent.thread_id.as_deref(), Some(question.id.as_str()));

        // Thread from another run / missing thread.
        answer.thread_id = Some("msg_missing".to_string());
        assert_eq!(
            send_message(
                &store,
                &answer,
                &SendOptions::default(),
                SafeU64::new(1_200)
            )
            .unwrap_err()
            .code(),
            &ErrorCode::NotFound
        );
        let foreign = send_message(
            &store,
            &coordinator_send(
                &run_2,
                &dispatch_mailbox(&other),
                OrchMessageKind::Status,
                "foreign",
            ),
            &SendOptions::default(),
            SafeU64::new(1_300),
        )
        .unwrap();
        answer.thread_id = Some(foreign.id.as_str().to_string());
        assert_eq!(
            send_message(
                &store,
                &answer,
                &SendOptions::default(),
                SafeU64::new(1_400)
            )
            .unwrap_err()
            .code(),
            &ErrorCode::InvalidParams
        );

        // Cross-run and missing direct targets.
        let error = send_message(
            &store,
            &coordinator_send(&run_1, "run:run_2", OrchMessageKind::Status, "x"),
            &SendOptions::default(),
            SafeU64::new(1_500),
        )
        .unwrap_err();
        assert_eq!(error.code(), &ErrorCode::PolicyDenied);
        let error = send_message(
            &store,
            &coordinator_send(
                &run_1,
                &dispatch_mailbox(&other),
                OrchMessageKind::Status,
                "x",
            ),
            &SendOptions::default(),
            SafeU64::new(1_500),
        )
        .unwrap_err();
        assert_eq!(error.code(), &ErrorCode::PolicyDenied);
        let error = send_message(
            &store,
            &coordinator_send(
                &run_1,
                "dispatch:disp_missing",
                OrchMessageKind::Status,
                "x",
            ),
            &SendOptions::default(),
            SafeU64::new(1_500),
        )
        .unwrap_err();
        assert_eq!(error.code(), &ErrorCode::NotFound);

        // Sender field rules.
        let mut bad = coordinator_send(&run_1, "run:run_1", OrchMessageKind::Status, "x");
        bad.sender_dispatch_id = Some(a.clone());
        assert_eq!(
            send_message(&store, &bad, &SendOptions::default(), SafeU64::new(1_600))
                .unwrap_err()
                .code(),
            &ErrorCode::InvalidParams
        );
        let mut bad = worker_send(
            &run_1,
            &a,
            "internal",
            "run:run_1",
            OrchMessageKind::Status,
            "x",
        );
        bad.sender_dispatch_id = None;
        assert_eq!(
            send_message(&store, &bad, &SendOptions::default(), SafeU64::new(1_600))
                .unwrap_err()
                .code(),
            &ErrorCode::InvalidParams
        );
        let mut bad = coordinator_send(&run_1, "nowhere", OrchMessageKind::Status, "x");
        bad.from = "someone".to_string();
        assert_eq!(
            send_message(&store, &bad, &SendOptions::default(), SafeU64::new(1_600))
                .unwrap_err()
                .code(),
            &ErrorCode::InvalidParams
        );
        assert_eq!(
            send_message(
                &store,
                &coordinator_send(&run_1, "inbox", OrchMessageKind::Status, "x"),
                &SendOptions::default(),
                SafeU64::new(1_600),
            )
            .unwrap_err()
            .code(),
            &ErrorCode::InvalidParams
        );
        assert_eq!(
            receive_batch(&store, "   ", None, SafeU64::new(1_700))
                .unwrap_err()
                .code(),
            &ErrorCode::InvalidParams
        );
        assert_eq!(
            ack_batch(&store, "run:run_1", "batch_missing", SafeU64::new(1_700))
                .unwrap_err()
                .code(),
            &ErrorCode::NotFound
        );

        // Human sender to the run mailbox: dispatch_id stays absent.
        let mut human = coordinator_send(&run_1, "run:run_1", OrchMessageKind::Answer, "human");
        human.from = "human".to_string();
        let sent =
            send_message(&store, &human, &SendOptions::default(), SafeU64::new(1_800)).unwrap();
        assert_eq!(sent.dispatch_id, None);
    }

    #[test]
    fn system_sender_is_accepted_for_host_messages_with_optional_dispatch() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_sys");
        let a = insert_dispatch(
            &store,
            &run_id,
            "disp_sys",
            OrchDispatchState::Dispatched,
            OrchWorkerState::Ready,
            "internal",
        );
        // Host `stuck` is the one dispatch-less kind allowed from `system`.
        let mut draft = coordinator_send(
            &run_id,
            &run_mailbox(&run_id),
            OrchMessageKind::Stuck,
            "stuck",
        );
        draft.from = "system".to_string();
        let plain =
            send_message(&store, &draft, &SendOptions::default(), SafeU64::new(2_000)).unwrap();
        assert_eq!(plain.from, "system");
        assert_eq!(plain.dispatch_id, None);

        // DES-ORCH-006: escalation/status/... from the host need a dispatch_id.
        let mut escalation = coordinator_send(
            &run_id,
            &run_mailbox(&run_id),
            OrchMessageKind::Escalation,
            "circuit",
        );
        escalation.from = "system".to_string();
        let error = send_message(
            &store,
            &escalation,
            &SendOptions::default(),
            SafeU64::new(2_050),
        )
        .unwrap_err();
        assert_eq!(error.code(), &ErrorCode::InvalidParams);

        escalation.sender_dispatch_id = Some(a.clone());
        let related = send_message(
            &store,
            &escalation,
            &SendOptions::default(),
            SafeU64::new(2_100),
        )
        .unwrap();
        assert_eq!(related.dispatch_id, Some(a.clone()));

        escalation.sender_dispatch_id = Some(OrchDispatchId::from("disp_missing"));
        assert_eq!(
            send_message(
                &store,
                &escalation,
                &SendOptions::default(),
                SafeU64::new(2_200)
            )
            .unwrap_err()
            .code(),
            &ErrorCode::PolicyDenied
        );

        let batch = receive_batch(&store, &run_mailbox(&run_id), None, SafeU64::new(2_300))
            .unwrap()
            .unwrap();
        assert_eq!(batch.messages.len(), 2);
        assert_eq!(batch.messages[0].id, plain.id);
        assert_eq!(batch.messages[1].dispatch_id, Some(a));
    }
}
