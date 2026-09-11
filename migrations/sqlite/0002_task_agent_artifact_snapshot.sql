-- G02 migration 0002: task/agent durable state model, artifact metadata,
-- snapshot metadata and orphan ledger. These tables prepare later phases; they
-- are created now so G03+ never edits a released migration (ADR-012).

CREATE TABLE tasks(
  task_id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions(session_id),
  turn_id TEXT REFERENCES turns(turn_id),
  state TEXT NOT NULL,
  revision INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE INDEX tasks_session_idx ON tasks(session_id, task_id);
CREATE INDEX tasks_turn_idx ON tasks(turn_id, task_id);

CREATE TABLE task_attempts(
  attempt_id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL REFERENCES tasks(task_id),
  attempt_number INTEGER NOT NULL CHECK(attempt_number >= 1),
  state TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE(task_id, attempt_number)
);

CREATE TABLE agents(
  agent_id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions(session_id),
  state TEXT NOT NULL,
  revision INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE INDEX agents_session_idx ON agents(session_id, agent_id);

CREATE TABLE agent_runs(
  run_id TEXT PRIMARY KEY,
  agent_id TEXT NOT NULL REFERENCES agents(agent_id),
  turn_id TEXT REFERENCES turns(turn_id),
  state TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE INDEX agent_runs_agent_idx ON agent_runs(agent_id, run_id);

CREATE TABLE artifacts(
  artifact_id TEXT PRIMARY KEY,
  session_id TEXT REFERENCES sessions(session_id),
  turn_id TEXT REFERENCES turns(turn_id),
  kind TEXT NOT NULL,
  storage_key TEXT NOT NULL UNIQUE,
  size INTEGER NOT NULL CHECK(size >= 0),
  content_hash TEXT NOT NULL,
  mime_type TEXT,
  status TEXT NOT NULL CHECK(status IN ('FINALIZED')),
  provenance TEXT,
  created_at TEXT NOT NULL
);

CREATE INDEX artifacts_session_idx ON artifacts(session_id, artifact_id);

-- Scanner ledger: orphans are recorded before any cleanup decision.
CREATE TABLE artifact_orphans(
  rel_path TEXT PRIMARY KEY,
  kind TEXT NOT NULL CHECK(kind IN ('temp','final')),
  first_seen_at TEXT NOT NULL,
  resolved_at TEXT
);

CREATE TABLE snapshots(
  snapshot_id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions(session_id),
  snapshot_version INTEGER NOT NULL,
  schema_version INTEGER NOT NULL,
  event_cursor INTEGER NOT NULL CHECK(event_cursor >= 0),
  checksum TEXT NOT NULL,
  rel_path TEXT NOT NULL,
  created_at TEXT NOT NULL,
  UNIQUE(session_id, event_cursor)
);

CREATE INDEX snapshots_session_idx ON snapshots(session_id, event_cursor DESC);
