-- WA04 migration 0006: delegation — task DAG, assignments, worker results,
-- parent/child budget reservations and workspace resource leases/grants.
-- Append-only: this file must never be edited after release (ADR-012).

CREATE TABLE task_specs(
  task_id TEXT PRIMARY KEY REFERENCES tasks(task_id),
  parent_task_id TEXT REFERENCES tasks(task_id),
  goal TEXT NOT NULL,
  constraints TEXT NOT NULL DEFAULT '[]',
  criteria TEXT NOT NULL DEFAULT '[]',
  inputs TEXT NOT NULL DEFAULT '[]',
  resources TEXT NOT NULL DEFAULT '[]',
  budget TEXT NOT NULL DEFAULT '{}',
  deadline_ms INTEGER,
  revision INTEGER NOT NULL DEFAULT 1,
  release_manifest TEXT,
  recovery_policy TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE INDEX task_specs_parent_idx ON task_specs(parent_task_id, task_id);

CREATE TABLE task_edges(
  edge_id INTEGER PRIMARY KEY AUTOINCREMENT,
  from_task_id TEXT NOT NULL REFERENCES tasks(task_id),
  to_task_id TEXT NOT NULL REFERENCES tasks(task_id),
  optional INTEGER NOT NULL DEFAULT 0 CHECK(optional IN (0,1)),
  output_name TEXT NOT NULL,
  output_kind TEXT NOT NULL,
  output_required INTEGER NOT NULL DEFAULT 1,
  input_name TEXT NOT NULL,
  input_kind TEXT NOT NULL,
  input_required INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL,
  UNIQUE(from_task_id, to_task_id)
);

CREATE INDEX task_edges_to_idx ON task_edges(to_task_id, from_task_id);

CREATE TABLE task_assignments(
  assignment_id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL REFERENCES tasks(task_id),
  attempt_id TEXT NOT NULL REFERENCES task_attempts(attempt_id),
  role TEXT NOT NULL,
  scope TEXT NOT NULL DEFAULT '[]',
  artifacts TEXT NOT NULL DEFAULT '[]',
  grants TEXT NOT NULL DEFAULT '[]',
  deadline_ms INTEGER,
  reservation TEXT NOT NULL DEFAULT '{}',
  pins TEXT NOT NULL DEFAULT '[]',
  generation INTEGER NOT NULL,
  lease_expires_at TEXT,
  state TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE(task_id, generation)
);

CREATE INDEX task_assignments_task_idx ON task_assignments(task_id, generation DESC);

CREATE TABLE worker_results(
  result_id INTEGER PRIMARY KEY AUTOINCREMENT,
  assignment_id TEXT NOT NULL REFERENCES task_assignments(assignment_id),
  task_id TEXT NOT NULL REFERENCES tasks(task_id),
  generation INTEGER NOT NULL,
  status TEXT NOT NULL,
  artifacts TEXT NOT NULL DEFAULT '[]',
  evidence TEXT NOT NULL DEFAULT '[]',
  fenced INTEGER NOT NULL DEFAULT 0 CHECK(fenced IN (0,1)),
  created_at TEXT NOT NULL,
  UNIQUE(assignment_id, generation)
);

CREATE TABLE budget_reservations(
  reservation_id TEXT PRIMARY KEY,
  parent_task_id TEXT NOT NULL REFERENCES tasks(task_id),
  child_task_id TEXT NOT NULL REFERENCES tasks(task_id),
  reserved TEXT NOT NULL,
  settled TEXT NOT NULL DEFAULT '{}',
  state TEXT NOT NULL,
  attempt INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE(parent_task_id, child_task_id)
);

CREATE TABLE resource_leases(
  lease_id TEXT PRIMARY KEY,
  resource_key TEXT NOT NULL,
  holder TEXT NOT NULL,
  scope TEXT NOT NULL,
  generation INTEGER NOT NULL,
  fencing_token INTEGER NOT NULL,
  state TEXT NOT NULL,
  expires_at_ms INTEGER,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE INDEX resource_leases_key_idx ON resource_leases(resource_key, state);

CREATE TABLE resource_grants(
  grant_id TEXT PRIMARY KEY,
  assignment_id TEXT REFERENCES task_assignments(assignment_id),
  resource_key TEXT NOT NULL,
  scope TEXT NOT NULL,
  lease_id TEXT REFERENCES resource_leases(lease_id),
  fencing_token INTEGER,
  expires_at_ms INTEGER,
  created_at TEXT NOT NULL
);
