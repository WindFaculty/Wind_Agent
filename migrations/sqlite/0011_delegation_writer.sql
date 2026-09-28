-- WA04 migration 0011: delegation writer support.
--
-- 0006 created the seven delegation tables and nothing has ever written them.
-- This migration is DDL only: it adds the two columns a scheduler cannot work
-- without, the indexes its hot queries must be index scans, and the two tables
-- whose absence is a correctness bug rather than a missing feature (an early
-- worker result and a replayed attempt record). The Rust writer is a later
-- milestone; what lands here is the schema and the contract it will code
-- against.
--
-- 0006 stays immutable (ADR-012), so everything below is additive: one
-- ADD COLUMN per existing table, two CREATE TABLE, four CREATE INDEX. No
-- released index is dropped and no released row is rewritten.

-- ---------------------------------------------------------------------------
-- INSERT-ORDER CONTRACT
--
-- `task_specs`, `task_edges`, `task_assignments`, `worker_results` and
-- `budget_reservations` all carry `REFERENCES tasks(task_id)`, and
-- `task_assignments` additionally carries `REFERENCES task_attempts(attempt_id)`.
-- No production code path inserts into `tasks`: `create_turn` writes the turn
-- and nothing else, and the only `insert_task` caller in the tree is the
-- test-only `seed_turn_fixture`, which fabricates its own turn, agent and
-- agent_run and is not reusable. The FK is therefore unsatisfiable from
-- production today, and this migration cannot fix that — it is DDL, and the
-- writer is a later milestone.
--
-- What the writer milestone owes, in this exact order, in ONE transaction:
--
--   1. sessions            (already written by the turn path)
--   2. tasks               state 'PENDING', dispatch_at_ms left NULL
--   3. task_specs          goal/constraints/budget; parent_task_id NULL for a
--                          root, and the parent's tasks row must already exist
--   4. task_edges          both endpoints' tasks rows must already exist
--   5. task_attempts       attempt_number 1, one per dispatchable attempt
--   6. task_assignments    requires step 2 AND step 5 to be committed in the
--                          same transaction
--   7. worker_results      requires step 6
--
-- The rule: parent-first, one transaction, never split across commits. A
-- partially written task is then unobservable — nothing reaches `tasks` or
-- `task_specs` except through a transaction that already wrote the parent.
--
-- The foreign keys already enforce the ORDER (with `PRAGMA foreign_keys=ON`,
-- step 6 before step 5 fails immediately), so no trigger is added: a trigger
-- would restate the FK in more code that has to be maintained. The FKs cannot
-- enforce the ATOMICITY, which is why the one-transaction rule is written here
-- rather than left implicit.

-- ---------------------------------------------------------------------------
-- 1. `tasks.dispatch_at_ms` — the scheduler's due clock.
--
-- Problem: `tasks` (0002) has no dispatch time. `task_specs.deadline_ms` is a
-- hard cutoff, not a "may start now" clock, so "give me everything due" was
-- not expressible at all. This column is that clock, and it is the only new
-- column on `tasks`.
--
-- NULL is a first-class value, not "unset": NULL means the task is never
-- auto-dispatched. Rows written before this migration land with NULL and are
-- therefore invisible to the sweep until a writer stamps them. That is the
-- fail-closed direction — an unstamped task is never run by surprise.
--
-- CHECK (>= 0) is not decoration: the documented first-page cursor below is the
-- sentinel (-1, ''), which is only below every real row because of it.
ALTER TABLE tasks ADD COLUMN dispatch_at_ms INTEGER
  CHECK(dispatch_at_ms IS NULL OR dispatch_at_ms >= 0);

-- ---------------------------------------------------------------------------
-- 2. `task_assignments.lease_expires_at_ms` — an orderable lease clock.
--
-- 0006 stores the lease as TEXT (RFC3339). A lexicographic range scan over it
-- is WRONG: `wind_kernel::time::to_rfc3339_utc` drops trailing fractional
-- zeros, so the same instant and a half-second later render as
-- '2026-09-11T10:00:00Z' and '2026-09-11T10:00:00.5Z'. As strings the first is
-- GREATER than the second ('Z' > '.'), as instants it is smaller. A reaper
-- built on that column would fence live workers and resurrect dead ones.
--
-- So the released TEXT column stays as the audit copy and this INTEGER
-- column is what the reaper orders by. A writer sets both, or the release
-- path NULLs both. NULL means "no lease held" and is never swept.
ALTER TABLE task_assignments ADD COLUMN lease_expires_at_ms INTEGER
  CHECK(lease_expires_at_ms IS NULL OR lease_expires_at_ms >= 0);

