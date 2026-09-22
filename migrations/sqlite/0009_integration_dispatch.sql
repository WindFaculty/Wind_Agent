-- P03: durable production integration dispatch and receipts.
-- The execution gate persists the intent before any external effect and the
-- receipt after it. An interrupted operation (host/plugin crash between the
-- effect and the receipt) is reconciled at startup from this record plus the
-- integration's own artifact evidence; it is never blindly re-run.

CREATE TABLE integration_operations(
  operation_id TEXT PRIMARY KEY,
  attempt_id TEXT NOT NULL,
  tool TEXT NOT NULL,
  tool_version INTEGER NOT NULL,
  integration_id TEXT NOT NULL,
  holder TEXT NOT NULL,
  generation INTEGER NOT NULL,
  phase TEXT NOT NULL,
  arguments_json TEXT NOT NULL,
  resources_json TEXT NOT NULL,
  lease_ids_json TEXT NOT NULL,
  started_at_ms INTEGER NOT NULL,
  updated_at_ms INTEGER NOT NULL
);

CREATE INDEX integration_operations_pending_idx
  ON integration_operations(phase, started_at_ms);

CREATE TABLE integration_receipts(
  operation_id TEXT PRIMARY KEY REFERENCES integration_operations(operation_id),
  status TEXT NOT NULL,
  effect_status TEXT NOT NULL,
  receipt_json TEXT NOT NULL
);
