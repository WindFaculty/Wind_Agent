-- FX01: durable control-plane coding submissions.
-- Acceptance and idempotency are committed with turn creation before a worker
-- may claim the execution.  Generation is a fencing token: terminal writes
-- from a stale worker are rejected by their WHERE clause.

CREATE TABLE control_executions(
  operation_id TEXT PRIMARY KEY,
  scope TEXT NOT NULL,
  idempotency_key TEXT NOT NULL,
  payload_hash TEXT NOT NULL,
  session_id TEXT NOT NULL REFERENCES sessions(session_id),
  turn_id TEXT NOT NULL UNIQUE REFERENCES turns(turn_id),
  workspace_root TEXT NOT NULL,
  goal TEXT NOT NULL,
  verify_json TEXT,
  state TEXT NOT NULL CHECK(state IN
    ('QUEUED','RUNNING','CANCEL_REQUESTED','COMPLETED','FAILED','CANCELLED',
     'NEEDS_RECONCILIATION')),
  claim_owner TEXT,
  claim_generation INTEGER NOT NULL DEFAULT 0,
  lease_expires_at TEXT,
  heartbeat_at TEXT,
  result_json TEXT,
  failure_safe TEXT,
  accepted_at TEXT NOT NULL,
  started_at TEXT,
  completed_at TEXT,
  updated_at TEXT NOT NULL,
  UNIQUE(scope, idempotency_key)
);

CREATE INDEX control_executions_ready_idx
  ON control_executions(state, accepted_at);
CREATE INDEX control_executions_session_idx
  ON control_executions(session_id, accepted_at);
CREATE INDEX control_executions_lease_idx
  ON control_executions(state, lease_expires_at);