-- ---------------------------------------------------------------------------
-- 3. Scheduler indexes.
--
-- All four are PARTIAL. A full index on `state` is dead weight: state is low
-- cardinality (TaskState, agent/wind-agent/src/domain/delegation_state.rs:17)
-- and every hot query asks for one specific value. `tasks` has no bare state
-- index to drop — 0002 only indexes (session_id, task_id) and
-- (turn_id, task_id) — so there is nothing to remove here.
--
-- Partial index predicates must be repeated VERBATIM in the query for SQLite
-- to consider them, so both queries below are written in their final form.
--
-- 3a. Everything runnable, by identity. Covers the "what is runnable at all"
--     diagnostic and the is-this-still-runnable check on a wakeup; it holds
--     one entry per READY task and nothing else.
--
--   SELECT task_id FROM tasks
--    WHERE state = 'READY'
--    ORDER BY task_id;
CREATE INDEX tasks_ready_idx
  ON tasks(task_id)
  WHERE state = 'READY';

-- 3b. Everything runnable, by due time. This is the scheduler's hot query —
--     Temporal's `getTimerTasksQuery` shape, paged by ROW VALUE instead of
--     OFFSET so the scan is a single ordered index walk that never sorts and
--     never re-reads a row it already returned. Copy it verbatim.
--
--     Cursor discipline: pass the last (dispatch_at_ms, task_id) you processed,
--     or the sentinel (-1, '') for the first page. SQLite has supported row
--     value comparisons since 3.15.
--
--   SELECT task_id
--     FROM tasks
--    WHERE state = 'READY'
--      AND dispatch_at_ms IS NOT NULL
--      AND (dispatch_at_ms, task_id) > (:cursor_ms, :cursor_task_id)
--      AND dispatch_at_ms <= :now_ms
--    ORDER BY dispatch_at_ms, task_id
--    LIMIT :batch;
--
--     `dispatch_at_ms <= :now_ms` filters inside the walk; the WHERE clause is
--     a superset of what the index holds, so no page can be missed and no
--     page can repeat.
CREATE INDEX tasks_ready_due_idx
  ON tasks(dispatch_at_ms, task_id)
  WHERE state = 'READY' AND dispatch_at_ms IS NOT NULL;

-- 3c. Lease expiry, for the reaper sweep. Same row-value paging as 3b. The
--     index stays narrow: the sweep is an ordered index walk plus one row
--     fetch per EXPIRED lease, and leases expire rarely, so a four-column
--     covering index would cost more on every lease heartbeat than it saves.
--
--   The predicate is deliberately NOT `state = '<some lease state>'`.
--   0006 declares `task_assignments.state` as unconstrained TEXT and no Rust
--   type owns it, so binding this index to a guessed literal would produce a
--   silently EMPTY index the day the writer picks another word. "The row has
--   a lease" is the same predicate the reaper acts on, is state-independent,
--   and holds strictly fewer rows than any state-scoped variant.
--
--   Releasing an assignment must NULL lease_expires_at_ms. That is the whole
--   release contract: a released lease has no time left in it.
--
--   SELECT assignment_id, task_id, attempt_id, generation
--     FROM task_assignments
--    WHERE lease_expires_at_ms IS NOT NULL
--      AND (lease_expires_at_ms, assignment_id) > (:cursor_ms, :cursor_assignment_id)
--      AND lease_expires_at_ms <= :now_ms
--    ORDER BY lease_expires_at_ms, assignment_id
--    LIMIT :batch;
CREATE INDEX task_assignments_lease_idx
  ON task_assignments(lease_expires_at_ms, assignment_id)
  WHERE lease_expires_at_ms IS NOT NULL;

