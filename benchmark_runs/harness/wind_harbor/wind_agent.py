"""Wind Agent CLI adapter for Harbor (Terminal-Bench 2.1).

Wind is a Windows-first coding agent. The frozen release SHA also builds for
x86_64-unknown-linux-gnu, so this adapter uploads that binary into the task
container and drives it with one non-interactive turn:

    wind --workspace <workdir> run "$(cat /tmp/wind-instruction.txt)" --json

Pinned benchmark configuration (P34.3.1, never changed between runs):
  provider            kira (https://kiraai.vn/api/v1, OpenRouter-compatible)
  model               deepseek-v4-flash-free
  credential          env://KIRAAI_API_KEY

Adapter 0.5.0 (P40, deadline + fallback repair). Still only the generated
`providers.toml` changed -- the agent loop, tools and prompts are untouched.
The 0.4.0 campaign scored 5/54 = 9.26%, and 28 of its 49 failures were
`FAIL_MODEL_LATENCY`, all of them the same defect:
  * `gateway.max_request_duration_ms` 120000 -> 900000. The gateway cap
    CLAMPS the per-instance `overall_timeout_ms = 600000`, so the configured
    600s deadline never applied and every request was cut at 120s
    (`elapsed_ms=120005`) on a healthy stream whose first visible token took
    263.6s. The cap must sit above the instance deadline.
  * `first_token_timeout_ms` 120000 -> 300000, above the measured TTFT.
  * `fallback_enabled` false -> true, with `kira/glm-5.3-free` as the ordered
    fallback. The routing budget refuses a same-route retry once the deadline
    has elapsed, so a deadline-exhausted primary previously ended the task.
    A run with fallback is NOT a pure single-model measurement: report it as
    "<primary> with <fallback> fallback".
  * `[agent] model_route = "in_process"`. The task container uploads only the
    `wind` binary; there is no standalone `wind-router` service in the image,
    and the default `model_route = "router"` is fail-closed, so a live provider
    (`protocol = "openrouter"`) aborted the first model step with "live model
    provider requires the standalone router". `in_process` resolves the same
    providers through the in-process model gateway.

Adapter 0.4.0 (qwen3.8-flash campaign, 2026-09-17). Only the generated
`providers.toml` changed -- the agent loop, tools and prompts are untouched:
  * `[routing.cost] mode = "authorized_paid_fallback"` with an explicit
    provider+model authorization for the requested model (the KiraAI catalog
    marks it `is_free = false`, so the P36 fail-closed policy would otherwise
    deny it before any network call);
  * `max_input_tokens` 100000 -> 200000, matching the requested model's
    declared 1,000,000-token input limit instead of the free-pool cap. The
    P34 cap produced deterministic `context budget exceeded` rejections;
  * P35 rate-limit cooldown / circuit-breaker values pinned explicitly.
  P37.1: the provider/endpoint/credential env are overridable with
  WIND_HARBOR_PROVIDER / WIND_HARBOR_ENDPOINT / WIND_HARBOR_CREDENTIAL_ENV.
  When they are set the run is a separate benchmark (different provider) and
  must be reported as such, not as the P34 pinned configuration.
  reserved output     16384 tokens per request
  gateway input cap   100000 tokens
  gateway retry       5 attempts, 2s..20s bounded backoff (KiraAI enforces
                      18 requests/minute per key; 2026-09-16 observation;
                      doctor config range is 1..=5 attempts)
  approval policy     auto-allow (no approval channel inside the container)
  temperature         not sent by wind 0.1.0; provider default applies

Exit-code contract (docs/contracts/cli.md, frozen at P22):
  `wind run --json` prints the CodingReport and exits 0 on Completed, 12 on
  Cancelled and 70 (INTERNAL) on Failed -- including ordinary task failures
  that the agent reports in the payload. A non-zero exit is therefore NOT by
  itself a harness error. Adapter 0.2.0 classifies a non-zero exit as:

    * provider/API exception when the payload reason matches a provider
      outage marker (rate limit, overload, 5xx, connection, context window);
      these map to harbor's retryable ApiError subclasses;
    * agent outcome (no exception) when a well-formed CodingReport payload
      was produced -- the verifier reward is the authority on task success;
    * exit 70 on the turn's own wall-clock budget is always an agent outcome
      (G5.3), never a provider exception, however the run's log reads;
    * NonZeroAgentExitCodeError only when no usable payload was produced.

  Adapter 0.2.0 also downloads the workspace `.wind/state` database and the
  `.wind/runtime/logs` journals after every run so the preflight can check the
  replay invariant (P34.3.3) and artifact integrity (P34.3.4) from real
  session data instead of trusting the final report.

Adapter 0.7.0 (G5.3 + G6). Two changes, both to the harness budget, neither to
the agent loop, tools or prompts:
  * G5.3: an exit-70 turn that stopped on its own wall-clock budget keeps its
    report. The turn DID work (the 2026-09-26 router run committed mutations in
    8 of 10 trials) and the verifier reward is the authority on task success,
    so a budget stop is an outcome, not a harness error. The stop reason is
    matched exactly (`WALL_CLOCK_REASON`) instead of scanning the run's log for
    provider markers.
  * G6.2: `max_wall_ms` 780000 -> 1380000, sized against harbor's resolved
    agent deadline (`task timeout_sec * -AgentTimeoutMultiplier`, 1500s for
    overfull-hbox) minus the same 120s teardown margin the 900s/780s pair had.
    A run using these settings is NOT comparable to the pinned P34 numbers and
    must be reported as a separate configuration.
"""

from __future__ import annotations

import asyncio
import json
import os
import shlex
import tempfile
from pathlib import Path

