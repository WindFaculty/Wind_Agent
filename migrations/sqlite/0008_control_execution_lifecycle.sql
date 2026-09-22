-- P01: control-execution cancellation and reconciliation lifecycle.
-- Additive only: 0007 stays immutable for databases that already applied it.
--   cancel_requested_at  durable cancel acknowledgement (never proof the
--                        effect stopped; it records the request).
--   reconciled_at        when an operator/startup reconcile decided.
--   reconcile_json       bounded decision record (policy + reason).

ALTER TABLE control_executions ADD COLUMN cancel_requested_at TEXT;
ALTER TABLE control_executions ADD COLUMN reconciled_at TEXT;
ALTER TABLE control_executions ADD COLUMN reconcile_json TEXT;
