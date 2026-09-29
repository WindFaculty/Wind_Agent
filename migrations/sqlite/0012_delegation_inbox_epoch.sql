-- WA04 migration 0012: the incarnation token of an inbox row, and a
-- whole-backlog index for the driver loop.
--
-- 0011 created `task_event_inbox` for a worker result that arrives before the
-- scheduler can advance the parent. It has no epoch column, and
-- `Driver::InboxEvent` requires one. `LeaseTable` restarts `next_generation` at
-- 0 in every fresh table, so after a restart a pre-restart zombie presents a
-- generation the current lease also has; only the epoch refuses it, and only
-- the WRITER of the row knows which incarnation it ran under.
--
-- Deriving it instead would be unsound, and the reason is worth writing down
-- because it looks so close. `DelegationWriter::scheduler_epoch` derives the
-- epoch as `1 + MAX(generation)` over `task_assignments`, and that value GROWS
-- WITHIN one incarnation as dispatches accumulate. The epoch a row was written
-- under is a per-assignment CONSTANT. So the two are different numbers, and a
-- derivation would refuse the fifth dispatch of a perfectly healthy scheduler.
--
-- 0011 is released (ADR-012), so this is additive: one ADD COLUMN, one CREATE
-- INDEX. No released index is dropped and no released row is rewritten.

-- ---------------------------------------------------------------------------
-- 1. `task_event_inbox.scheduler_epoch` -- which incarnation wrote this row.
-- ---------------------------------------------------------------------------
-- NULL is a first-class value, not "unset": NULL means the row predates this
-- column, and nothing else. The driver maps NULL to epoch 0 and refuses the
-- result with `InboxOutcome::StaleEpoch` rather than guessing, because a fresh
-- database reports epoch 1 and `0 < 1` is the only comparison that can be made
-- from "unknown". Fail-closed is the direction that cannot accept a zombie.
ALTER TABLE task_event_inbox ADD COLUMN scheduler_epoch INTEGER;

-- ---------------------------------------------------------------------------
-- 2. task_event_inbox_backlog_idx -- the driver's drain, not one task's.
-- ---------------------------------------------------------------------------
-- 0011's `task_event_inbox_unconsumed_idx` is `(task_id, seq)`, partial on
-- `consumed_at_ms IS NULL`, and it serves the per-task query
-- `TaskEventInboxRepository::unconsumed` verbatim. The driver reads the WHOLE
-- backlog in `seq` order, and walking that index for it needs a sort of the
-- unconsumed rows.
--
-- This index is `(seq)`, partial on the same predicate, which is already the
-- order the driver wants: the drain becomes an ordered index scan with no temp
-- b-tree, the same shape as the three sweeps 0011 added. The released index
-- stays: per-task drain is still a real query.
--
--   SELECT seq, task_id, generation, kind, payload, received_at_ms,
--          scheduler_epoch
--     FROM task_event_inbox
--    WHERE consumed_at_ms IS NULL
--      AND kind IN ('worker_result', 'worker_heartbeat')
--    ORDER BY seq
--    LIMIT :batch;
--
-- The `kind IN (...)` predicate is the driver's vocabulary, not a store
-- constraint: a kind the driver has no `InboxEvent` variant for is not
-- delivered, and is therefore never consumed either. That is deliberate and
-- fail-closed -- an unreadable row is an operator's problem, not something to
-- delete on a guess.
CREATE INDEX task_event_inbox_backlog_idx
  ON task_event_inbox(seq)
  WHERE consumed_at_ms IS NULL;
