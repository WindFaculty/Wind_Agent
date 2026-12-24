//! The tables of this domain.

use windagent_db::Migration;

pub(crate) const MIGRATIONS: &[Migration] = &[Migration::sql(
    1,
    "
CREATE TABLE orch_runs (
    id TEXT PRIMARY KEY,
    objective TEXT NOT NULL,
    coordinator_session_id TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL,
    stuck_reported INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX orch_runs_coordinator ON orch_runs(coordinator_session_id);
CREATE TABLE orch_tasks (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES orch_runs(id),
    parent_id TEXT,
    kind TEXT NOT NULL DEFAULT 'work' CHECK (kind IN ('work', 'review', 'synthesis')),
    title TEXT NOT NULL,
    spec TEXT NOT NULL,
    deps_json TEXT NOT NULL DEFAULT '[]',
    state TEXT NOT NULL CHECK (state IN ('pending', 'ready', 'dispatched', 'completed', 'failed', 'blocked')),
    result TEXT,
    note TEXT,
    plan_order INTEGER NOT NULL DEFAULT 0,
    attempt INTEGER NOT NULL DEFAULT 0,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE INDEX orch_tasks_run_state ON orch_tasks(run_id, state);
CREATE TABLE orch_dispatches (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES orch_runs(id),
    task_id TEXT NOT NULL REFERENCES orch_tasks(id),
    retry_of TEXT REFERENCES orch_dispatches(id),
    state TEXT NOT NULL CHECK (state IN ('pending', 'dispatched', 'completed', 'failed', 'circuit_broken')),
    depth INTEGER NOT NULL DEFAULT 0,
    outcome TEXT CHECK (outcome IS NULL OR outcome IN ('succeeded', 'failed')),
    summary TEXT,
    files_modified TEXT NOT NULL DEFAULT '[]',
    changeset_id TEXT,
    parent_dispatch_id TEXT,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE INDEX orch_dispatches_task_state ON orch_dispatches(task_id, state);
CREATE INDEX orch_dispatches_run ON orch_dispatches(run_id);
CREATE TABLE orch_workers (
    dispatch_id TEXT PRIMARY KEY REFERENCES orch_dispatches(id),
    run_id TEXT NOT NULL REFERENCES orch_runs(id),
    agent TEXT NOT NULL,
    model_ref TEXT,
    effort TEXT,
    kind TEXT,
    isolation TEXT NOT NULL CHECK (isolation IN ('shared', 'worktree')),
    worktree_id TEXT,
    session_id TEXT,
    state TEXT NOT NULL CHECK (state IN ('starting', 'ready', 'start_unknown', 'stopping', 'stop_unknown', 'succeeded', 'failed', 'stopped', 'abandoned')),
    last_error TEXT,
    paused_ms INTEGER,
    started_ms INTEGER,
    finished_ms INTEGER,
    activity TEXT,
    stop_cause TEXT,
    vm_name TEXT
);
CREATE INDEX orch_workers_run_state ON orch_workers(run_id, state);
CREATE TABLE orch_messages (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES orch_runs(id),
    dispatch_id TEXT,
    kind TEXT NOT NULL CHECK (kind IN ('worker_done', 'question', 'answer', 'escalation', 'status', 'gate', 'stuck', 'approval')),
    from_agent TEXT NOT NULL,
    to_target TEXT NOT NULL,
    subject TEXT NOT NULL,
    body TEXT NOT NULL,
    thread_id TEXT,
    created_ms INTEGER NOT NULL,
    delivered_ms INTEGER,
    acknowledged_ms INTEGER
);
CREATE INDEX orch_messages_box_order ON orch_messages(to_target, created_ms, id);
CREATE INDEX orch_messages_box_unread ON orch_messages(to_target, created_ms, id) WHERE delivered_ms IS NULL OR acknowledged_ms IS NULL;
CREATE TABLE orch_deliveries (
    batch_id TEXT NOT NULL,
    message_id TEXT NOT NULL REFERENCES orch_messages(id),
    mailbox TEXT NOT NULL,
    delivered_ms INTEGER NOT NULL,
    acknowledged_ms INTEGER,
    PRIMARY KEY (batch_id, message_id)
);
CREATE INDEX orch_deliveries_mailbox ON orch_deliveries(mailbox, acknowledged_ms);
CREATE TABLE orch_message_recipients (
    message_id TEXT NOT NULL REFERENCES orch_messages(id),
    mailbox TEXT NOT NULL,
    PRIMARY KEY (message_id, mailbox)
);
CREATE INDEX orch_message_recipients_mailbox ON orch_message_recipients(mailbox);
CREATE TABLE orch_gates (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES orch_runs(id),
    task_id TEXT NOT NULL REFERENCES orch_tasks(id),
    question TEXT NOT NULL,
    options TEXT NOT NULL DEFAULT '[]',
    state TEXT NOT NULL CHECK (state IN ('pending', 'resolved', 'timeout')),
    resolution TEXT,
    created_ms INTEGER NOT NULL,
    resolved_ms INTEGER
);
CREATE INDEX orch_gates_run_state ON orch_gates(run_id, state);
CREATE TABLE orch_receipts (
    run_id TEXT NOT NULL REFERENCES orch_runs(id),
    method TEXT NOT NULL,
    request_id TEXT NOT NULL,
    payload_hash TEXT NOT NULL,
    result_json TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    PRIMARY KEY (run_id, method, request_id)
);
CREATE INDEX orch_receipts_run ON orch_receipts(run_id);
CREATE TABLE orch_changes (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    row_id TEXT NOT NULL
);
CREATE TABLE orch_worker_tokens (
    dispatch_id TEXT PRIMARY KEY REFERENCES orch_dispatches(id),
    run_id TEXT NOT NULL REFERENCES orch_runs(id),
    token_hash TEXT,
    issued_ms INTEGER NOT NULL,
    revoked_ms INTEGER
);
CREATE UNIQUE INDEX orch_worker_tokens_hash
    ON orch_worker_tokens(token_hash) WHERE token_hash IS NOT NULL;
CREATE INDEX orch_worker_tokens_run ON orch_worker_tokens(run_id);
CREATE TRIGGER orch_changes_runs_insert AFTER INSERT ON orch_runs
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.id, 'run', NEW.id); END;
CREATE TRIGGER orch_changes_runs_update AFTER UPDATE ON orch_runs
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.id, 'run', NEW.id); END;
CREATE TRIGGER orch_changes_tasks_insert AFTER INSERT ON orch_tasks
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.run_id, 'task', NEW.id); END;
CREATE TRIGGER orch_changes_tasks_update AFTER UPDATE ON orch_tasks
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.run_id, 'task', NEW.id); END;
CREATE TRIGGER orch_changes_dispatches_insert AFTER INSERT ON orch_dispatches
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.run_id, 'dispatch', NEW.id); END;
CREATE TRIGGER orch_changes_dispatches_update AFTER UPDATE ON orch_dispatches
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.run_id, 'dispatch', NEW.id); END;
CREATE TRIGGER orch_changes_workers_insert AFTER INSERT ON orch_workers
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.run_id, 'dispatch', NEW.dispatch_id); END;
CREATE TRIGGER orch_changes_workers_update AFTER UPDATE ON orch_workers
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.run_id, 'dispatch', NEW.dispatch_id); END;
CREATE TRIGGER orch_changes_messages_insert AFTER INSERT ON orch_messages
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.run_id, 'message', NEW.id); END;
CREATE TRIGGER orch_changes_messages_update AFTER UPDATE ON orch_messages
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.run_id, 'message', NEW.id); END;
CREATE TRIGGER orch_changes_gates_insert AFTER INSERT ON orch_gates
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.run_id, 'gate', NEW.id); END;
CREATE TRIGGER orch_changes_gates_update AFTER UPDATE ON orch_gates
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.run_id, 'gate', NEW.id); END;
CREATE TABLE orch_approvals (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL DEFAULT 'worker' CHECK (kind IN ('worker', 'company_review')),
    run_id TEXT NOT NULL,
    task_id TEXT,
    dispatch_id TEXT,
    session_id TEXT,
    workspace_id TEXT,
    message_id TEXT,
    schedule_id TEXT,
    action_key TEXT NOT NULL,
    tool TEXT NOT NULL,
    category TEXT NOT NULL,
    reason TEXT NOT NULL,
    details TEXT NOT NULL,
    action_summary TEXT NOT NULL,
    scope TEXT NOT NULL CHECK (scope IN ('coordinator', 'human_only')),
    scope_reason TEXT,
    judge_request_json TEXT,
    state TEXT NOT NULL CHECK (state IN ('pending', 'deciding', 'allowed', 'denied', 'cancelled')),
    decide_token TEXT,
    decided_by TEXT CHECK (decided_by IS NULL OR decided_by IN ('coordinator', 'human', 'system')),
    decision_reason TEXT,
    judge_json TEXT,
    created_ms INTEGER NOT NULL,
    decided_ms INTEGER,
    consumed_ms INTEGER,
    review_of TEXT,
    requested_by TEXT
);
CREATE INDEX orch_approvals_dispatch_state ON orch_approvals(dispatch_id, state);
CREATE INDEX orch_approvals_run_state ON orch_approvals(run_id, state);
CREATE INDEX orch_approvals_kind_state ON orch_approvals(kind, state);
CREATE UNIQUE INDEX orch_approvals_pending_key
    ON orch_approvals(dispatch_id, action_key)
    WHERE kind='worker' AND state IN ('pending', 'deciding');