-- 3d. task_attempts needs NO new index. `UNIQUE(task_id, attempt_number)`
--     (0002) already serves both of its hot reads — "the attempt for (task,
--     n)" and "the latest attempt for a task", which is the last entry of the
--     same index walk. A second index here would be a pure per-insert write
--     cost. Recorded so the next reader does not add one.
--
-- 3e. NO topological order is persisted. task_edges is the only source of
--     truth for shape; read order and readiness are recomputed from it on
--     every sweep, the way Temporal, DBOS, Conductor and Airflow all do. A
--     denormalised rank would have to be invalidated on every edge insert and
--     would go stale silently on a partial write. Do not "optimise" this in.

-- ---------------------------------------------------------------------------
-- 4. task_event_inbox — durable inbox for results that arrive early.
--
-- A worker can finish and report before the scheduler has advanced the parent
-- out of WAITING_CHILDREN. Without a place to put that report, the only two
-- options are dropping it or writing it into `worker_results` where no reader
-- is looking yet. Either way the parent is never woken, the DAG hangs, and
-- every table still looks perfectly healthy. This table is the fix, and it is
-- a correctness requirement, not an optimisation (Temporal's buffered_events).
--
-- Deliberately permissive: the inbox rejects nothing a worker might legitimately
-- send. Idempotence lives at the consumer, where
-- `UNIQUE(assignment_id, generation)` on worker_results (0006) makes a replay
-- a no-op. Failing to store is always worse than storing twice.
CREATE TABLE task_event_inbox(
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  task_id TEXT NOT NULL REFERENCES tasks(task_id),
  generation INTEGER NOT NULL CHECK(generation >= 0),
  kind TEXT NOT NULL,
  payload TEXT NOT NULL DEFAULT '{}',
  received_at_ms INTEGER NOT NULL,
  consumed_at_ms INTEGER,
  -- A re-delivery of the same (task, generation, kind) is the first write
  -- winning, which is the fencing rule; the writer uses INSERT OR IGNORE so a
  -- retry is a no-op instead of an error. Bounds the table under a worker
  -- that retries its report in a loop.
  UNIQUE(task_id, generation, kind)
);

-- The lost-wakeup guard. Copy it verbatim to drain one task's backlog: an
-- ordered walk of exactly the unconsumed rows, no sort and no scan of the
-- consumed ones. (Reading `payload` still costs a row fetch — the index stays
-- narrow on purpose; a wide index would duplicate every result body twice.)
--
--   SELECT seq, task_id, generation, kind, payload, received_at_ms
--     FROM task_event_inbox
--    WHERE task_id = :task_id
--      AND consumed_at_ms IS NULL
--    ORDER BY seq
--    LIMIT :batch;
--
-- Draining is an UPDATE of consumed_at_ms in the same transaction that applies
-- the events, so a crash mid-drain replays the batch instead of losing it.
CREATE INDEX task_event_inbox_unconsumed_idx
  ON task_event_inbox(task_id, seq)
  WHERE consumed_at_ms IS NULL;

-- ---------------------------------------------------------------------------
-- 5. task_attempt_history — append-only, in the shape of Airflow's
--    `task_instancehistory`. `task_attempts` is mutable: it holds the CURRENT
--    state only, so the prior states of a retried task are unrecoverable from
--    it. A retry audit needs its own table.
--
--    UNIQUE(task_id, generation) and NOT UNIQUE(task_id): one attempt per
--    generation, many generations per task. A replayed record therefore hits
--    the constraint and is discarded by `INSERT OR IGNORE` — a no-op instead
--    of a duplicate. `UNIQUE(task_id)` would refuse the second retry
--    outright and turn recovery into data loss.
CREATE TABLE task_attempt_history(
  task_id TEXT NOT NULL REFERENCES tasks(task_id),
  generation INTEGER NOT NULL CHECK(generation >= 0),
  attempt_id TEXT NOT NULL REFERENCES task_attempts(attempt_id),
  from_state TEXT NOT NULL,
  to_state TEXT NOT NULL,
  recorded_at_ms INTEGER NOT NULL,
  UNIQUE(task_id, generation)
);

-- Reading one task's history in generation order is served by the UNIQUE
-- index itself; no further index is needed.