from harbor.agents.base import BaseAgent
from harbor.agents.capabilities import AgentCapabilities
from harbor.agents.installed.base import (
    AgentAuthenticationError,
    ApiConnectionClosedError,
    ApiInternalServerError,
    ApiOverloadedError,
    ApiRateLimitError,
    ApiResponseStalledError,
    ContextWindowExceededError,
    NonZeroAgentExitCodeError,
)
from harbor.environments.base import BaseEnvironment
from harbor.models.agent.context import AgentContext

_HERE = Path(__file__).resolve().parent
DEFAULT_BINARY = _HERE.parent / "wind-linux-x86_64-musl" / "wind"
DEFAULT_ROUTER_BINARY = _HERE.parent / "wind-linux-x86_64-musl" / "wind-router"
REMOTE_BIN = "/usr/local/bin/wind"
REMOTE_ROUTER_BIN = "/usr/local/bin/wind-router"
REMOTE_INSTRUCTION = "/tmp/wind-instruction.txt"
DEFAULT_MODEL = "deepseek-v4-flash-free"
# P36 pinned benchmark provider (KiraAI). P37.1: the provider/endpoint/model
# are overridable per run through WIND_HARBOR_* environment variables.
#
# The historical default was `KIRA_API_KEY`, kept here so old runs stayed
# reproducible. That name was then rotated away, so leaving it as the *active*
# default only ever produced a run that 401s. It survives as
# HISTORICAL_CREDENTIAL_ENV; set WIND_HARBOR_CREDENTIAL_ENV to it if you are
# deliberately re-running a pre-rotation job. Through `run_bench.ps1` this
# value is not consulted at all -- the script exports
# WIND_HARBOR_CREDENTIAL_ENV from its own -CredentialEnv.
HISTORICAL_CREDENTIAL_ENV = "KIRA_API_KEY"
CREDENTIAL_ENV = "KIRAAI_API_KEY"
PROVIDER_ID = "kira"
PROVIDER_ENDPOINT = "https://kiraai.vn/api/v1"
MAX_LOG_BYTES = 4 * 1024 * 1024
ADAPTER_VERSION = "0.7.0"

# --- ADR-017 Phase 6: standalone router wiring -------------------------------
# The historical benchmark image ships only the `wind` binary, so
# `model_route = "in_process"` was forced. With the router binary uploaded too,
# the two are both present and the route is an operator choice.
#
# `WIND_HARBOR_ROUTER=1` starts `wind-router` inside the task container and
# points Wind at it. Absent (the default) nothing changes, so every previous
# run stays reproducible.
ROUTER_ADDR = "127.0.0.1:8099"
ROUTER_TOKEN = "bench-local-token"
ROUTER_DB = ".wind/router.db"
ROUTER_CONFIG = ".wind/router.json"

# Transport bounds, shared by BOTH routes so a router run and an in_process run
# are comparable. The 26/09 root-cause analysis found these are the parameters
# that decide the score: 12% of requests burn the full attempt budget (362s in
# practice) and die, and two of those consume an entire 780s turn.
#
# `attempt_timeout_ms` is the gateway cap. It is deliberately kept equal to the
# instance `overall_timeout_ms` so no cap silently overrides a configured
# deadline -- that inversion is what lost 28/49 tasks at P40.
CONNECT_TIMEOUT_MS = 15000
FIRST_TOKEN_TIMEOUT_MS = 300000
IDLE_TIMEOUT_MS = 180000
OVERALL_TIMEOUT_MS = 300000
ATTEMPT_TIMEOUT_MS = 360000


def use_router() -> bool:
    return os.environ.get("WIND_HARBOR_ROUTER", "").strip() in {"1", "true", "yes"}


def model_route() -> str:
    return "router" if use_router() else "in_process"

# P40: ordered fallback candidates per provider, as catalog model ids. The
# qwen3.8-flash campaign ran with `fallback_enabled = false`, so a request that
# hit the provider deadline simply failed: the routing budget rejected the
# same-route retry because the deadline had already elapsed, and 28/49 tasks
# died that way. A verified free model on the same provider is the cheapest
# way to keep a slow primary from ending the task. An unknown provider gets an
# empty list, which leaves the run single-route rather than guessing a model
# id that may not resolve.
# P40.1: emptied on 2026-09-27. `kira/glm-5.3-free` no longer resolves on
# the provider, and it was never a free model in any case that survived: of the
# four Free-class kira records in the static catalog, only `qwen3.8-flash` still
# resolves and it is Paid. The provider's whole catalog has exactly one free
# entry, `hy-image-v3.5-free`, which is an image model. A fallback id that
# cannot resolve turns `RETRY_THEN_SWITCH` into a dead branch instead of a
# rescue, so the runs below go single-route on purpose: the G2 A/B already
# changes the route (`in_process` -> `router`) and adding a second model as a
# third moving part would make the comparison unreadable.
FALLBACK_MODELS: dict[str, list[str]] = {}


def fallback_models() -> list:
    return FALLBACK_MODELS.get(provider_id(), [])


def _toml_str_array(values: list) -> str:
    return "[" + ", ".join(json.dumps(value) for value in values) + "]"


def provider_id() -> str:
    return os.environ.get("WIND_HARBOR_PROVIDER", PROVIDER_ID)


def provider_endpoint() -> str:
    return os.environ.get("WIND_HARBOR_ENDPOINT", PROVIDER_ENDPOINT)


def credential_env() -> str:
    return os.environ.get("WIND_HARBOR_CREDENTIAL_ENV", CREDENTIAL_ENV)

