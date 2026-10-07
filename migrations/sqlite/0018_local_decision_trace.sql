-- Local Decision Model durable trace (Desktop V1, desktop/13).
--
-- The local decision trace is app-local: decisions the local model produced,
-- runtime log lines and telemetry samples. It is intentionally separate from
-- host/session state. This migration is the next free number in the
-- `desktop/13-local-model-runtime-contract` branch (foundation head is 0016);
-- `03/04` use 0018 in their own branches, so integration renumbers.
--
-- Values are honest by construction: `confidence` and the telemetry columns
-- are NULL when the engine did not report them (never a fabricated 0);
-- `fallback` is recorded as 0/1, `result` as the frozen union
-- (accepted/rejected/unknown).

CREATE TABLE IF NOT EXISTS decision_records (
    id TEXT PRIMARY KEY,
    at_ms INTEGER NOT NULL,
    kind TEXT NOT NULL,
    input TEXT NOT NULL,
    output TEXT NOT NULL,
    confidence REAL,
    latency_ms INTEGER NOT NULL,
    fallback INTEGER NOT NULL,
    fallback_reason TEXT,
    result TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS decision_records_at_idx
    ON decision_records(at_ms DESC);

CREATE INDEX IF NOT EXISTS decision_records_kind_at_idx
    ON decision_records(kind, at_ms DESC);

CREATE TABLE IF NOT EXISTS decision_logs (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    at_ms INTEGER NOT NULL,
    level TEXT NOT NULL,
    message TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS decision_telemetry (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    at_ms INTEGER NOT NULL,
    decode_tps REAL,
    prefill_tps REAL,
    context_used_pct REAL,
    vram_used_mb INTEGER
);

CREATE INDEX IF NOT EXISTS decision_telemetry_at_idx
    ON decision_telemetry(at_ms DESC);
