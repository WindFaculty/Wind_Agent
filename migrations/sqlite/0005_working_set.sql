-- P19: durable task-scoped working set. One row per turn; the payload is the
-- versioned WorkingSetSnapshot JSON (schema_version guards the format). The
-- working set is not long-term memory and is never aggregated across tasks.

CREATE TABLE working_sets(
  turn_id TEXT PRIMARY KEY,
  schema_version INTEGER NOT NULL,
  effect_revision INTEGER NOT NULL CHECK(effect_revision >= 0),
  payload TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