_RATE_LIMIT_MARKERS = (
    "429",
    "rate limit",
    "rate-limit",
    "ratelimit",
    "too many requests",
    "quota exceeded",
    # KiraAI returns its 18 requests/minute limit message in Vietnamese.
    "giới hạn cuộc gọi",
    "yêu cầu/phút",
    "vui lòng đợi",
)
_OVERLOADED_MARKERS = (
    "temporarily unavailable",
    "overloaded",
    "service unavailable",
    "service is unavailable",
)
_SERVER_ERROR_MARKERS = (
    "provider_internal",
    "providerinternal",
    "internal server error",
    "bad gateway",
    "gateway timeout",
    "provider returned http",
    "http 500",
    "http 502",
    "http 503",
    "http 504",
)
_CONNECTION_MARKERS = (
    "connection reset",
    "connection closed",
    "connection refused",
    "connection aborted",
    "empty stream body",
    "broken pipe",
    "tls handshake",
    "dns error",
    "error sending request",
)
_STALLED_MARKERS = (
    "stream_interrupted",
    "streaminterrupted",
    "stream interrupted",
    "stream failed",
    "response stalled",
    "idle stream timeout",
    "first-token timeout",
    "overall model request timeout",
)
_CONTEXT_MARKERS = (
    "context_overflow",
    "contextoverflow",
    "context overflow",
    "context window",
    "context length",
    "context_length_exceeded",
    "maximum context",
    "context budget exceeded",
)
_AUTH_MARKERS = (
    "invalid or expired session token",
    "invalid api key",
    "authentication failed",
    "unauthorized",
    "http 401",
)
# G5.3: the turn stopped on its OWN wall-clock budget, not on a provider fault.
# `WALL_CLOCK_REASON` is the exact string wind uses
# (agent/wind-agent/src/termination/stop_condition.rs:13) and it exits 70.
_WALL_CLOCK_MARKERS = (
    "wall-clock budget exhausted",
    "wall clock budget exhausted",
)

PROVIDERS_TOML = """config_version = 1
default_instance = "{instance_id}"

[gateway]
max_concurrent_requests = 2
# P40: the gateway cap CLAMPS the per-instance `overall_timeout_ms` below
# (`min`, see wind-model gateway.stream). The P34 value of 120000 silently
# overrode the instance's deadline, so every request was cut at 120s regardless
# of configuration -- 28 of 49 failures in the qwen3.8-flash campaign were
# `FAIL_MODEL_LATENCY` with elapsed_ms=120005, on a healthy stream that needed
# 263.6s to its first visible token. The cap must sit above the instance
# deadline, and the instance deadline must sit well inside harbor's 900s agent
# timeout so the loop can still finalize and report.
max_request_duration_ms = 360000
# The requested benchmark model declares input_limit = 1,000,000 tokens
# (KiraAI /api/v1/models, 2026-09-17). The P34-pinned 100,000 cap produced
# deterministic `context budget exceeded` rejections on high-context tasks,
# so the agent budget is pinned to 200,000 here: still far below the model
# limit, but above the observed task contexts.
max_input_tokens = 200000
max_output_tokens = 32768
retry_max_attempts = 5
retry_base_backoff_ms = 2000
retry_max_backoff_ms = 20000
# P40: a request that exhausts the primary's deadline used to end the task --
# the routing budget refuses a retry once the deadline has passed, so with no
# fallback there was no second chance. Candidates come from
# FALLBACK_MODELS[provider]; an empty list makes this a no-op.
fallback_enabled = true
buffer_events = 64
rate_limit_cooldown_ms = 20000
circuit_breaker_failure_threshold = 3
circuit_breaker_cooldown_ms = 30000

[agent]
model = "{model}"
# ADR-017 Phase 6. "router" (the default) is fail-closed: a live provider under
# it aborts the first model step with "live model provider requires the
# standalone router" unless a router is reachable. The adapter uploads the
# router binary and starts it when WIND_HARBOR_ROUTER=1; otherwise the image
# ships only `wind`, so the run has to opt out with "in_process".
model_route = "{model_route}"
reserved_output_tokens = 16384
safety_reserve_tokens = 512
context_strategy = "reject"

[[instance]]
id = "{instance_id}"
provider = "{provider_id}"
protocol = "openrouter"
endpoint = "{endpoint}"
credential_ref = "env://{credential_env}"
model = "{model}"
fallback_models = {fallback_models}
connect_timeout_ms = {connect_timeout_ms}
# Measured TTFT for this model: 263.6s to the first visible token. Reasoning
# deltas count as stream activity (stream_invariants.rs invariant #2), so this
# only bounds a provider that sends nothing at all -- keep it above the real
# TTFT so a slow-but-alive stream is never mistaken for a dead one.
first_token_timeout_ms = {first_token_timeout_ms}
idle_timeout_ms = {idle_timeout_ms}
# P40: one request may not eat the whole 780s turn budget, or a single slow
# model call strands the trial until harbor's 900s agent timeout. 300s still
# covers the measured 263.6s time-to-first-visible-token with a little room.
overall_timeout_ms = {overall_timeout_ms}

# The benchmark model is a paid/partner model on the provider side
# (`is_free = false`), so the catalog declares it Paid and the run must carry
# an explicit provider+model authorization. P40: the fallback candidates are
# free models on the same provider, which any cost mode admits, so the
# authorization below is only needed for the primary.
[routing.cost]
mode = "authorized_paid_fallback"
unknown_model_policy = "deny"

[[routing.cost.authorized_paid_models]]
provider = "{provider_id}"
model = "{model}"
enabled = true
"""

