ALTER TABLE control_executions RENAME TO control_executions__before_waiting_approval;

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
    ('QUEUED','RUNNING','CANCEL_REQUESTED','WAITING_APPROVAL','COMPLETED','FAILED','CANCELLED',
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
  cancel_requested_at TEXT,
  reconciled_at TEXT,
  reconcile_json TEXT,
  UNIQUE(scope, idempotency_key)
);

INSERT INTO control_executions(
  operation_id, scope, idempotency_key, payload_hash, session_id, turn_id,
  workspace_root, goal, verify_json, state, claim_owner, claim_generation,
  lease_expires_at, heartbeat_at, result_json, failure_safe, accepted_at,
  started_at, completed_at, updated_at, cancel_requested_at, reconciled_at,
  reconcile_json
)
SELECT
  operation_id, scope, idempotency_key, payload_hash, session_id, turn_id,
  workspace_root, goal, verify_json, state, claim_owner, claim_generation,
  lease_expires_at, heartbeat_at, result_json, failure_safe, accepted_at,
  started_at, completed_at, updated_at, cancel_requested_at, reconciled_at,
  reconcile_json
FROM control_executions__before_waiting_approval;

DROP TABLE control_executions__before_waiting_approval;

CREATE INDEX control_executions_ready_idx
  ON control_executions(state, accepted_at);
CREATE INDEX control_executions_session_idx
  ON control_executions(session_id, accepted_at);
CREATE INDEX control_executions_lease_idx
  ON control_executions(state, lease_expires_at);
