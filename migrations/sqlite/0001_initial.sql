-- G02 migration 0001: identity, session core, durable events, command receipts.
-- Immutable after release (ADR-012). Only `wind-storage` may know this schema.

CREATE TABLE principals(
  principal_id TEXT PRIMARY KEY,
  kind TEXT NOT NULL,
  display_name TEXT,
  created_at TEXT NOT NULL
);

CREATE TABLE workspaces(
  workspace_id TEXT PRIMARY KEY,
  principal_id TEXT NOT NULL REFERENCES principals(principal_id),
  canonical_root TEXT NOT NULL UNIQUE,
  created_at TEXT NOT NULL,
  archived_at TEXT
);

CREATE INDEX workspaces_principal_idx ON workspaces(principal_id, workspace_id);

CREATE TABLE sessions(
  session_id TEXT PRIMARY KEY,
  principal_id TEXT NOT NULL REFERENCES principals(principal_id),
  workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id),
  state TEXT NOT NULL CHECK(state IN ('CREATED','ACTIVE','PAUSED','COMPLETED','CANCELLED','FAILED')),
  revision INTEGER NOT NULL DEFAULT 0,
  mode TEXT NOT NULL DEFAULT 'new',
  forked_from_session_id TEXT REFERENCES sessions(session_id),
  archived_at TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE INDEX sessions_workspace_state_idx ON sessions(workspace_id, state);
CREATE INDEX sessions_principal_idx ON sessions(principal_id, session_id);

CREATE TABLE turns(
  turn_id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions(session_id),
  ordinal INTEGER NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('CREATED','RUNNING','COMPLETED','CANCELLED','FAILED')),
  execution_phase TEXT,
  revision INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE(session_id, ordinal)
);

-- MVP invariant: at most one non-terminal turn per session (lifecycle rule 1).
CREATE UNIQUE INDEX turns_one_nonterminal_idx
  ON turns(session_id)
  WHERE state IN ('CREATED','RUNNING');

CREATE TABLE events(
  event_id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions(session_id),
  sequence INTEGER NOT NULL CHECK(sequence >= 1),
  kind TEXT NOT NULL,
  schema_version INTEGER NOT NULL,
  correlation_id TEXT NOT NULL,
  causation_id TEXT,
  occurred_at TEXT NOT NULL,
  durability TEXT NOT NULL DEFAULT 'durable',
  payload TEXT NOT NULL,
  UNIQUE(session_id, sequence)
);

CREATE INDEX events_session_sequence_idx ON events(session_id, sequence);

CREATE TABLE command_idempotency(
  scope TEXT NOT NULL,
  idempotency_key TEXT NOT NULL,
  command_id TEXT NOT NULL,
  command_kind TEXT NOT NULL,
  payload_hash TEXT NOT NULL,
  disposition TEXT NOT NULL,
  committed_version INTEGER NOT NULL,
  event_cursor TEXT,
  result TEXT,
  received_at TEXT NOT NULL,
  PRIMARY KEY(scope, idempotency_key)
);

CREATE INDEX command_idempotency_command_idx ON command_idempotency(command_id);