CREATE UNIQUE INDEX orch_approvals_company_pending_key
    ON orch_approvals(action_key)
    WHERE kind='company_review' AND state IN ('pending', 'deciding');
CREATE TABLE orch_worker_logs (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    worker_id TEXT NOT NULL,
    run_id TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    text TEXT NOT NULL
);
CREATE INDEX orch_worker_logs_worker ON orch_worker_logs(worker_id, seq);
CREATE TABLE orch_trigger_runs (
    run_id TEXT PRIMARY KEY,
    trigger_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    trigger_name TEXT,
    trigger_kind TEXT,
    workspace_id TEXT,
    event_type TEXT,
    detail TEXT
);
CREATE TABLE orch_attention_items (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    trigger_id TEXT NOT NULL,
    trigger_name TEXT NOT NULL,
    trigger_kind TEXT NOT NULL,
    event_id TEXT NOT NULL,
    event_type TEXT NOT NULL,
    repo TEXT NOT NULL,
    pr_number INTEGER,
    check_id TEXT,
    event_title TEXT NOT NULL,
    outcome TEXT NOT NULL CHECK (outcome IN ('succeeded', 'failed')),
    summary TEXT NOT NULL,
    changeset_id TEXT,
    worktree_id TEXT,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL,
    dismissed_ms INTEGER
);
CREATE INDEX orch_attention_items_created
    ON orch_attention_items(created_ms DESC, id DESC);
",
)];