# `WIND_ROUTER_CONFIG` for the standalone router (ADR-017 Phase 6). It is a
# different vocabulary from providers.toml: the router owns the credential pool,
# the quota groups and its own timeout layer, and Wind never sees the key.
#
# The timeout values mirror the in-process gateway on purpose, so the two routes
# are comparable: `attempt_timeout_ms` matches the gateway cap and
# `first_meaningful_event_timeout_ms` matches the in-process first-token bound.
# G2: `is_meaningful_event` (wind-router/src/timeout.rs) used to count
# `ReasoningDelta` as meaningful, exactly like the in-process
# `assembler::saw_activity`, so neither route could bound a model that only
# thinks. Both routes now key their first-token gate on visible output
# (`FirstVisibleOutputTimeout` on the router side, `assembler::saw_visible_output`
# on the in-process side) and leave the idle gate on activity, so the two routes
# are again equivalent. Note the key name below stayed on the old spelling on
# purpose: it is the external wire contract, and `first_visible_output_timeout_ms`
# is accepted as an alias.
ROUTER_JSON = """{{
  "service": {{
    "token": "{router_token}",
    "timeouts": {{
      "attempt_timeout_ms": {attempt_timeout_ms},
      "first_meaningful_event_timeout_ms": {first_event_timeout_ms},
      "stream_idle_timeout_ms": {stream_idle_timeout_ms},
      "transport_cleanup_grace_ms": 4000,
      "min_viable_attempt_budget_ms": 500
    }},
    "dispatch": {{
      "max_total_attempts": 5,
      "max_attempts_per_key": 3,
      "max_transport_slots": 2,
      "max_pending_requests": 64,
      "retry_max_attempts": 3,
      "retry_base_backoff_ms": 2000,
      "retry_max_backoff_ms": 20000
    }},
    "retention": {{
      "terminal_retention_ms": 86400000,
      "max_terminal_requests": 1000,
      "prune_interval_ms": 3600000
    }}
  }},
  "providers": [
    {{
      "id": "{instance_id}",
      "provider": "{provider_id}",
      "protocol": "openrouter",
      "endpoint": "{endpoint}",
      "credential_ref": "env://{credential_env}",
      "model": "{model}",
      "connect_timeout_ms": {connect_timeout_ms},
      "first_token_timeout_ms": {first_token_timeout_ms},
      "idle_timeout_ms": {idle_timeout_ms},
      "overall_timeout_ms": {overall_timeout_ms},
      "max_output_tokens": 32768
    }}
  ],
  "credentials": [
    {{
      "credential_id": "cred_{provider_id}_bench_01",
      "secret_ref": "env://{credential_env}",
      "provider_id": "{provider_id}",
      "quota_group": "{provider_id}:bench",
      "concurrency_limit": 2
    }}
  ],
  "quota": {{
    "default_rate_limit_cooldown_ms": 20000,
    "max_rate_limit_cooldown_ms": 300000,
    "auth_quarantine_ms": 300000,
    "probe_lease_ms": 30000
  }},
  "access": {{
    "mode": "authorized_paid_fallback",
    "unknown_model_policy": "deny",
    "authorized_paid_models": [
      {{"provider": "{provider_id}", "model": "{model}", "enabled": true}}
    ]
  }},
  "gateway": {{
    "max_input_tokens": 200000,
    "max_output_tokens": 32768,
    "max_request_duration_ms": {attempt_timeout_ms},
    "max_concurrent_requests": 2,
    "buffer_events": 64,
    "rate_limit_cooldown_ms": 20000,
    "circuit_breaker_failure_threshold": 3,
    "circuit_breaker_cooldown_ms": 30000
  }},
  "budget": {{
    "cap_usd": 20.0,
    "max_inflight": 2
  }}
}}
"""

POLICY_TOML = """version = 1
default_read_only = "ALLOW"
default_mutation = "ALLOW"
default_external = "DENY"
hard_deny_outside_workspace = true
hard_deny_sandbox_unavailable = true

[[rules]]
rule_id = "allow.process"
decision = "ALLOW"
side_effect_class = "PROCESS"
priority = 10
reason = "benchmark profile: there is no interactive approval channel inside the task container"
"""

SANDBOX_TOML = """default_profile = "full-access"
process_profile = "full-access"
allow_full_access = true
require_process_isolation = false
require_network_isolation = false
"""

TOOLS_TOML = """default_sandbox_profile = "full-access"
process_sandbox_profile = "full-access"
max_model_calls = 60
max_tool_calls = 200
max_repair_rounds = 4
# G6.2: harbor wraps the WHOLE adapter `run()` in
# `asyncio.wait_for(..., timeout=agent_timeout_sec)` (harbor/trial/trial.py:554)
# and the resolved deadline is
#   min(task [agent] timeout_sec, --agent-max-timeout) * --agent-timeout-multiplier
# so the turn budget must stay strictly BELOW that, with room for the adapter to
# read the usage, download `.wind/state` + the runtime journals and let the
# verifier run. Harbor's `asyncio.wait_for` cancels the exec and discards its
# output, so a turn that is cut off produces NO report at all.
#
# The binding case is `overfull-hbox`, the only task in tasks-30.txt below
# 900s: 750s * 2.0 (run_bench.ps1 -AgentTimeoutMultiplier) = 1500s. 780000
# (13 min) was above that 1500s-equivalent before the multiplier existed, and
# the trial died at exactly 750.0s with an empty report. 1380000 keeps the same
# 120s teardown margin the 900s/780s pair had (measured teardown on the
# 2026-09-26 runs was 3-4s). The previous 2100000 (35 min) was unreachable for
# the same reason: with the 120s request cap gone, tasks legitimately run longer
# and every trial died as AgentTimeoutError with an empty report.
#
# A single global value cannot cover every task: any task whose
# `timeout_sec * multiplier` falls below this still dies. `modernize-scientific-
# stack` (600s) is such a task in terminal-bench-2.1; it is not in tasks-30.txt.
max_wall_ms = 1380000
verification_mode = "auto"
mutation_gate = "auto"
"""

