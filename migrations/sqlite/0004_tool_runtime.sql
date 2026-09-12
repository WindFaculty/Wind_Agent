-- G04 migration 0004: tool runtime ledger. Operations, attempts, results,
-- approvals, verification, file checkpoints and process ownership all become
-- durable *before* any side effect (G04 §13). Immutable after release (ADR-012).

CREATE TABLE tool_operations(
  operation_id TEXT PRIMARY KEY,
  tool_call_id TEXT NOT NULL,
  session_id TEXT NOT NULL REFERENCES sessions(session_id),
  turn_id TEXT REFERENCES turns(turn_id),
  task_id TEXT,
  tool_id TEXT NOT NULL,
  tool_version INTEGER NOT NULL,
  principal_id TEXT NOT NULL,
  workspace_id TEXT NOT NULL,
  arguments_json TEXT NOT NULL,
  arguments_hash TEXT NOT NULL,
  side_effect_class TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN
    ('CREATED','VALIDATED','AUTHORIZED','WAITING_APPROVAL','DISPATCHING',
     'DISPATCHED','SUCCEEDED','FAILED','DENIED','CANCELLED','OUTCOME_UNKNOWN')),
  policy_outcome TEXT,
  policy_reason TEXT,
  policy_version INTEGER,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  authorized_at TEXT,
  dispatched_at TEXT,
  finished_at TEXT,
  error_kind TEXT,
  error_code TEXT,
  error_message_safe TEXT
);

CREATE INDEX tool_operations_turn_idx ON tool_operations(turn_id, created_at);
CREATE INDEX tool_operations_session_idx ON tool_operations(session_id, created_at);
CREATE INDEX tool_operations_call_idx ON tool_operations(tool_call_id);
CREATE INDEX tool_operations_nonterminal_idx ON tool_operations(state)
  WHERE state NOT IN ('SUCCEEDED','FAILED','DENIED','CANCELLED');

CREATE TABLE tool_attempts(
  attempt_id TEXT PRIMARY KEY,
  operation_id TEXT NOT NULL REFERENCES tool_operations(operation_id),
  attempt_number INTEGER NOT NULL CHECK(attempt_number >= 1),
  state TEXT NOT NULL CHECK(state IN
    ('PREPARED','DISPATCHING','RUNNING','EXITED','KILLED','FAILED','OUTCOME_UNKNOWN')),
  runtime_generation TEXT NOT NULL,
  dispatch_marker_at TEXT,
  process_id TEXT,
  os_pid INTEGER,
  started_at TEXT,
  finished_at TEXT,
  execution_outcome TEXT,
  effect_status TEXT,
  exit_code INTEGER,
  output_json TEXT,
  error_json TEXT,
  UNIQUE(operation_id, attempt_number)
);

CREATE INDEX tool_attempts_operation_idx ON tool_attempts(operation_id, attempt_number);

CREATE TABLE tool_results(
  result_id TEXT PRIMARY KEY,
  tool_call_id TEXT NOT NULL,
  operation_id TEXT NOT NULL REFERENCES tool_operations(operation_id),
  attempt_id TEXT REFERENCES tool_attempts(attempt_id),
  execution_outcome TEXT NOT NULL,
  effect_status TEXT NOT NULL,
  output_json TEXT NOT NULL,
  evidence_json TEXT NOT NULL DEFAULT '[]',
  final INTEGER NOT NULL DEFAULT 1 CHECK(final IN (0,1)),
  created_at TEXT NOT NULL,
  UNIQUE(tool_call_id)
);

CREATE INDEX tool_results_operation_idx ON tool_results(operation_id);

CREATE TABLE approval_requests(
  approval_id TEXT PRIMARY KEY,
  operation_id TEXT NOT NULL REFERENCES tool_operations(operation_id),
  tool_id TEXT NOT NULL,
  tool_version INTEGER NOT NULL,
  arguments_hash TEXT NOT NULL,
  principal_id TEXT NOT NULL,
  workspace_id TEXT NOT NULL,
  scope TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('PENDING','APPROVED','DENIED','EXPIRED','REVOKED')),
  created_at TEXT NOT NULL,
  expires_at TEXT NOT NULL,
  resolved_at TEXT
);

CREATE INDEX approval_requests_operation_idx ON approval_requests(operation_id);
CREATE INDEX approval_requests_pending_idx ON approval_requests(state)
  WHERE state = 'PENDING';

CREATE TABLE approval_decisions(
  decision_id TEXT PRIMARY KEY,
  approval_id TEXT NOT NULL UNIQUE REFERENCES approval_requests(approval_id),
  approved INTEGER NOT NULL CHECK(approved IN (0,1)),
  principal_id TEXT NOT NULL,
  reason TEXT,
  decided_at TEXT NOT NULL,
  consumed_at TEXT
);

CREATE TABLE verification_runs(
  verification_id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions(session_id),
  turn_id TEXT NOT NULL REFERENCES turns(turn_id),
  task_id TEXT,
  plan_version INTEGER NOT NULL,
  state TEXT NOT NULL CHECK(state IN
    ('NOT_STARTED','RUNNING','PASSED','FAILED','INCONCLUSIVE')),
  criteria_json TEXT NOT NULL,
  result_json TEXT,
  started_at TEXT NOT NULL,
  finished_at TEXT
);

CREATE INDEX verification_runs_turn_idx ON verification_runs(turn_id, started_at);

CREATE TABLE file_checkpoints(
  checkpoint_id TEXT PRIMARY KEY,
  operation_id TEXT NOT NULL REFERENCES tool_operations(operation_id),
  path TEXT NOT NULL,
  before_hash TEXT,
  before_exists INTEGER NOT NULL CHECK(before_exists IN (0,1)),
  artifact_id TEXT,
  size_bytes INTEGER,
  created_at TEXT NOT NULL
);

CREATE INDEX file_checkpoints_operation_idx ON file_checkpoints(operation_id);

CREATE TABLE process_registry(
  process_id TEXT PRIMARY KEY,
  operation_id TEXT NOT NULL REFERENCES tool_operations(operation_id),
  attempt_id TEXT REFERENCES tool_attempts(attempt_id),
  session_id TEXT NOT NULL REFERENCES sessions(session_id),
  turn_id TEXT REFERENCES turns(turn_id),
  os_pid INTEGER NOT NULL,
  executable TEXT NOT NULL,
  state TEXT NOT NULL,
  started_at TEXT NOT NULL,
  ended_at TEXT,
  exit_code INTEGER,
  runtime_generation TEXT NOT NULL
);

CREATE INDEX process_registry_session_idx ON process_registry(session_id, started_at);
CREATE INDEX process_registry_live_idx ON process_registry(state)
  WHERE state IN ('RUNNING','DISPATCHING');
