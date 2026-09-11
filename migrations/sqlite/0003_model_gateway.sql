-- G03 migration 0003: model gateway durability. Turn-scoped model requests,
-- canonical usage, normalized conversation messages and pending tool calls.
-- Token deltas are transient; only final state is durable here (ADR-008).
-- Immutable after release (ADR-012).

CREATE TABLE model_requests(
  request_id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions(session_id),
  turn_id TEXT NOT NULL REFERENCES turns(turn_id),
  provider_instance TEXT NOT NULL,
  provider TEXT NOT NULL,
  model_id TEXT NOT NULL,
  provider_model_id TEXT NOT NULL,
  strategy TEXT NOT NULL DEFAULT 'DIRECT',
  state TEXT NOT NULL CHECK(state IN
    ('REQUESTED','DISPATCHED','STREAMING','COMPLETED','FAILED','CANCELLED','INTERRUPTED')),
  attempt INTEGER NOT NULL CHECK(attempt >= 1),
  correlation_id TEXT NOT NULL,
  committed INTEGER NOT NULL DEFAULT 0 CHECK(committed IN (0,1)),
  committed_at TEXT,
  requested_at TEXT NOT NULL,
  dispatched_at TEXT,
  first_token_at TEXT,
  finished_at TEXT,
  finish_reason TEXT,
  error_kind TEXT,
  error_code TEXT,
  error_message_safe TEXT,
  response_json TEXT
);

CREATE INDEX model_requests_turn_idx ON model_requests(turn_id, request_id);
CREATE INDEX model_requests_session_idx ON model_requests(session_id, request_id);
CREATE INDEX model_requests_nonterminal_idx
  ON model_requests(state)
  WHERE state IN ('REQUESTED','DISPATCHED','STREAMING');

CREATE TABLE model_usage(
  request_id TEXT PRIMARY KEY REFERENCES model_requests(request_id),
  input_tokens INTEGER,
  output_tokens INTEGER,
  cache_read_tokens INTEGER,
  cache_write_tokens INTEGER,
  reasoning_tokens INTEGER,
  total_tokens INTEGER,
  cost_usd REAL,
  cost_source TEXT,
  pricing_source TEXT,
  pricing_version TEXT,
  recorded_at TEXT NOT NULL
);

CREATE INDEX model_usage_request_idx ON model_usage(request_id);

CREATE TABLE turn_messages(
  message_id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions(session_id),
  turn_id TEXT NOT NULL REFERENCES turns(turn_id),
  ordinal INTEGER NOT NULL CHECK(ordinal >= 0),
  role TEXT NOT NULL CHECK(role IN ('system','user','assistant','tool')),
  blocks_json TEXT NOT NULL,
  partial INTEGER NOT NULL DEFAULT 0 CHECK(partial IN (0,1)),
  created_at TEXT NOT NULL,
  UNIQUE(turn_id, ordinal)
);

CREATE INDEX turn_messages_session_idx ON turn_messages(session_id, turn_id, ordinal);

CREATE TABLE model_tool_calls(
  call_id TEXT PRIMARY KEY,
  request_id TEXT NOT NULL REFERENCES model_requests(request_id),
  turn_id TEXT NOT NULL REFERENCES turns(turn_id),
  provider_call_id TEXT,
  tool_name TEXT NOT NULL,
  arguments_json TEXT NOT NULL,
  status TEXT NOT NULL CHECK(status IN ('arguments_complete','validated','invalid')),
  created_at TEXT NOT NULL
);

CREATE INDEX model_tool_calls_request_idx ON model_tool_calls(request_id, call_id);
CREATE INDEX model_tool_calls_turn_idx ON model_tool_calls(turn_id, call_id);