AGENTS_TOML = """default = "coder"

[general]
instruction = "Help with the user's request. Inspect before acting, keep changes minimal and report evidence."
capabilities = ["fs.read", "git.read"]

[coder]
instruction = "Act as a coding agent on this repository. Work in small steps: inspect the relevant files before changing anything, then make the smallest correct change with the file tools. Never describe a change instead of making it: if the task requires an edit, call the write, edit or patch tool. Do not repeat a tool call whose result you already have unless the workspace changed. Run the required checks and read their output before claiming success; never claim success without deterministic verification. When the work is done, stop calling tools and reply with a short summary of the change, the checks run and any unresolved issue."
capabilities = ["fs.read", "fs.write", "process.exec", "git.read"]

[tester]
instruction = "Identify the deterministic verification command, run it through the tool pipeline and report failures with exact output."
capabilities = ["fs.read", "process.exec", "git.read"]
"""


class WindAgent(BaseAgent):
    capabilities = AgentCapabilities()

    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self._workdir: str | None = None

    @staticmethod
    def name() -> str:
        return "wind"

    def version(self) -> str:
        return ADAPTER_VERSION

    def _binary(self) -> Path:
        override = os.environ.get("WIND_HARBOR_BINARY")
        binary = Path(override) if override else DEFAULT_BINARY
        if not binary.is_file():
            raise FileNotFoundError(
                f"wind linux binary not found at {binary}; build it with "
                "docker run -v <repo>:/src -w /src rust:1.97.1 "
                "cargo build --release -p wind-cli --locked"
            )
        return binary

    def _write_text(self, name: str, text: str) -> None:
        self.logs_dir.mkdir(parents=True, exist_ok=True)
        (self.logs_dir / name).write_text(text, encoding="utf-8")

    def _tail(self, text: str) -> str:
        if len(text) <= MAX_LOG_BYTES:
            return text
        return text[:MAX_LOG_BYTES] + "\n[truncated]\n"

    def _credential(self) -> str:
        env_name = credential_env()
        key = self._get_env(env_name)
        if not key:
            raise ValueError(
                f"{env_name} is not set; the benchmark requires a provider credential"
            )
        return key

    async def _resolve_workdir(self, environment: BaseEnvironment) -> str:
        workdir = environment.task_env_config.workdir
        if workdir:
            return workdir
        result = await environment.exec("pwd", timeout_sec=60)
        return (result.stdout or "/").strip() or "/"

    async def _ensure_ca_certificates(self, environment: BaseEnvironment) -> None:
        """Wind uses rustls-platform-verifier, which needs the system CA store.

        Minimal task images ship without ca-certificates, and the HTTP client
        then fails with "cannot build HTTP client: builder error".
        """
        probe = await environment.exec(
            "test -f /etc/ssl/certs/ca-certificates.crt || test -d /etc/pki/ca-trust",
            timeout_sec=60,
        )
        if probe.return_code == 0:
            return
        install = await environment.exec(
            "if command -v apt-get >/dev/null 2>&1; then "
            "apt-get update -qq && apt-get install -y -qq ca-certificates; "
            "elif command -v apk >/dev/null 2>&1; then apk add --no-cache ca-certificates; "
            "elif command -v dnf >/dev/null 2>&1; then dnf install -y -q ca-certificates; "
            "elif command -v yum >/dev/null 2>&1; then yum install -y -q ca-certificates; "
            "fi; update-ca-certificates 2>/dev/null || update-ca-trust 2>/dev/null || true",
            timeout_sec=900,
        )
        self._write_text(
            "wind-ca-certificates.txt",
            (install.stdout or "") + (install.stderr or ""),
        )

    def _router_binary(self) -> Path:
        override = os.environ.get("WIND_HARBOR_ROUTER_BINARY")
        binary = Path(override) if override else DEFAULT_ROUTER_BINARY
        if not binary.is_file():
            raise FileNotFoundError(
                f"wind-router linux binary not found at {binary}; build it with "
                "docker run -v <repo>:/src -w /src rust:1.97.1-alpine "
                "sh -c 'apk add musl-dev && "
                "cargo build --release --target x86_64-unknown-linux-musl -p wind-router'"
            )
        return binary

    async def _start_router(
        self, environment: BaseEnvironment, workdir: str
    ) -> None:
        """Upload and start `wind-router`, then wait until it answers.

        ADR-017 Phase 6: the router is the single retry/fallback owner and the
        only holder of the provider key. Wind talks to it over loopback HTTP and
        never resolves the credential itself.
        """
        await environment.upload_file(self._router_binary(), REMOTE_ROUTER_BIN)
        # The router has no `--version` flag: main() takes no argv and goes
        # straight into `serve_production`, so invoking it with a flag blocks
        # serving forever. Readiness is `/health/ready` instead, polled below.
        chmod = await environment.exec(
            f"chmod +x {REMOTE_ROUTER_BIN} && echo chmod-ok", timeout_sec=120
        )
        self._write_text(
            "wind-router-chmod.txt", (chmod.stdout or "") + (chmod.stderr or "")
        )
        if chmod.return_code != 0:
            raise RuntimeError(f"could not chmod {REMOTE_ROUTER_BIN}: {chmod.stderr}")

        model = self.model_name or DEFAULT_MODEL
        resolved_provider = provider_id()
        config_json = ROUTER_JSON.format(
            model=model,
            instance_id=f"{resolved_provider}-main",
            provider_id=resolved_provider,
            endpoint=provider_endpoint(),
            credential_env=credential_env(),
            router_token=ROUTER_TOKEN,
            connect_timeout_ms=CONNECT_TIMEOUT_MS,
            first_token_timeout_ms=FIRST_TOKEN_TIMEOUT_MS,
            idle_timeout_ms=IDLE_TIMEOUT_MS,
            overall_timeout_ms=OVERALL_TIMEOUT_MS,
            attempt_timeout_ms=ATTEMPT_TIMEOUT_MS,
            first_event_timeout_ms=FIRST_TOKEN_TIMEOUT_MS,
            stream_idle_timeout_ms=IDLE_TIMEOUT_MS,
        )
        remote_config = f"{workdir}/{ROUTER_CONFIG}"
        # The router writes its SQLite store and its log under .wind/, so the
        # directory has to exist before either the upload or the start.
        await environment.exec(
            f"mkdir -p {shlex.quote(workdir)}/.wind", timeout_sec=60
        )
        staged = Path(tempfile.mkstemp(prefix="wind-router-config-", suffix=".json")[1])
        staged.write_text(config_json, encoding="utf-8")
        await environment.upload_file(staged, remote_config)

        # Detach fully. `nohup ... &` alone is not enough: the backgrounded
        # process inherits the exec pipe, so the harness waits for it to close
        # and the call times out at 120s with the router actually running fine.
        # `setsid` plus redirecting all three fds to a file (and stdin from
        # /dev/null) leaves nothing open. The provider key goes to the router
        # only -- Wind never resolves it (ADR-017 Phase 6).
        start = await environment.exec(
            f"cd {shlex.quote(workdir)} && "
            f"WIND_ROUTER_ADDR={ROUTER_ADDR} "
            f"WIND_ROUTER_CONFIG={shlex.quote(remote_config)} "
            f"WIND_ROUTER_DB={shlex.quote(ROUTER_DB)} "
            f"{credential_env()}=${{{credential_env()}}} "
            f"setsid {REMOTE_ROUTER_BIN} < /dev/null > {workdir}/.wind/router.log "
            f"2>&1 & "
            f"sleep 1; echo started",
            cwd=workdir,
            env={credential_env(): self._credential()},
            timeout_sec=120,
        )
        self._write_text(
            "wind-router-start.txt", (start.stdout or "") + (start.stderr or "")
        )

        # Poll readiness until the listener answers, so a config error surfaces
        # here with the router log attached instead of as an opaque
        # first-model-step failure. `/health/ready` is deliberately outside the
        # token layer (http.rs), so the probe needs no auth. `curl` is not
        # guaranteed in every task image, hence the bash /dev/tcp fallback: an
        # open port is enough to know the process got past config load.
        host, _, port = ROUTER_ADDR.rpartition(":")
        probe = ""
        for _ in range(30):
            probe_result = await environment.exec(
                "code=$(curl -s -o /dev/null -w '%{http_code}' "
                f"http://{ROUTER_ADDR}/health/ready 2>/dev/null); "
                "if [ -n \"$code\" ] && [ \"$code\" != '000' ]; then echo \"$code\"; "
                f"elif (exec 3<>/dev/tcp/{host}/{port}) 2>/dev/null; then echo tcp; "
                "else echo 000; fi",
                cwd=workdir,
                timeout_sec=30,
            )
            probe = (probe_result.stdout or "").strip().splitlines()[-1:] or [""]
            probe = probe[0].strip()
            if probe and probe not in ("000", ""):
                break
            await asyncio.sleep(1)
        log = await environment.exec(
            f"cat {workdir}/.wind/router.log 2>/dev/null || true", timeout_sec=60
        )
        self._write_text("wind-router.log", (log.stdout or "") + (log.stderr or ""))
        if not probe or probe == "000":
            raise RuntimeError(
                f"wind-router did not answer on {ROUTER_ADDR} "
                f"(last http_code={probe!r}); see wind-router.log"
            )

    async def setup(self, environment: BaseEnvironment) -> None:
        self.logs_dir.mkdir(parents=True, exist_ok=True)
        await self._ensure_ca_certificates(environment)
        await environment.upload_file(self._binary(), REMOTE_BIN)
        version = await environment.exec(
            f"chmod +x {REMOTE_BIN} && {REMOTE_BIN} --version", timeout_sec=120
        )
        self._write_text("wind-version.txt", (version.stdout or "") + (version.stderr or ""))
        if version.return_code != 0:
            raise RuntimeError(f"wind --version failed: {version.stderr}")

        self._workdir = await self._resolve_workdir(environment)
        workdir = self._workdir

        model = self.model_name or DEFAULT_MODEL
        resolved_provider = provider_id()
        resolved_endpoint = provider_endpoint()
        resolved_credential_env = credential_env()
        config_dir = Path(tempfile.mkdtemp(prefix="wind-bench-config-"))
        (config_dir / "providers.toml").write_text(
            PROVIDERS_TOML.format(
                model=model,
                credential_env=resolved_credential_env,
                instance_id=f"{resolved_provider}-main",
                provider_id=resolved_provider,
                endpoint=resolved_endpoint,
                fallback_models=_toml_str_array(fallback_models()),
                model_route=model_route(),
                connect_timeout_ms=CONNECT_TIMEOUT_MS,
                first_token_timeout_ms=FIRST_TOKEN_TIMEOUT_MS,
                idle_timeout_ms=IDLE_TIMEOUT_MS,
                overall_timeout_ms=OVERALL_TIMEOUT_MS,
            ),
            encoding="utf-8",
        )
        (config_dir / "policy.toml").write_text(POLICY_TOML, encoding="utf-8")
        (config_dir / "tools.toml").write_text(TOOLS_TOML, encoding="utf-8")
        (config_dir / "sandbox.toml").write_text(SANDBOX_TOML, encoding="utf-8")
        (config_dir / "agents.toml").write_text(AGENTS_TOML, encoding="utf-8")
        await environment.upload_dir(config_dir, f"{workdir}/config")

        client_env = {resolved_credential_env: self._credential()}
        if use_router():
            await self._start_router(environment, workdir)
            # Wind needs the router URL and its local token. The provider
            # credential stays with the router; Wind never resolves it. It is
            # still injected so `wind doctor`'s provider_credential check can
            # resolve the configured reference -- that check reads the Wind-side
            # env map, and a missing value would fail a run whose actual traffic
            # never touches the Wind-side store.
            client_env["WIND_ROUTER_URL"] = f"http://{ROUTER_ADDR}"
            client_env["WIND_ROUTER_TOKEN"] = ROUTER_TOKEN

        doctor = await environment.exec(
            f"{REMOTE_BIN} --workspace {shlex.quote(workdir)} doctor",
            cwd=workdir,
            env=client_env,
            timeout_sec=600,
        )
        self._write_text(
            "wind-doctor.txt", (doctor.stdout or "") + (doctor.stderr or "")
        )
        if doctor.return_code != 0 or "READY" not in (doctor.stdout or ""):
            raise RuntimeError(
                "wind doctor is not READY inside the task container; see wind-doctor.txt"
            )

    async def run(
        self,
        instruction: str,
        environment: BaseEnvironment,
        context: AgentContext,
    ) -> None:
        key = self._credential()

        workdir = self._workdir or await self._resolve_workdir(environment)
        instruction_file = Path(
            tempfile.mkstemp(prefix="wind-instruction-", suffix=".txt")[1]
        )
        instruction_file.write_text(instruction, encoding="utf-8")
        await environment.upload_file(instruction_file, REMOTE_INSTRUCTION)

        command = (
            f"{REMOTE_BIN} --workspace {shlex.quote(workdir)} run "
            f'"$(cat {REMOTE_INSTRUCTION})" --json'
        )
        run_env = {credential_env(): key}
        if use_router():
            run_env["WIND_ROUTER_URL"] = f"http://{ROUTER_ADDR}"
            run_env["WIND_ROUTER_TOKEN"] = ROUTER_TOKEN
        result = await environment.exec(
            command,
            cwd=workdir,
            env=run_env,
            timeout_sec=None,
        )

        stdout = result.stdout or ""
        stderr = result.stderr or ""
        self._write_text("wind-stdout.txt", self._tail(stdout))
        self._write_text("wind-stderr.txt", self._tail(stderr))

        payload = self._parse_payload(stdout)
        if payload is not None:
            self._write_text("wind-result.json", json.dumps(payload, indent=2))
            context.metadata = {"wind": payload}
        self._write_text("wind-exit-code.txt", str(result.return_code))
        self._write_text("wind-adapter-version.txt", ADAPTER_VERSION)

        usage = await environment.exec(
            f"{REMOTE_BIN} --workspace {shlex.quote(workdir)} --json usage",
            cwd=workdir,
            timeout_sec=300,
        )
        self._write_text("wind-usage.json", usage.stdout or "")
        self._apply_usage(usage.stdout or "", context)

        await self._collect_session_artifacts(environment, workdir)

        if result.return_code != 0:
            self._raise_for_failure(result, payload)

    async def _collect_session_artifacts(
        self, environment: BaseEnvironment, workdir: str
    ) -> None:
        """Download the durable session state and runtime journals.

        Preflight (P34.3.3) and artifact integrity (P34.3.4) must be checked
        from real session data, not only from the final CodingReport. The
        download is diagnostics only: a collection failure never fails the
        trial, it is recorded next to the other agent logs.
        """
        sources = (
            (f"{workdir}/.wind/state", "wind-state"),
            (f"{workdir}/.wind/runtime/logs", "wind-runtime-logs"),
        )
        for source, destination in sources:
            try:
                await environment.download_dir(source, self.logs_dir / destination)
            except Exception as exc:  # noqa: BLE001 - diagnostics must not abort the trial
                self._write_text(f"{destination}.download-error.txt", str(exc))

    @staticmethod
    def _parse_payload(stdout: str) -> dict | None:
        """Extract the final CodingReport JSON object from `wind run` stdout.

        stdout is not pure JSON: it carries two `[wind-run]` / `wind-runtime`
        log lines first, and with `model_route = "router"` it ALSO carries one
        `{"event": "progress", ...}` object per router progress tick, because
        RouterProgressSink writes them to the same stream.

        The old fallback spanned `text[first { .. last }]`, which silently
        produced invalid JSON as soon as a second object appeared -- and it did
        not raise, it just returned None, so every router trial lost its report.
        Scan the top-level objects from the end instead and take the last one
        that decodes to a report-shaped dict.
        """
        text = stdout.strip()
        if not text:
            return None
        try:
            payload = json.loads(text)
            if isinstance(payload, dict):
                return payload
        except json.JSONDecodeError:
            pass

        decoder = json.JSONDecoder()
        starts = [i for i, char in enumerate(text) if char == "{" and (i == 0 or text[i - 1] == "\n")]
        for index in reversed(starts):
            try:
                payload, _ = decoder.raw_decode(text[index:])
            except json.JSONDecodeError:
                continue
            # The report is the object carrying the turn id; a progress tick
            # has neither, so this also stops us returning one by mistake.
            if isinstance(payload, dict) and "turn_id" in payload:
                return payload
        return None

    @staticmethod
    def _apply_usage(stdout: str, context: AgentContext) -> None:
        text = stdout.strip()
        if not text:
            return
        try:
            usage = json.loads(text)
        except json.JSONDecodeError:
            return
        if not isinstance(usage, dict):
            return
        input_tokens = usage.get("input_tokens")
        output_tokens = usage.get("output_tokens")
        cache_tokens = usage.get("cache_read_tokens")
        if isinstance(input_tokens, int):
            context.n_input_tokens = input_tokens
        if isinstance(output_tokens, int):
            context.n_output_tokens = output_tokens
        if isinstance(cache_tokens, int):
            context.n_cache_tokens = cache_tokens
        cost = usage.get("cost_usd")
        if isinstance(cost, (int, float)):
            context.cost_usd = float(cost)

    @staticmethod
    def _is_coding_report(payload: dict | None) -> bool:
        """A CodingReport carries an `outcome` object and a `turn_id`."""
        return (
            isinstance(payload, dict)
            and isinstance(payload.get("outcome"), dict)
            and bool(payload.get("turn_id"))
        )

    @staticmethod
    def _provider_exception(
        haystack: str, detail: str, exit_code: int
    ) -> Exception | None:
        if any(marker in haystack for marker in _AUTH_MARKERS):
            return AgentAuthenticationError(
                f"wind run exited {exit_code}: provider rejected the credential\n{detail}"
            )
        if any(marker in haystack for marker in _RATE_LIMIT_MARKERS):
            return ApiRateLimitError(
                f"wind run exited {exit_code}: provider rate limited\n{detail}"
            )
        if any(marker in haystack for marker in _CONTEXT_MARKERS):
            return ContextWindowExceededError(
                f"wind run exited {exit_code}: context window exceeded\n{detail}"
            )
        if any(marker in haystack for marker in _OVERLOADED_MARKERS):
            return ApiOverloadedError(
                f"wind run exited {exit_code}: provider unavailable\n{detail}"
            )
        if any(marker in haystack for marker in _SERVER_ERROR_MARKERS):
            return ApiInternalServerError(
                f"wind run exited {exit_code}: provider 5xx\n{detail}"
            )
        if any(marker in haystack for marker in _CONNECTION_MARKERS):
            return ApiConnectionClosedError(
                f"wind run exited {exit_code}: provider connection failed\n{detail}"
            )
        if any(marker in haystack for marker in _STALLED_MARKERS):
            return ApiResponseStalledError(
                f"wind run exited {exit_code}: provider stream stalled\n{detail}"
            )
        return None

    def _raise_for_failure(self, result, payload: dict | None) -> None:
        """Classify a non-zero `wind run` exit code.

        A well-formed CodingReport with an agent-level failure is a valid
        trial outcome (the verifier reward decides success); provider API
        errors and CLI-level error payloads without a report raise, using
        harbor's retryable subclass names where possible. Only 0.2.1+ treats
        `{"status": "error", ...}` payloads as failures -- 0.2.0 recorded one
        context-budget error as a valid outcome (custom-memory-heap-crash in
        the first canary run).
        """
        combined = f"{result.stdout or ''}\n{result.stderr or ''}"
        exit_code = result.return_code

        if payload is None:
            raise NonZeroAgentExitCodeError(
                f"wind run exited {exit_code} without a CodingReport\n"
                f"{combined.strip()[-4000:]}"
            )

        if not self._is_coding_report(payload):
            payload_error = str(payload.get("error") or "")
            haystack = f"{payload_error}\n{combined}".lower()
            detail = (payload_error or combined).strip()[-4000:]
            exception = self._provider_exception(haystack, detail, exit_code)
            if exception is not None:
                raise exception
            raise NonZeroAgentExitCodeError(
                f"wind run exited {exit_code} without a CodingReport\n{detail}"
            )

        outcome = payload.get("outcome")
        failed = outcome.get("Failed") if isinstance(outcome, dict) else None
        reason = str(failed.get("reason") or "") if isinstance(failed, dict) else ""

        # G5.3: exit 70 after a wall-clock stop is a finished turn, not a
        # harness error. The report is already on disk (`wind-result.json`) and
        # in `context.metadata`; the verifier reward is what decides the task.
        #
        # This has to be an explicit branch rather than a fall-through. Below,
        # the haystack is the outcome reason PLUS the entire stdout of a
        # multi-hundred-second run, so any provider marker that happened to be
        # logged at any point during the turn -- a transient "stream failed", a
        # single "gateway timeout" line, the word "context window" in a file
        # listing -- would turn a trial that did real work into an errored one.
        # Today that only survives because none of the 2026-09-26 runs happened
        # to log a marker; it is luck, not a rule.
        if any(marker in reason.lower() for marker in _WALL_CLOCK_MARKERS):
            self._write_text(
                "wind-budget-stop.txt",
                f"wind run exited {exit_code} on its own wall-clock budget; "
                f"the report was kept and the verifier decides the reward.\n"
                f"reason: {reason}\n",
            )
            return

        haystack = f"{reason}\n{combined}".lower()
        detail = (reason or combined).strip()[-4000:]
        exception = self._provider_exception(haystack, detail, exit_code)
        if exception is not None:
            raise exception
        # Agent-level failure reported in a valid CodingReport: keep the
        # outcome in wind-result.json and let the verifier decide the reward.
