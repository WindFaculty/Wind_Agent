-- P3.1: the router's raw per-attempt facts.
--
-- `model_requests` (0003) already persists one row per LOGICAL request as the
-- AGENT layer sees it, keyed by session_id/turn_id. This table persists what
-- the ROUTER saw: one row per PHYSICAL attempt. They are not two shapes of one
-- fact, because they do not describe the same thing.
--
--   * An attempt the gateway made and abandoned before the agent ever had a row
--     -- a candidate the access policy skipped, a route that failed to spawn --
--     is real work against a real provider, and it appears nowhere in
--     `model_requests`.
--   * `model_requests.attempt` counts agent-visible attempts. `route_attempt`
--     counts attempts on ONE route, so a fallback chain walks route_attempt
--     1 -> 1 across different models (dispatch.rs:233 reads it from
--     `attempts_for_route`, not from a request-scoped counter).
--   * The gateway does not know session_id or turn_id, and that is not an
--     oversight to paper over: a row keyed to an invented session would join
--     against a real one forever and report as if it belonged to a conversation
--     that never issued it. So this table carries no session and no turn.
--
-- KEYED BY (request_id, request_attempt)
--
-- `request_attempt` is the gateway's own monotonic counter within one logical
-- request, incremented once per dispatched candidate (dispatch.rs:258), and
-- exactly one of the two match arms -- success or failure -- records against
-- it. So the pair is unique, and the route dimension is not needed to make it
-- so.

CREATE TABLE model_request_attempts(
  request_id TEXT NOT NULL,
  request_attempt INTEGER NOT NULL CHECK(request_attempt >= 1),
  route_attempt INTEGER NOT NULL CHECK(route_attempt >= 1),
  model_id TEXT NOT NULL,
  provider_id TEXT NOT NULL,
  instance_id TEXT NOT NULL,
  outcome TEXT NOT NULL CHECK(outcome IN ('success','failure')),

  -- Decomposed out of ModelOutcome instead of storing its serde form, which is
  -- an object (`{"success":{"tool_args_invalid":false}}`). A column you cannot
  -- write `WHERE tool_args_invalid = 1` against is a column nobody will query.
  tool_args_invalid INTEGER NOT NULL DEFAULT 0 CHECK(tool_args_invalid IN (0,1)),

  -- The DENOMINATOR of invalid_tool_arg_rate. Persisted because the tracker
  -- consumes this fact and a replay from raw facts cannot rebuild the rate
  -- without it: without the denominator, replay reports no samples at all,
  -- which reads as a model that never emitted a call rather than one whose
  -- emission history was not recorded.
  tool_emission TEXT NOT NULL CHECK(tool_emission IN ('no_tool_call','tool_call_emitted')),

  latency_ms INTEGER NOT NULL CHECK(latency_ms >= 0),
  fallback INTEGER NOT NULL DEFAULT 0 CHECK(fallback IN (0,1)),
  committed INTEGER NOT NULL DEFAULT 0 CHECK(committed IN (0,1)),
  error_kind TEXT,
  failure_phase TEXT,

  -- Nullable, and NULL is not 0. A NULL says the provider did not report this
  -- value; a 0 says the call consumed zero tokens, which is a stronger and
  -- usually wrong claim. Usage is Optional on the raw event for exactly this
  -- reason (profile_instrumentation.rs, `usage: Option<Usage>`).
  input_tokens INTEGER,
  output_tokens INTEGER,
  cache_read_tokens INTEGER,
  cache_write_tokens INTEGER,
  reasoning_tokens INTEGER,
  total_tokens INTEGER,
  cost_usd REAL,
  cost_source TEXT,

  -- Always NULL today, and left NULL deliberately rather than defaulted to a
  -- placeholder string. The router has no revision source: SampleIdentity::new
  -- defaults it to UNKNOWN_REVISION because the value genuinely is unknown
  -- (model_profile.rs, the asymmetry P3.4 records). A column that were filled
  -- with 'unknown' by a default would be indistinguishable from one where
  -- someone did the work and learned nothing. The remaining raw facts the
  -- roadmap lists -- agent_version, tool_schema_version, prompt/contract
  -- version, task class, workflow, effort -- are not given columns here for
  -- the same reason: the router does not receive them at all (P3.4 measured
  -- this), so four permanently-NULL columns would document an intention rather
  -- than a capability. They arrive when the request schema carries them.
  model_revision TEXT,

  recorded_at TEXT NOT NULL,
  recorded_at_ms INTEGER NOT NULL,
  PRIMARY KEY(request_id, request_attempt)
);

-- Retention purges by age, so the age is the leading column of its index.
CREATE INDEX model_request_attempts_recorded_idx
  ON model_request_attempts(recorded_at);

-- Every P3.3 replay and every per-model profile rebuild reads one model's rows.
CREATE INDEX model_request_attempts_model_idx
  ON model_request_attempts(model_id, recorded_at);