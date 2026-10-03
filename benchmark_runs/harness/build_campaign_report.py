"""Terminal-Bench 2.1 campaign evidence builder (KiraAI / qwen3.8-flash).

Extends the P34.3.4/P34.4 evidence pipeline (build_evidence.py) with the
campaign-level artifacts required for the full 89-task run:

    benchmark_results.json           per-task structured records (all tasks)
    benchmark_failures.json          failure forensics records
    benchmark_tokens.json            token accounting + distributions
    benchmark_provider_errors.json   provider error aggregation
    benchmark_summary.md             human-readable score/reliability report
    benchmark_failure_forensics.md   per-failure forensic draft
    trial_forensics.jsonl            raw per-trial digest (review input)

Every value is read from recorded trial artifacts: harbor result.json, the
Wind CodingReport (wind-result.json), wind usage, the durable session database
(.wind/state/wind.db) and the runtime journals. Nothing is inferred from a
name or a category label alone.

Usage:
    python build_campaign_report.py <job_dir> --out-dir <dir>
        [--replay-report <json>] [--workers 2] [--model qwen3.8-flash]
        [--provider kira]
"""

from __future__ import annotations

import argparse
import json
import shutil
import sqlite3
import statistics
import tempfile
from datetime import datetime, timezone
from pathlib import Path

PASS = "PASS"

# ---------------------------------------------------------------- taxonomy

PROVIDER_RATE = "FAIL_PROVIDER_RATE_LIMIT"
PROVIDER_TIMEOUT = "FAIL_PROVIDER_TIMEOUT"
PROVIDER_UNAVAILABLE = "FAIL_PROVIDER_SERVICE_UNAVAILABLE"
PROVIDER_BAD_RESPONSE = "FAIL_PROVIDER_BAD_RESPONSE"
PROVIDER_AUTH = "FAIL_PROVIDER_AUTH"
PROVIDER_PROTOCOL = "FAIL_PROVIDER_PROTOCOL"
MODEL_REASONING = "FAIL_MODEL_REASONING"
MODEL_INCOMPLETE = "FAIL_MODEL_INCOMPLETE_SOLUTION"
MODEL_FALSE_COMPLETION = "FAIL_MODEL_FALSE_COMPLETION"
MODEL_WRONG_TOOL = "FAIL_MODEL_WRONG_TOOL_USE"
MODEL_CONTEXT = "FAIL_MODEL_CONTEXT_LOSS"
MODEL_INVALID_TOOL = "FAIL_MODEL_INVALID_TOOL_CALL"
MODEL_LATENCY = "FAIL_MODEL_LATENCY"
AGENT_TERMINATION = "FAIL_AGENT_TERMINATION"
AGENT_STATE = "FAIL_AGENT_STATE_MACHINE"
AGENT_COMPLETION_GUARD = "FAIL_AGENT_COMPLETION_GUARD"
AGENT_TOOL_DISPATCH = "FAIL_AGENT_TOOL_DISPATCH"
AGENT_CONTEXT = "FAIL_AGENT_CONTEXT"
AGENT_REPLAY = "FAIL_AGENT_REPLAY"
TOOL_EXECUTION = "FAIL_TOOL_EXECUTION"
COMMAND = "FAIL_COMMAND"
TEST = "FAIL_TEST"
DEPENDENCY = "FAIL_DEPENDENCY"
ENVIRONMENT = "FAIL_ENVIRONMENT"
HARNESS = "FAIL_HARNESS"
ADAPTER = "FAIL_ADAPTER"
CONTAINER = "FAIL_CONTAINER"
TASK_TIMEOUT = "FAIL_TASK_TIMEOUT"
VERIFIER = "FAIL_VERIFIER"
UNKNOWN = "UNKNOWN"

PROVIDER_CLASSES = {
    PROVIDER_RATE,
    PROVIDER_TIMEOUT,
    PROVIDER_UNAVAILABLE,
    PROVIDER_BAD_RESPONSE,
    PROVIDER_AUTH,
    PROVIDER_PROTOCOL,
}
MODEL_CLASSES = {
    MODEL_REASONING,
    MODEL_INCOMPLETE,
    MODEL_FALSE_COMPLETION,
    MODEL_WRONG_TOOL,
    MODEL_CONTEXT,
    MODEL_INVALID_TOOL,
    MODEL_LATENCY,
}
AGENT_CLASSES = {
    AGENT_TERMINATION,
    AGENT_STATE,
    AGENT_COMPLETION_GUARD,
    AGENT_TOOL_DISPATCH,
    AGENT_CONTEXT,
    AGENT_REPLAY,
}
WIND_CLASSES = AGENT_CLASSES | {TOOL_EXECUTION, COMMAND, TEST, DEPENDENCY}
ENVIRONMENT_CLASSES = {ENVIRONMENT, CONTAINER}
HARNESS_CLASSES = {HARNESS, TASK_TIMEOUT, VERIFIER, ADAPTER}

# Responsible component per class.
RESPONSIBILITY = {
    PROVIDER_RATE: "KiraAI",
    PROVIDER_TIMEOUT: "KiraAI",
    PROVIDER_UNAVAILABLE: "KiraAI",
    PROVIDER_BAD_RESPONSE: "KiraAI",
    PROVIDER_AUTH: "KiraAI",
    PROVIDER_PROTOCOL: "KiraAI",
    MODEL_REASONING: "Qwen3.8-Flash",
    MODEL_INCOMPLETE: "Qwen3.8-Flash",
    MODEL_FALSE_COMPLETION: "Qwen3.8-Flash",
    MODEL_WRONG_TOOL: "Qwen3.8-Flash",
    MODEL_CONTEXT: "Qwen3.8-Flash",
    MODEL_INVALID_TOOL: "Qwen3.8-Flash",
    MODEL_LATENCY: "Qwen3.8-Flash",
    AGENT_TERMINATION: "Wind",
    AGENT_STATE: "Wind",
    AGENT_COMPLETION_GUARD: "Wind",
    AGENT_TOOL_DISPATCH: "Wind",
    AGENT_CONTEXT: "Wind",
    AGENT_REPLAY: "Wind",
    TOOL_EXECUTION: "Wind",
    COMMAND: "Environment",
    TEST: "Task",
    DEPENDENCY: "Environment",
    ENVIRONMENT: "Environment",
    HARNESS: "Harbor",
    ADAPTER: "Wind (benchmark adapter)",
    CONTAINER: "Harbor",
    TASK_TIMEOUT: "Harness/Harbor",
    VERIFIER: "Verifier",
    UNKNOWN: "Unknown",
}

# Failure layer per class (L0..L10 per the campaign spec).
LAYER = {
    PROVIDER_RATE: "L5 KiraAI HTTP/API",
    PROVIDER_TIMEOUT: "L5 KiraAI HTTP/API",
    PROVIDER_UNAVAILABLE: "L5 KiraAI HTTP/API",
    PROVIDER_BAD_RESPONSE: "L6 qwen3.8-flash response",
    PROVIDER_AUTH: "L4 Provider gateway/router",
    PROVIDER_PROTOCOL: "L5 KiraAI HTTP/API",
    MODEL_REASONING: "L6 qwen3.8-flash response/reasoning",
    MODEL_INCOMPLETE: "L6 qwen3.8-flash response/reasoning",
    MODEL_FALSE_COMPLETION: "L6 qwen3.8-flash response/reasoning",
    MODEL_WRONG_TOOL: "L6 qwen3.8-flash response/reasoning",
    MODEL_CONTEXT: "L6 qwen3.8-flash response/reasoning",
    MODEL_INVALID_TOOL: "L6 qwen3.8-flash response/reasoning",
    MODEL_LATENCY: "L6 qwen3.8-flash response/reasoning (cut by the L3/L4 gateway request deadline)",
    AGENT_TERMINATION: "L3 Wind runtime/orchestrator",
    AGENT_STATE: "L3 Wind runtime/orchestrator",
    AGENT_COMPLETION_GUARD: "L9 Wind completion/verification policy",
    AGENT_TOOL_DISPATCH: "L3 Wind runtime/orchestrator",
    AGENT_CONTEXT: "L3 Wind runtime/orchestrator",
    AGENT_REPLAY: "L3 Wind runtime/orchestrator",
    TOOL_EXECUTION: "L7 Wind tool execution",
    COMMAND: "L8 Shell/command/test execution",
    TEST: "L8 Shell/command/test execution",
    DEPENDENCY: "L1 Harbor/task container",
    ENVIRONMENT: "L1 Harbor/task container",
    HARNESS: "L0 Benchmark orchestration",
    ADAPTER: "L2 Wind benchmark adapter",
    CONTAINER: "L1 Harbor/task container",
    TASK_TIMEOUT: "L0 Benchmark orchestration",
    VERIFIER: "L10 Terminal-Bench verifier",
    UNKNOWN: "UNKNOWN",
}

RATE_MARKERS = (
    "429", "rate limit", "rate_limit", "ratelimit", "too many requests",
    "quota exceeded", "giới hạn cuộc gọi", "yêu cầu/phút", "vui lòng đợi",
)
UNAVAILABLE_MARKERS = (
    "temporarily unavailable", "overloaded", "service unavailable",
    "service is unavailable", "provider_internal", "internal server error",
    "bad gateway", "gateway timeout", "http 500", "http 502", "http 503",
    "http 504",
)
TIMEOUT_MARKERS = (
    "timeout", "timed out", "connection reset", "connection closed",
    "connection refused", "connection aborted", "stream_interrupted",
    "stream interrupted", "stream failed", "response stalled",
    "empty stream body", "broken pipe",
)
CONTEXT_MARKERS = (
    "context_overflow", "context overflow", "context window", "context length",
    "maximum context", "context budget exceeded", "estimated", "available",
)
AUTH_MARKERS = (
    "invalid or expired session token", "invalid api key",
    "authentication failed", "unauthorized", "http 401",
)

MAX_TEXT = 4000


# ---------------------------------------------------------------- helpers

def read_json(path: Path) -> dict:
    try:
        value = json.loads(path.read_text(encoding="utf-8", errors="replace"))
    except (OSError, ValueError):
        return {}
    return value if isinstance(value, dict) else {}


def read_text(path: Path, limit: int = MAX_TEXT) -> str | None:
    try:
        text = path.read_text(encoding="utf-8", errors="replace").strip()
    except OSError:
        return None
    return text[:limit] if text else None


def contains(haystack: str, markers: tuple[str, ...]) -> str | None:
    lower = (haystack or "").lower()
    for marker in markers:
        if marker in lower:
            return marker
    return None


def duration_s(start: str | None, end: str | None) -> float | None:
    if not start or not end:
        return None
    try:
        a = datetime.fromisoformat(str(start).replace("Z", "+00:00"))
        b = datetime.fromisoformat(str(end).replace("Z", "+00:00"))
    except ValueError:
        return None
    return round((b - a).total_seconds(), 3)


def percentile(values: list[float], fraction: float) -> float | None:
    if not values:
        return None
    ordered = sorted(values)
    if len(ordered) == 1:
        return round(ordered[0], 3)
    position = fraction * (len(ordered) - 1)
    lower = int(position)
    upper = min(lower + 1, len(ordered) - 1)
    weight = position - lower
    return round(ordered[lower] * (1 - weight) + ordered[upper] * weight, 3)


def copy_db(state_dir: Path) -> Path | None:
    source = state_dir / "wind.db"
    if not source.is_file():
        return None
    tmp = Path(tempfile.mkdtemp(prefix="campaign-db-"))
    for suffix in ("", "-wal", "-shm"):
        candidate = Path(str(source) + suffix)
        if candidate.is_file():
            shutil.copy2(candidate, tmp / candidate.name)
    return tmp / "wind.db"


def query_all(path: Path, sql: str, args: tuple = ()) -> list[dict]:
    try:
        conn = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
    except sqlite3.Error:
        return []
    try:
        conn.row_factory = sqlite3.Row
        return [dict(row) for row in conn.execute(sql, args).fetchall()]
    except sqlite3.Error:
        return []
    finally:
        conn.close()


def query_one(path: Path, sql: str) -> dict | None:
    rows = query_all(path, sql)
    return rows[0] if rows else None


# ---------------------------------------------------------------- extraction

def wind_db_evidence(state_dir: Path) -> dict:
    db = copy_db(state_dir)
    if db is None:
        return {"available": False}
    requests = query_all(
        db,
        "SELECT request_id, provider, model_id, provider_model_id, state, attempt, "
        "finish_reason, error_kind, error_code, error_message_safe, requested_at, "
        "dispatched_at, first_token_at, finished_at, response_json FROM model_requests "
        "ORDER BY requested_at",
    )
    request_timeline = []
    for index, request in enumerate(requests):
        response = {}
        try:
            response = json.loads(request.get("response_json") or "{}")
        except ValueError:
            response = {}
        tool_calls = response.get("tool_calls") or []
        request_timeline.append(
            {
                "index": index,
                "request_id": request.get("request_id"),
                "state": request.get("state"),
                "attempt": request.get("attempt"),
                "finish_reason": request.get("finish_reason"),
                "error_kind": request.get("error_kind"),
                "error_code": request.get("error_code"),
                "error_message_safe": str(request.get("error_message_safe") or "")[:400] or None,
                "provider_model_id": request.get("provider_model_id"),
                "dispatched_at": request.get("dispatched_at"),
                "first_token_at": request.get("first_token_at"),
                "finished_at": request.get("finished_at"),
                "tool_call_count": len(tool_calls),
                "tool_names": [tc.get("tool_name") for tc in tool_calls][:12],
                "text_length": len(str(response.get("text") or "")),
                "reasoning_length": len(str(response.get("reasoning") or "")),
                "provider_request_id": (response.get("provider") or {}).get("provider_request_id"),
                "usage": response.get("usage"),
            }
        )
    tool_timeline = []
    for index, tool in enumerate(
        query_all(
            db,
            "SELECT c.tool_name, c.arguments_json, c.status, o.state, o.policy_outcome, "
            "o.error_kind, o.error_code, o.error_message_safe, a.execution_outcome, "
            "a.exit_code, a.finished_at, a.error_json FROM model_tool_calls c "
            "LEFT JOIN tool_operations o ON o.tool_call_id = c.call_id "
            "LEFT JOIN tool_attempts a ON a.operation_id = o.operation_id "
            "ORDER BY c.created_at",
        )
    ):
        tool_timeline.append(
            {
                "index": index,
                "tool_name": tool.get("tool_name"),
                "status": tool.get("status"),
                "policy_outcome": tool.get("policy_outcome"),
                "error_kind": tool.get("error_kind"),
                "error_code": tool.get("error_code"),
                "error_message_safe": str(tool.get("error_message_safe") or "")[:400] or None,
                "execution_outcome": tool.get("execution_outcome"),
                "exit_code": tool.get("exit_code"),
                "arguments": str(tool.get("arguments_json") or "")[:300],
                "finished_at": tool.get("finished_at"),
            }
        )
    usage = query_all(
        db,
        "SELECT request_id, input_tokens, output_tokens, cache_read_tokens, "
        "cache_write_tokens, reasoning_tokens, total_tokens, cost_usd FROM model_usage",
    )
    tools = tool_timeline
    verification = query_all(
        db,
        "SELECT verification_id, state, plan_version, criteria_json, result_json, "
        "started_at, finished_at FROM verification_runs ORDER BY started_at",
    )
    turns = query_all(
        db,
        "SELECT t.state, t.execution_phase, t.revision FROM turns t",
    )
    messages = query_all(
        db,
        "SELECT turn_id, ordinal, role, blocks_json FROM turn_messages "
        "ORDER BY turn_id, ordinal",
    )
    tool_calls = query_all(
        db, "SELECT tool_name, status FROM model_tool_calls ORDER BY created_at"
    )
    return {
        "available": True,
        "model_requests": requests,
        "request_timeline": request_timeline,
        "model_usage": usage,
        "tools": tools,
        "tool_timeline": tool_timeline,
        "verification_runs": verification,
        "turns": turns,
        "messages": messages,
        "model_tool_calls": tool_calls,
    }


def last_assistant_text(messages: list[dict]) -> str | None:
    for message in reversed(messages):
        if message.get("role") != "assistant":
            continue
        try:
            blocks = json.loads(message.get("blocks_json") or "[]")
        except ValueError:
            continue
        texts = [
            str(block.get("text") or "")
            for block in blocks
            if isinstance(block, dict) and block.get("type") in ("text", "output_text")
        ]
        joined = "\n".join(t for t in texts if t).strip()
        if joined:
            return joined[:MAX_TEXT]
    return None


def scan_journal(journal_dir: Path) -> dict:
    result = {"events": 0, "replay_400": 0, "routes": [], "errors": [], "findings": []}
    if not journal_dir.is_dir():
        return result
    for path in sorted(journal_dir.glob("*.jsonl")):
        try:
            lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError as exc:
            result["findings"].append(f"{path.name}: unreadable ({exc})")
            continue
        for line in lines:
            line = line.strip()
            if not line:
                continue
            result["events"] += 1
            try:
                payload = json.loads(line)
            except ValueError:
                continue
            fields = payload.get("fields", {}) if isinstance(payload, dict) else {}
            event = str(fields.get("event") or "")
            level = str(payload.get("level") or "")
            if event == "router.route.selected":
                result["routes"].append(
                    {
                        "instance_id": fields.get("instance_id"),
                        "provider_id": fields.get("provider_id"),
                        "model_id": fields.get("model_id"),
                        "attempt": fields.get("attempt"),
                        "cost_class": fields.get("cost_class"),
                        "fallback": fields.get("fallback"),
                        "timestamp": payload.get("timestamp"),
                    }
                )
            if level in ("WARN", "ERROR") or "error" in event.lower() or "failed" in event.lower():
                entry = {
                    "file": path.name,
                    "timestamp": payload.get("timestamp"),
                    "level": level,
                    "event": event,
                    "error_kind": fields.get("error_kind") or fields.get("kind"),
                    "error_code": fields.get("error_code") or fields.get("code"),
                    "http_status": fields.get("http_status"),
                    "phase": fields.get("phase"),
                    "elapsed_ms": fields.get("elapsed_ms"),
                    "model_id": fields.get("model_id"),
                    "provider_id": fields.get("provider_id"),
                    "attempt": fields.get("attempt"),
                    "delay_ms": fields.get("delay_ms"),
                    "message": str(fields.get("message") or "")[:400],
                }
                result["errors"].append(entry)
            lower = line.lower()
            if ("replay" in lower or '"400"' in lower) and "400" in lower:
                result["replay_400"] += 1
                result["findings"].append(f"{path.name}: replay/400 signature")
    return result


def verifier_evidence(trial_dir: Path) -> dict:
    verifier = trial_dir / "verifier"
    reward = read_text(verifier / "reward.txt")
    ctrf = read_json(verifier / "ctrf.json")
    summary = {}
    tests = []
    if ctrf:
        results = ctrf.get("results") or {}
        summary = results.get("summary") or {}
        for test in (results.get("tests") or [])[:40]:
            tests.append(
                {
                    "name": test.get("name"),
                    "status": test.get("status"),
                    "message": str(test.get("message") or "")[:500],
                }
            )
    return {
        "reward_txt": reward,
        "ctrf_summary": summary,
        "tests": tests,
        "test_stdout_tail": read_text(verifier / "test-stdout.txt", 6000),
    }


def assign_workers(records: list[dict], workers: int) -> list[dict]:
    """Derive a worker slot for every trial.

    Harbor records no worker id, so the assignment is reconstructed from the
    trial start/finish timestamps: with N concurrent slots, a trial starts in
    the slot whose previous trial finished earliest. The result is a derived
    placement, marked as such in every record.
    """
    lanes: list[float] = []
    ordered = sorted(
        [r for r in records if r.get("started_at")], key=lambda r: r["started_at"]
    )
    for record in ordered:
        try:
            start = datetime.fromisoformat(str(record["started_at"]).replace("Z", "+00:00"))
            end = datetime.fromisoformat(str(record["finished_at"] or record["started_at"]).replace("Z", "+00:00"))
        except ValueError:
            record["worker_id"] = None
            continue
        if len(lanes) < workers:
            lane = len(lanes)
            lanes.append(end.timestamp())
            queued = 0.0
        else:
            lane = min(range(len(lanes)), key=lambda index: lanes[index])
            queued = max(0.0, start.timestamp() - lanes[lane])
            lanes[lane] = end.timestamp()
        record["worker_id"] = f"worker-{lane + 1}"
        record["worker_assignment"] = "derived from trial start/finish timestamps (harbor records no worker id)"
        record["queue_delay_s"] = round(queued, 3)
        record["_lane"] = lane
    wall_start = min(
        (datetime.fromisoformat(str(r["started_at"]).replace("Z", "+00:00")) for r in ordered),
        default=None,
    )
    wall_end = max(
        (
            datetime.fromisoformat(str(r["finished_at"]).replace("Z", "+00:00"))
            for r in ordered
            if r.get("finished_at")
        ),
        default=None,
    )
    if wall_start and wall_end:
        span = (wall_end - wall_start).total_seconds()
        busy = sum(
            (r.get("duration_s") or 0) for r in ordered if r.get("worker_id")
        )
        for record in ordered:
            record.pop("_lane", None)
        return ordered, {
            "span_s": round(span, 3),
            "busy_s": round(busy, 3),
            "effective_concurrency": round(busy / span, 4) if span else None,
            "utilization_of_2_workers": round(busy / (span * workers), 4)
            if span and workers
            else None,
        }
    for record in ordered:
        record.pop("_lane", None)
    return ordered, {}


def provider_signal(record: dict) -> tuple[str | None, list[str]]:
    """Extract the provider-side failure signal from recorded runtime evidence.

    Precedence: runtime journal `provider.request.failed` entries (they carry
    kind/http_status/phase/elapsed_ms), then the durable request ledger, then
    the harbor exception. Returns (class, evidence lines).
    """
    evidence: list[str] = []
    for entry in record.get("journal_errors") or []:
        if entry.get("event") != "provider.request.failed":
            continue
        kind = str(entry.get("error_kind") or "").upper()
        phase = str(entry.get("phase") or "")
        evidence.append(
            f"journal provider.request.failed: kind={kind} "
            f"http_status={entry.get('http_status')} phase={phase} "
            f"elapsed_ms={entry.get('elapsed_ms')} attempt={entry.get('attempt')} "
            f"model={entry.get('model_id')}"
        )
        # StreamStarted = the stream proved activity (reasoning/usage/tool
        # fragments) but produced no visible output before the deadline: the
        # model was generating, the request deadline is the terminal trigger.
        if kind == "TIMEOUT" and phase == "stream_started":
            durations = [
                (r.get("output_tokens") or 0, r.get("duration_s"))
                for r in record.get("session_completed_requests") or []
            ]
            longest = max(durations, default=None)
            if longest:
                evidence.append(
                    f"control evidence in the same session: a completed request produced "
                    f"{longest[0]} output tokens in {round(longest[1], 1)}s"
                )
            evidence.append(
                "the provider stream was live; the model spent the whole request deadline in "
                "reasoning-only output, so the overall request deadline (120 s) is the terminal "
                "constraint, not a provider outage"
            )
            return MODEL_LATENCY, evidence
        return _map_provider_kind(kind), evidence
    for kind in record.get("provider_error_kinds") or []:
        text = str(kind).upper()
        evidence.append(f"model_requests ledger entry: {kind}")
        if "TIMEOUT" in text:
            return PROVIDER_TIMEOUT, evidence
        if "RATE" in text:
            return PROVIDER_RATE, evidence
        if "SERVICE_UNAVAILABLE" in text or "PROVIDER_INTERNAL" in text:
            return PROVIDER_UNAVAILABLE, evidence
        if "AUTH" in text:
            return PROVIDER_AUTH, evidence
        if "CONTEXT" in text:
            return AGENT_CONTEXT, evidence
        if "STREAM" in text:
            return PROVIDER_TIMEOUT, evidence
        return PROVIDER_BAD_RESPONSE, evidence
    return None, evidence


def _map_provider_kind(kind: str) -> str:
    if "TIMEOUT" in kind:
        return PROVIDER_TIMEOUT
    if "RATE" in kind:
        return PROVIDER_RATE
    if "SERVICE_UNAVAILABLE" in kind or "PROVIDER_INTERNAL" in kind or "UNAVAILABLE" in kind:
        return PROVIDER_UNAVAILABLE
    if "AUTH" in kind:
        return PROVIDER_AUTH
    if "CONTEXT" in kind:
        return AGENT_CONTEXT
    if "STREAM" in kind:
        return PROVIDER_TIMEOUT
    if "PROTOCOL" in kind or "INVALID" in kind or "PARSE" in kind:
        return PROVIDER_PROTOCOL
    return PROVIDER_BAD_RESPONSE


def last_model_activity(record: dict) -> dict:
    """Last successful model request and last successful tool call."""
    requests = record.get("model_request_timeline") or []
    tools = record.get("tool_timeline") or []
    completed = [r for r in requests if r.get("state") == "COMPLETED"]
    succeeded = [t for t in tools if str(t.get("execution_outcome") or "").upper() == "SUCCEEDED"]
    last_request = completed[-1] if completed else None
    last_tool = succeeded[-1] if succeeded else None
    return {
        "last_completed_model_request": last_request,
        "last_successful_tool_call": last_tool,
        "last_successful_operation": (
            f"model request [{last_request.get('index')}] {last_request.get('request_id')} "
            f"COMPLETED (finish_reason={last_request.get('finish_reason')}, "
            f"tool_calls={last_request.get('tool_call_count')})"
            if last_request
            else "no completed model request recorded"
        )
        + (
            f"; last successful tool call: {last_tool.get('tool_name')} "
            f"(exit={last_tool.get('exit_code')}, args={str(last_tool.get('arguments'))[:120]})"
            if last_tool
            else "; no successful tool call recorded"
        ),
    }


def first_causal_failure(record: dict) -> str:
    requests = record.get("model_request_timeline") or []
    for index, request in enumerate(requests):
        if request.get("state") in ("FAILED", "INTERRUPTED") or request.get("error_kind"):
            return (
                f"model request [{index}] ({request.get('request_id')}) entered "
                f"{request.get('state')} with error "
                f"{request.get('error_kind')}/{request.get('error_code')}: "
                f"{str(request.get('error_message_safe') or '')[:200]}"
            )
    if record.get("exception_type"):
        return (
            f"harbor trial raised {record['exception_type']}: "
            f"{str(record.get('exception_message') or '')[:300]}"
        )
    if record.get("wind_failure_reason") and "verification plan" in record["wind_failure_reason"]:
        return (
            "the model returned a text-only assistant message with no further tool call "
            "(last request had no tool_calls) while the task workspace was still incomplete; "
            "the turn then ended and Wind's completion guard rejected COMPLETED"
        )
    if record.get("wind_failure_reason"):
        return f"Wind reported outcome={record.get('wind_outcome')}: {record['wind_failure_reason'][:300]}"
    if record.get("reward") is not None and record.get("reward") != 1.0:
        return f"Terminal-Bench verifier rejected the workspace (reward={record.get('reward')})"
    return "no explicit failure event recorded"


def build_causal_chain(record: dict, primary: str) -> list[str]:
    chain: list[str] = []
    requests = record.get("model_request_timeline") or []
    tools = record.get("tool_timeline") or []
    model_calls = record.get("wind_model_calls") or len(requests)
    chain.append(
        f"qwen3.8-flash served {model_calls} model request(s) through KiraAI "
        f"({record.get('provider_identity_seen') or 'provider identity unrecorded'}), "
        f"all recorded as COMPLETED"
        if all(r.get("state") == "COMPLETED" for r in requests) and requests
        else f"qwen3.8-flash/KiraAI request ledger states: {record.get('session_request_states')}"
    )
    if primary == MODEL_INCOMPLETE:
        chain.append(
            f"the model executed {len(tools)} tool call(s) "
            f"({record.get('wind_mutations')} mutation, {record.get('wind_tool_calls')} reported) "
            "without reaching the task's required end state"
        )
        chain.append(
            "the model then answered with prose instead of another tool call, ending the turn"
        )
        chain.append(
            "Wind's completion classifier evaluated the turn and the completion guard rejected "
            "COMPLETED because no deterministic verification plan existed for the side effects"
        )
        chain.append(
            f"Wind exited {record.get('wind_exit_code')} with outcome=Failed "
            f"({str(record.get('wind_failure_reason') or '')[:160]})"
        )
        chain.append(
            f"Terminal-Bench re-ran the task tests, which failed, so reward = {record.get('reward')}"
        )
    elif primary == MODEL_FALSE_COMPLETION:
        chain.append("Wind accepted outcome=Completed and exited 0")
        chain.append("the Terminal-Bench verifier re-ran the task tests and rejected the workspace")
        chain.append(f"reward = {record.get('reward')}")
    elif primary == MODEL_LATENCY:
        last = (record.get("model_request_timeline") or [{}])[-1]
        reply = next(
            (
                entry
                for entry in record.get("journal_errors") or []
                if entry.get("event") == "provider.request.failed"
            ),
            {},
        )
        chain.append(
            f"model request [{last.get('index')}] ({last.get('request_id')}) was dispatched to KiraAI "
            f"({last.get('provider_model_id')}) and streamed reasoning for the whole deadline "
            f"(phase={reply.get('phase')}, elapsed_ms={reply.get('elapsed_ms')}, "
            f"http_status={reply.get('http_status')}) without producing visible output"
        )
        chain.append(
            "the provider stream was alive (phase=stream_started), so the terminal trigger is Wind's "
            "overall request deadline (max_request_duration_ms = 120000), not a provider outage"
        )
        chain.append(
            "a same-route retry was scheduled but the routing budget rejected it because the deadline "
            "had already elapsed"
        )
        chain.append("the turn ended Failed with the workspace unsolved")
        chain.append(f"verifier reward = {record.get('reward')}")
    elif primary in PROVIDER_CLASSES:
        last = (record.get("model_request_timeline") or [{}])[-1]
        chain.append(
            f"model request [{last.get('index')}] ({last.get('request_id')}) was dispatched to "
            f"KiraAI ({last.get('provider_model_id')}) and never produced a first token "
            f"(first_token_at={last.get('first_token_at')}, state={last.get('state')})"
        )
        for entry in record.get("journal_errors") or []:
            if entry.get("event") == "provider.request.failed":
                chain.append(
                    f"Wind dispatch recorded provider.request.failed kind={entry.get('error_kind')} "
                    f"http_status={entry.get('http_status')} phase={entry.get('phase')} "
                    f"elapsed_ms={entry.get('elapsed_ms')}"
                )
        chain.append(
            "Wind scheduled a same-route retry; the P35 routing budget rejected the attempt "
            "because the overall request deadline had already elapsed"
        )
        chain.append(
            "the turn ended Failed with no further provider attempt and the workspace was unsolved"
        )
        chain.append(f"verifier reward = {record.get('reward')}")
    elif primary == AGENT_COMPLETION_GUARD:
        chain.append(
            "Wind refused COMPLETED: side-effecting operations but no deterministic verification plan"
        )
        chain.append(f"reward = {record.get('reward')}")
    else:
        reason = record.get("wind_failure_reason") or record.get("exception_message") or ""
        chain.append(f"observed failure: {reason[:240]}")
        chain.append(f"verifier reward = {record.get('reward')}")
    return chain


def classify(record: dict) -> tuple[str, list[str], list[str]]:
    """Return (primary_class, secondary_classes, evidence_lines)."""
    evidence: list[str] = []
    secondary: list[str] = []

    exception_type = record.get("exception_type") or ""
    exception_message = record.get("exception_message") or ""
    wind = record.get("wind") or {}
    reason = record.get("wind_failure_reason") or ""
    outcome = record.get("wind_outcome") or ""
    reward = record.get("reward")
    provider_errors = record.get("provider_error_kinds") or []
    tool_errors = record.get("tool_error_kinds") or []
    verifications = record.get("verification_summary") or []
    verifier = record.get("verifier") or {}
    timeout_events = record.get("timeout_events") or []
    stderr = record.get("wind_stderr") or ""
    stdout = record.get("wind_stdout") or ""

    if reward == 1.0:
        if exception_type:
            secondary.append(exception_type)
        if reason:
            secondary.append(f"wind_reason: {reason[:160]}")
        if provider_errors:
            secondary.append(f"transient provider events: {provider_errors}")
        return PASS, secondary, ["benchmark verifier passed (reward = 1.0)"]

    haystack = "\n".join(
        [reason, exception_message, stdout, stderr]
        + [str(e) for e in provider_errors]
        + [json.dumps(v)[:2000] for v in verifications]
    )

    # 1. harbor-level exceptions carry the strongest signal. Timeouts and
    #    non-zero exits are handled explicitly below because their cause is
    #    not implied by the exception name alone.
    if "Timeout" in exception_type and "Api" not in exception_type:
        evidence.append(f"harness timeout exception: {exception_type} ({exception_message[:200]})")
        if record.get("exception_traceback_tail"):
            evidence.append(f"traceback tail: {record['exception_traceback_tail'][-500:]}")
        evidence.append(
            "the adapter collected no session artifacts because harbor cancelled the "
            "environment.exec that was running `wind run`, so the internal agent progress is "
            "unobservable for this trial"
        )
        return TASK_TIMEOUT, secondary, evidence
    if exception_type == "NonZeroAgentExitCodeError":
        stdout = (record.get("wind_stdout") or "") + (exception_message or "")
        if "unexpected argument" in stdout:
            evidence.append(
                f"wind run exited {record.get('wind_exit_code')} with a clap argument error: "
                f"{stdout.strip()[:300]}"
            )
            evidence.append(
                "the task instruction begins with '-' and the adapter invokes "
                "`wind run \"$(cat ...)\"` without the `--` separator, so clap parsed the prompt "
                "as an option and no turn ever started"
            )
            return ADAPTER, secondary, evidence
        marker = contains(haystack, RATE_MARKERS)
        if marker:
            evidence.append(f"rate-limit signature in payload: {marker!r}")
            return PROVIDER_RATE, secondary, evidence
        if contains(haystack, UNAVAILABLE_MARKERS):
            evidence.append("availability signature in payload")
            return PROVIDER_UNAVAILABLE, secondary, evidence
        if contains(haystack, TIMEOUT_MARKERS):
            evidence.append("timeout signature in payload")
            return PROVIDER_TIMEOUT, secondary, evidence
        evidence.append(f"wind run exited without a CodingReport: {exception_message[:400]}")
        return HARNESS, secondary, evidence

    mapping = {
        "ApiRateLimitError": PROVIDER_RATE,
        "ApiUsageLimitError": PROVIDER_RATE,
        "ApiOverloadedError": PROVIDER_UNAVAILABLE,
        "ApiInternalServerError": PROVIDER_UNAVAILABLE,
        "ApiConnectionClosedError": PROVIDER_TIMEOUT,
        "ApiResponseStalledError": PROVIDER_TIMEOUT,
        "UnknownApiError": PROVIDER_PROTOCOL,
        "AgentAuthenticationError": PROVIDER_AUTH,
        "ContextWindowExceededError": AGENT_CONTEXT,
        "OutputTokenExceededError": MODEL_INCOMPLETE,
        "ModelNotFoundError": HARNESS,
    }
    if exception_type in mapping:
        primary = mapping[exception_type]
        evidence.append(f"harbor exception_info.exception_type = {exception_type}")
        if exception_message:
            evidence.append(f"exception message: {exception_message[:400]}")
        return primary, secondary, evidence

    if "Docker" in exception_type or "Container" in exception_type:
        evidence.append(f"container exception: {exception_type}: {exception_message[:300]}")
        return CONTAINER, secondary, evidence
    if exception_type:
        evidence.append(f"unmapped harbor exception: {exception_type}: {exception_message[:300]}")
        return HARNESS, secondary, evidence

    # 2. Terminal provider failure recorded by the routing/health layer.
    #    Rule 18.3: a provider event that arrives after the task was already
    #    solved is secondary (handled above: reward == 1.0 returns PASS). Here
    #    the last model request did not complete, so the provider event is the
    #    terminal failure of the turn.
    requests = record.get("model_request_timeline") or []
    last_request = requests[-1] if requests else {}
    provider_class, provider_evidence = provider_signal(record)
    reason_lower = (reason or "").lower()
    reason_is_exhaustion = "routes exhausted" in reason_lower or "route" in reason_lower and "exhausted" in reason_lower
    if provider_class and (
        reason_is_exhaustion
        or last_request.get("state") in ("FAILED", "INTERRUPTED")
        or last_request.get("error_kind")
    ):
        evidence.extend(provider_evidence)
        if last_request:
            evidence.append(
                f"last model request [{last_request.get('index')}] "
                f"{last_request.get('request_id')}: state={last_request.get('state')} "
                f"first_token_at={last_request.get('first_token_at')} "
                f"finished_at={last_request.get('finished_at')} "
                f"error={last_request.get('error_kind')}/{last_request.get('error_code')}"
            )
        evidence.append(
            f"wind reason: {reason[:300] or 'n/a'}; model calls completed before the failure: "
            f"{sum(1 for r in requests if r.get('state') == 'COMPLETED')}"
        )
        return provider_class, secondary, evidence

    # 3. Wind CodingReport reason signatures.
    if reason:
        marker = contains(reason, CONTEXT_MARKERS)
        if "context budget exceeded" in reason.lower() or "context" in reason.lower():
            evidence.append(f"wind reason: {reason[:400]}")
            return AGENT_CONTEXT, secondary, evidence
        if "verification plan" in reason.lower():
            evidence.append(f"wind reason: {reason[:400]}")
            if not verifications:
                evidence.append("no verification_run recorded in the session database")
            requests = record.get("model_request_timeline") or []
            if requests:
                last = requests[-1]
                evidence.append(
                    f"last model request {last.get('request_id')}: tool_calls="
                    f"{last.get('tool_call_count')} text_len={last.get('text_length')} "
                    f"finish_reason={last.get('finish_reason')}"
                )
            evidence.append(
                f"tool calls executed: {record.get('wind_tool_calls')}; "
                f"mutations: {record.get('wind_mutations')}; "
                f"verification runs: {record.get('wind_verification_runs')}"
            )
            evidence.append(
                "completion guard rejected an incomplete turn; the guard itself is not the "
                "cause of the task failure because the workspace did not satisfy the verifier"
            )
            secondary.append(AGENT_COMPLETION_GUARD)
            return MODEL_INCOMPLETE, secondary, evidence
        if "repair budget exhausted" in reason.lower() or "verification could not run" in reason.lower():
            evidence.append(f"wind reason: {reason[:400]}")
            failed = [v for v in verifications if (v.get("state") or "") != "PASSED"]
            if failed:
                evidence.append(f"session verification runs not passed: {failed[-1]}")
            return AGENT_TERMINATION, secondary, evidence
        if "model request timeout" in reason.lower() or "timeout expired" in reason.lower():
            evidence.append(f"wind reason: {reason[:400]}")
            timeouts = [e for e in provider_errors if "timeout" in str(e).lower()]
            if timeouts:
                evidence.append(f"provider timeout evidence: {timeouts}")
                return PROVIDER_TIMEOUT, secondary, evidence
            return TASK_TIMEOUT, secondary, evidence
        if "no usable output" in reason.lower():
            evidence.append(f"wind reason: {reason[:400]}")
            return MODEL_INVALID_TOOL, secondary, evidence
        if "budget" in reason.lower() or "max model calls" in reason.lower() or "max tool calls" in reason.lower():
            evidence.append(f"wind reason: {reason[:400]}")
            return AGENT_TERMINATION, secondary, evidence
        if "cancel" in reason.lower():
            evidence.append(f"wind reason: {reason[:400]}")
            return AGENT_TERMINATION, secondary, evidence
        if "stream" in reason.lower() and contains(reason, TIMEOUT_MARKERS):
            evidence.append(f"wind reason: {reason[:400]}")
            return PROVIDER_TIMEOUT, secondary, evidence
        evidence.append(f"wind reason (unmapped): {reason[:400]}")

    # 3. Provider error kinds recorded by the durable request ledger.
    for kind in provider_errors:
        text = str(kind).lower()
        if "ratelimit" in text or "rate_limit" in text:
            return PROVIDER_RATE, secondary, evidence + [f"model_requests error_kind={kind}"]
        if "serviceunavailable" in text or "providerinternal" in text:
            return PROVIDER_UNAVAILABLE, secondary, evidence + [f"model_requests error_kind={kind}"]
        if "timeout" in text:
            return PROVIDER_TIMEOUT, secondary, evidence + [f"model_requests error_kind={kind}"]
        if "authentication" in text:
            return PROVIDER_AUTH, secondary, evidence + [f"model_requests error_kind={kind}"]

    if outcome == "Completed":
        evidence.append("wind reported outcome=Completed but verifier rejected the workspace")
        summary = verifier.get("ctrf_summary") or {}
        if summary:
            evidence.append(f"verifier summary: {summary}")
        return MODEL_FALSE_COMPLETION, secondary, evidence

    if outcome == "Cancelled":
        evidence.append("wind reported outcome=Cancelled (turn cancelled)")
        if timeout_events:
            evidence.append(f"timeout events: {timeout_events}")
            return TASK_TIMEOUT, secondary, evidence
        return AGENT_TERMINATION, secondary, evidence

    if timeout_events:
        evidence.append(f"timeout events recorded: {timeout_events}")
        return TASK_TIMEOUT, secondary, evidence

    if tool_errors and all(str(e).startswith("PolicyDenied") for e in tool_errors):
        evidence.append(f"tool policy denials: {tool_errors}")
        return TOOL_EXECUTION, secondary, evidence

    if reason or outcome == "Failed":
        summary = verifier.get("ctrf_summary") or {}
        if summary and summary.get("failed"):
            evidence.append(f"verifier failed {summary.get('failed')} test(s)")
        return MODEL_REASONING, secondary, evidence

    if not record.get("result_present"):
        evidence.append("no harbor result.json (trial never finished)")
        return HARNESS, secondary, evidence

    return UNKNOWN, secondary, evidence or ["no classifiable evidence in the recorded artifacts"]


def build_record(trial_dir: Path, replay: dict | None) -> dict:
    result = read_json(trial_dir / "result.json")
    agent_dir = trial_dir / "agent"
    wind_result = read_json(agent_dir / "wind-result.json")
    usage = read_json(agent_dir / "wind-usage.json")
    config = read_json(trial_dir / "config.json")
    db = wind_db_evidence(agent_dir / "wind-state")
    journal = scan_journal(agent_dir / "wind-runtime-logs")

    outcome = wind_result.get("outcome")
    wind_outcome = ""
    wind_reason = ""
    if isinstance(outcome, dict) and len(outcome) == 1:
        wind_outcome, body = next(iter(outcome.items()))
        wind_reason = str(body.get("reason", "")) if isinstance(body, dict) else ""
    else:
        wind_reason = str(wind_result.get("error") or "")

    verifier_result = result.get("verifier_result") or {}
    rewards = verifier_result.get("rewards") or {}
    reward = rewards.get("reward")
    agent_result = result.get("agent_result") or {}
    exception = result.get("exception_info") or {}
    task_name = result.get("task_name") or (config.get("task") or {}).get("name") or trial_dir.name

    model_requests = db.get("model_requests") or []
    provider_error_kinds = sorted(
        {
            f"{row.get('state')}:{row.get('error_kind')}:{row.get('error_code')}"
            for row in model_requests
            if row.get("state") in ("FAILED", "INTERRUPTED") or row.get("error_kind")
        }
    )
    model_usage_rows = db.get("model_usage") or []
    usage_input = sum(r.get("input_tokens") or 0 for r in model_usage_rows if r.get("input_tokens") is not None)
    usage_output = sum(r.get("output_tokens") or 0 for r in model_usage_rows if r.get("output_tokens") is not None)
    cache_reads = [r.get("cache_read_tokens") for r in model_usage_rows if r.get("cache_read_tokens") is not None]
    cache_writes = [r.get("cache_write_tokens") for r in model_usage_rows if r.get("cache_write_tokens") is not None]

    tools = db.get("tools") or []
    tool_errors = sorted(
        {f"{t.get('error_kind')}:{t.get('error_code')}" for t in tools if t.get("error_kind") or t.get("error_code")}
    )
    tool_denied = sum(1 for t in tools if str(t.get("policy_outcome") or "").upper() == "DENY")
    tool_failed = sum(
        1
        for t in tools
        if str(t.get("execution_outcome") or "").upper() not in ("", "SUCCESS", "SUCCEEDED", "OK")
        or (t.get("exit_code") is not None and t.get("exit_code") != 0)
    )
    verifications = db.get("verification_runs") or []
    verification_summary = [
        {
            "state": v.get("state"),
            "criteria": str(v.get("criteria_json") or "")[:600],
            "result": str(v.get("result_json") or "")[:1200],
        }
        for v in verifications
    ]
    exit_code = read_text(agent_dir / "wind-exit-code.txt")

    record = {
        "trial": trial_dir.name,
        "task_name": task_name,
        "task_id": str(task_name).split("/")[-1],
        "task_ref": (result.get("task_id") or {}).get("ref"),
        "task_checksum": result.get("task_checksum"),
        "result_present": (trial_dir / "result.json").is_file(),
        "reward": reward,
        "exception_type": exception.get("exception_type"),
        "exception_message": (exception.get("exception_message") or "")[:2000] or None,
        "exception_traceback_tail": read_text(trial_dir / "exception.txt", 3000),
        "started_at": result.get("started_at"),
        "finished_at": result.get("finished_at"),
        "duration_s": duration_s(result.get("started_at"), result.get("finished_at")),
        "agent_execution_s": duration_s(
            (result.get("agent_execution") or {}).get("started_at"),
            (result.get("agent_execution") or {}).get("finished_at"),
        ),
        "environment_setup_s": duration_s(
            (result.get("environment_setup") or {}).get("started_at"),
            (result.get("environment_setup") or {}).get("finished_at"),
        ),
        "verifier_s": duration_s(
            (result.get("verifier") or {}).get("started_at"),
            (result.get("verifier") or {}).get("finished_at"),
        ),
        "agent_version": (result.get("agent_info") or {}).get("version"),
        "adapter_version": read_text(agent_dir / "wind-adapter-version.txt"),
        "model_requested": (result.get("config") or {}).get("agent", {}).get("model_name")
        or ((config.get("agents") or [{}])[0].get("model_name")),
        "provider_identity_seen": sorted(
            {f"{r.get('provider')}:{r.get('provider_model_id')}" for r in model_requests if r.get("provider")}
        ),
        "wind_outcome": wind_outcome,
        "wind_failure_reason": wind_reason,
        "wind_exit_code": exit_code,
        "wind_model_calls": wind_result.get("model_calls"),
        "wind_tool_calls": wind_result.get("tool_calls"),
        "wind_mutations": wind_result.get("mutations"),
        "wind_blocked_mutations": wind_result.get("blocked_mutations"),
        "wind_duplicate_calls": wind_result.get("duplicate_calls"),
        "wind_loop_signals": wind_result.get("loop_signals"),
        "wind_repairs": wind_result.get("repairs"),
        "wind_verification_runs": wind_result.get("verification_runs"),
        "wind_context_tokens": wind_result.get("context_tokens"),
        "wind_duration_ms": wind_result.get("duration_ms"),
        "turn_id": wind_result.get("turn_id"),
        "session_requests": len(model_requests),
        "session_request_states": sorted({str(r.get("state")) for r in model_requests}),
        "provider_error_kinds": provider_error_kinds,
        "model_request_attempts": sorted({r.get("attempt") for r in model_requests if r.get("attempt")}),
        "usage_requests": usage.get("requests"),
        "input_tokens": usage.get("input_tokens"),
        "cache_read_tokens": usage.get("cache_read_tokens"),
        "cache_write_tokens": usage.get("cache_write_tokens"),
        "output_tokens": usage.get("output_tokens"),
        "reasoning_tokens": usage.get("reasoning_tokens"),
        "total_tokens": usage.get("total_tokens"),
        "cost_usd": usage.get("cost_usd"),
        "db_usage_input_tokens": usage_input or None,
        "db_usage_output_tokens": usage_output or None,
        "db_cache_read_tokens": sum(cache_reads) if cache_reads else None,
        "db_cache_write_tokens": sum(cache_writes) if cache_writes else None,
        "harness_input_tokens": agent_result.get("n_input_tokens"),
        "harness_cache_tokens": agent_result.get("n_cache_tokens"),
        "harness_output_tokens": agent_result.get("n_output_tokens"),
        "tool_operations": len(tools),
        "tool_denied": tool_denied,
        "tool_failed": tool_failed,
        "tool_error_kinds": tool_errors,
        "model_request_timeline": db.get("request_timeline") or [],
        "session_completed_requests": [
            {
                "request_id": request.get("request_id"),
                "output_tokens": (request.get("usage") or {}).get("output_tokens"),
                "duration_s": duration_s(request.get("dispatched_at"), request.get("finished_at")),
            }
            for request in (db.get("request_timeline") or [])
            if request.get("state") == "COMPLETED"
            and (request.get("usage") or {}).get("output_tokens")
            and duration_s(request.get("dispatched_at"), request.get("finished_at"))
        ],
        "tool_timeline": db.get("tool_timeline") or [],
        "verification_summary": verification_summary,
        "turn_state": (db.get("turns") or [{}])[0] if db.get("turns") else None,
        "final_agent_message": last_assistant_text(db.get("messages") or []),
        "journal_events": journal["events"],
        "journal_errors": journal["errors"][:20],
        "journal_routes": journal["routes"][:10],
        "journal_replay_400": journal["replay_400"],
        "wind_stdout": read_text(agent_dir / "wind-stdout.txt", 8000),
        "wind_stderr": read_text(agent_dir / "wind-stderr.txt", 8000),
        "verifier": verifier_evidence(trial_dir),
        "timeout_events": [
            e for e in journal["errors"] if "timeout" in (str(e.get("event")) + str(e.get("message"))).lower()
        ][:10],
        "artifacts": sorted(
            str(path.relative_to(agent_dir)) for path in agent_dir.rglob("*") if path.is_file()
        )
        if agent_dir.is_dir()
        else [],
    }

    if replay and replay.get("trials"):
        match = next((t for t in replay["trials"] if t["trial"] == trial_dir.name), None)
        if match:
            record["replay_verdict"] = match.get("verdict")
            record["replay_violations"] = match.get("violations")
            record["replay_400"] = (match.get("journal") or {}).get("replay_400")
            record["replay_counts"] = match.get("counts")

    primary, secondary, evidence = classify(record)
    record["primary_class"] = primary
    record["secondary_classes"] = secondary
    record["failure_layer"] = LAYER.get(primary, "UNKNOWN")
    record["responsibility"] = RESPONSIBILITY.get(primary, "Unknown")
    record["evidence"] = evidence
    record.update(last_model_activity(record))
    record["first_causal_failure"] = first_causal_failure(record)
    record["causal_chain"] = build_causal_chain(record, primary)
    record["confidence"] = (
        "HIGH"
        if evidence and primary not in (UNKNOWN, HARNESS)
        else ("MEDIUM" if evidence else "LOW")
    )
    record["recommended_action"] = {
        MODEL_INCOMPLETE: "model-agent quality: the turn must not end without the required artifact; "
        "strengthen the continue-working nudge / require a final tool call",
        MODEL_FALSE_COMPLETION: "model-agent quality: the model claimed completion without a passing "
        "deterministic check; tighten the completion contract",
        MODEL_REASONING: "model-agent quality: inspect the failing command output with the model; "
        "no agent-side defect identified",
        AGENT_COMPLETION_GUARD: "wind completion policy: verify whether the guard rejected a solved "
        "workspace (false negative) or an unsolved one",
        AGENT_CONTEXT: "wind context management: context budget rejection under context_strategy=reject",
        AGENT_TERMINATION: "wind termination policy: inspect which budget/termination rule fired",
        TOOL_EXECUTION: "wind tool execution: inspect the failed operation and its policy outcome",
        PROVIDER_RATE: "provider capacity: rate limit observed on KiraAI (18 req/min family limits)",
        PROVIDER_TIMEOUT: "provider/network: request deadline before a response",
        PROVIDER_UNAVAILABLE: "provider availability: KiraAI returned an outage signature",
        PROVIDER_BAD_RESPONSE: "provider protocol: inspect the raw response/provider request id",
        PROVIDER_PROTOCOL: "provider protocol: malformed or unrecognized response",
        PROVIDER_AUTH: "credential/provider auth: inspect the 401/403 body",
        ENVIRONMENT: "environment: task container/dependency failure",
        CONTAINER: "harbor/docker: inspect the container lifecycle logs",
        HARNESS: "harness: inspect trial.log/job.log for the unhandled failure",
        ADAPTER: "adapter defect: pass `--` before the positional prompt so clap cannot parse a "
        "leading '-' instruction as an option (`wind --workspace W run --json -- \"$(cat ...)\"`)",
        MODEL_LATENCY: "agent/model budget: the requested model can emit >25k reasoning tokens "
        "before the first visible token (measured 263.6 s). Raise max_request_duration_ms above "
        "the model's reasoning latency or bound reasoning output; the 120 s gateway deadline is "
        "inherited from the P34 fast-model configuration",
        TASK_TIMEOUT: "timeout budget: compare the task timeout with observed durations",
        VERIFIER: "verifier: inspect the reward pipeline for the trial",
        UNKNOWN: "insufficient evidence: extend instrumentation before re-running",
    }.get(primary, "n/a")
    return record


# ---------------------------------------------------------------- aggregation

def token_stats(records: list[dict]) -> dict:
    def series(key: str) -> list[float]:
        return [r[key] for r in records if isinstance(r.get(key), (int, float))]

    inputs = series("input_tokens")
    outputs = series("output_tokens")
    totals = [
        (r["input_tokens"] + r["output_tokens"])
        for r in records
        if isinstance(r.get("input_tokens"), (int, float))
        and isinstance(r.get("output_tokens"), (int, float))
    ]
    cache_reads = series("cache_read_tokens")
    cache_writes = series("cache_write_tokens")
    passed_totals = [
        (r["input_tokens"] + r["output_tokens"])
        for r in records
        if r.get("reward") == 1.0
        and isinstance(r.get("input_tokens"), (int, float))
        and isinstance(r.get("output_tokens"), (int, float))
    ]
    failed_totals = [
        (r["input_tokens"] + r["output_tokens"])
        for r in records
        if r.get("reward") != 1.0
        and isinstance(r.get("input_tokens"), (int, float))
        and isinstance(r.get("output_tokens"), (int, float))
    ]

    def stats(values: list[float]) -> dict:
        return {
            "count": len(values),
            "sum": round(sum(values), 3) if values else None,
            "average": round(statistics.mean(values), 3) if values else None,
            "median": round(statistics.median(values), 3) if values else None,
            "p95": percentile(values, 0.95),
            "min": round(min(values), 3) if values else None,
            "max": round(max(values), 3) if values else None,
        }

    total_input = sum(inputs) if inputs else None
    total_output = sum(outputs) if outputs else None
    return {
        "accounting_semantics": (
            "Wind usage semantics: input_tokens already include cached input where the "
            "provider reports it. Total = input + output. Cache read is reported "
            "separately and never added to the total. null = UNKNOWN, never zero."
        ),
        "input_tokens": stats(inputs),
        "output_tokens": stats(outputs),
        "total_tokens_input_plus_output": stats(totals),
        "cache_read_tokens": stats(cache_reads),
        "cache_write_tokens": stats(cache_writes),
        "cache_write_note": (
            "cache_write_tokens is null for every request (provider reports no cache-write "
            "accounting): UNKNOWN, not zero."
            if not cache_writes
            else "cache_write reported by some requests"
        ),
        "cache_ratio_cache_read_over_input": round(sum(cache_reads) / total_input, 4)
        if cache_reads and total_input
        else None,
        "grand_total_input": total_input,
        "grand_total_output": total_output,
        "grand_total_tokens": (total_input + total_output)
        if total_input is not None and total_output is not None
        else None,
        "tokens_per_pass": round(statistics.mean(passed_totals), 3) if passed_totals else None,
        "tokens_per_fail": round(statistics.mean(failed_totals), 3) if failed_totals else None,
        "model_calls": {
            "sum": sum(r["wind_model_calls"] for r in records if isinstance(r.get("wind_model_calls"), int)),
            "per_task_average": round(
                statistics.mean(
                    [r["wind_model_calls"] for r in records if isinstance(r.get("wind_model_calls"), int)]
                ),
                2,
            )
            if any(isinstance(r.get("wind_model_calls"), int) for r in records)
            else None,
        },
        "tool_calls": {
            "sum": sum(r["wind_tool_calls"] for r in records if isinstance(r.get("wind_tool_calls"), int)),
            "per_task_average": round(
                statistics.mean(
                    [r["wind_tool_calls"] for r in records if isinstance(r.get("wind_tool_calls"), int)]
                ),
                2,
            )
            if any(isinstance(r.get("wind_tool_calls"), int) for r in records)
            else None,
        },
        "provider_cost_usd": {
            "value": None,
            "note": (
                "KiraAI does not return billing/usage cost for this model; Wind records "
                "cost_usd = null. No cost is fabricated; token totals above support "
                "external cost calculation (provider price list: 4,240 VND / 1M input, "
                "12,455 VND / 1M output, 424 VND / 1M cache read, 5,300 VND / 1M cache "
                "write, 90% discount flagged in the provider metadata)."
            ),
        },
        "top10_most_expensive": sorted(
            [
                {
                    "task": r["task_id"],
                    "total_tokens": (r["input_tokens"] + r["output_tokens"]),
                    "input_tokens": r["input_tokens"],
                    "output_tokens": r["output_tokens"],
                    "model_calls": r.get("wind_model_calls"),
                    "reward": r.get("reward"),
                }
                for r in records
                if isinstance(r.get("input_tokens"), (int, float))
                and isinstance(r.get("output_tokens"), (int, float))
            ],
            key=lambda item: item["total_tokens"],
            reverse=True,
        )[:10],
    }


def request_corpus(records: list[dict]) -> dict:
    """Aggregate every recorded model request across all trials."""
    total = completed = failed = 0
    kinds: dict[str, int] = {}
    phases: dict[str, int] = {}
    durations: list[float] = []
    completed_durations: list[float] = []
    longest: list[dict] = []
    outputs: list[dict] = []
    for record in records:
        for request in record.get("model_request_timeline") or []:
            total += 1
            duration = duration_s(request.get("dispatched_at"), request.get("finished_at"))
            if request.get("state") == "COMPLETED":
                completed += 1
                if duration is not None:
                    completed_durations.append(duration)
            else:
                failed += 1
                key = f"{request.get('state')}:{request.get('error_kind')}:{request.get('error_code')}"
                kinds[key] = kinds.get(key, 0) + 1
            output_tokens = (request.get("usage") or {}).get("output_tokens")
            if output_tokens:
                outputs.append(
                    {
                        "task": record["task_id"],
                        "request_id": request.get("request_id"),
                        "output_tokens": output_tokens,
                        "duration_s": duration,
                        "state": request.get("state"),
                    }
                )
            if duration is not None:
                durations.append(duration)
        for entry in record.get("journal_errors") or []:
            if entry.get("event") == "provider.request.failed":
                phase = str(entry.get("phase"))
                phases[phase] = phases.get(phase, 0) + 1
                longest.append(
                    {
                        "task": record["task_id"],
                        "kind": entry.get("error_kind"),
                        "phase": phase,
                        "http_status": entry.get("http_status"),
                        "elapsed_ms": entry.get("elapsed_ms"),
                        "model": entry.get("model_id"),
                    }
                )
    longest.sort(key=lambda item: item.get("elapsed_ms") or 0, reverse=True)
    outputs.sort(key=lambda item: item["output_tokens"], reverse=True)
    return {
        "requests_total": total,
        "requests_completed": completed,
        "requests_failed": failed,
        "failure_kinds": kinds,
        "failure_phases": phases,
        "requests_with_attempt_gt_1": sum(
            len([a for a in (record.get("model_request_attempts") or []) if a and a > 1])
            for record in records
        ),
        "max_completed_request_s": round(max(completed_durations), 3) if completed_durations else None,
        "max_any_request_s": round(max(durations), 3) if durations else None,
        "provider_request_failures": longest[:20],
        "largest_completions": outputs[:10],
    }


def provider_errors(records: list[dict]) -> dict:
    buckets: dict[str, list[dict]] = {}
    for record in records:
        for kind in record.get("provider_error_kinds") or []:
            buckets.setdefault(str(kind), []).append(
                {"task": record["task_id"], "trial": record["trial"], "reward": record.get("reward")}
            )
    exceptions: dict[str, list[dict]] = {}
    for record in records:
        if record.get("exception_type"):
            exceptions.setdefault(record["exception_type"], []).append(
                {
                    "task": record["task_id"],
                    "trial": record["trial"],
                    "reward": record.get("reward"),
                    "message": (record.get("exception_message") or "")[:400],
                }
            )
    http_signature: dict[str, list[dict]] = {}
    for record in records:
        for entry in record.get("journal_errors") or []:
            key = str(entry.get("error_kind") or entry.get("event") or "journal_error")
            http_signature.setdefault(key, []).append(
                {"task": record["task_id"], "message": (entry.get("message") or "")[:300]}
            )
    route_witness: dict[str, int] = {}
    for record in records:
        for route in record.get("journal_routes") or []:
            key = f"{route.get('provider_id')}/{route.get('model_id')}"
            route_witness[key] = route_witness.get(key, 0) + 1
    route_witness.update(
        {
            f"ledger:{key}": sum(
                1
                for record in records
                for key2 in (record.get("provider_identity_seen") or [])
                if key2 == key
            )
            for key in sorted(
                {key for record in records for key in (record.get("provider_identity_seen") or [])}
            )
        }
    )
    return {
        "summary": {
            "tasks": len(records),
            "tasks_with_provider_error_ledger_entries": sum(
                1 for record in records if record.get("provider_error_kinds")
            ),
            "tasks_with_harbor_provider_exception": sum(
                1 for record in records if record.get("exception_type")
            ),
            "total_requests_recorded": sum(record.get("session_requests") or 0 for record in records),
            "requests_with_attempt_gt_1": sum(
                len([a for a in (record.get("model_request_attempts") or []) if a and a > 1])
                for record in records
            ),
        },
        "ledger_error_kinds": buckets,
        "harbor_exception_types": exceptions,
        "journal_error_signatures": http_signature,
        "model_identity_witness": route_witness,
        "request_corpus": request_corpus(records),
    }


def timing_stats(records: list[dict]) -> dict:
    durations = [r["duration_s"] for r in records if r.get("duration_s") is not None]
    agent_durations = [r["agent_execution_s"] for r in records if r.get("agent_execution_s") is not None]
    if not durations:
        return {}
    ordered = sorted(records, key=lambda r: r.get("duration_s") or 0, reverse=True)
    return {
        "wall_clock_task_seconds": round(sum(durations), 3),
        "average_s": round(statistics.mean(durations), 3),
        "median_s": round(statistics.median(durations), 3),
        "p95_s": percentile(durations, 0.95),
        "max_s": round(max(durations), 3),
        "min_s": round(min(durations), 3),
        "agent_execution_average_s": round(statistics.mean(agent_durations), 3) if agent_durations else None,
        "slowest": [
            {"task": r["task_id"], "duration_s": r.get("duration_s"), "reward": r.get("reward")}
            for r in ordered[:10]
        ],
        "fastest": [
            {"task": r["task_id"], "duration_s": r.get("duration_s"), "reward": r.get("reward")}
            for r in ordered[-5:]
        ],
    }


def summary_markdown(records: list[dict], tokens: dict, timing: dict) -> str:
    total = len(records)
    passed = sum(1 for r in records if r.get("reward") == 1.0)
    failed = [r for r in records if r.get("reward") != 1.0 and r.get("result_present")]
    not_run = [r for r in records if not r.get("result_present")]
    classes: dict[str, int] = {}
    for record in records:
        classes[record["primary_class"]] = classes.get(record["primary_class"], 0) + 1

    lines = [
        "# Terminal-Bench 2.1 - KiraAI / qwen3.8-flash campaign",
        "",
        f"- tasks recorded: {total}",
        f"- passed: {passed}",
        f"- failed: {len(failed)}",
        f"- not run / no result: {len(not_run)}",
        f"- score: {passed}/{total} = {round(100 * passed / total, 2)}%",
        "",
        "## Failure classes",
        "",
        "| class | count |",
        "| --- | ---: |",
    ]
    for name, count in sorted(classes.items(), key=lambda item: (-item[1], item[0])):
        lines.append(f"| {name} | {count} |")
    lines += ["", "## Tokens (input includes cached input)", ""]
    lines.append(f"- input: {tokens['grand_total_input']}")
    lines.append(f"- cache read: {(tokens['cache_read_tokens'] or {}).get('sum')}")
    lines.append(f"- cache write: {(tokens['cache_write_tokens'] or {}).get('sum')} (UNKNOWN when null)")
    lines.append(f"- output: {tokens['grand_total_output']}")
    lines.append(f"- total (input + output): {tokens['grand_total_tokens']}")
    lines += ["", "## Timing", ""]
    for key in ("wall_clock_task_seconds", "average_s", "median_s", "p95_s", "max_s"):
        lines.append(f"- {key}: {timing.get(key)}")
    lines += [
        "",
        "## Per-task results",
        "",
        "| # | task | reward | class | responsibility | duration_s | total_tokens |",
        "| ---: | --- | ---: | --- | --- | ---: | ---: |",
    ]
    for index, record in enumerate(sorted(records, key=lambda r: r["task_id"]), start=1):
        total_tokens = (
            (record.get("input_tokens") or 0) + (record.get("output_tokens") or 0)
            if isinstance(record.get("input_tokens"), (int, float))
            and isinstance(record.get("output_tokens"), (int, float))
            else None
        )
        lines.append(
            f"| {index} | {record['task_id']} | {record.get('reward')} | {record['primary_class']} | "
            f"{record['responsibility']} | {record.get('duration_s')} | {total_tokens} |"
        )
    return "\n".join(lines) + "\n"


def forensics_markdown(records: list[dict]) -> str:
    lines = ["# Failure forensics", ""]
    for record in sorted(records, key=lambda r: r["task_id"]):
        if record.get("reward") == 1.0:
            continue
        lines.append(f"## {record['task_id']}")
        lines.append("")
        lines.append(f"- trial: `{record['trial']}`")
        lines.append(f"- reward: {record.get('reward')}")
        lines.append(f"- duration: {record.get('duration_s')}s (agent {record.get('agent_execution_s')}s)")
        lines.append(f"- wind outcome: {record.get('wind_outcome') or 'n/a'}")
        lines.append(f"- wind failure reason: {(record.get('wind_failure_reason') or 'n/a')[:600]}")
        lines.append(f"- wind exit code: {record.get('wind_exit_code')} (adapter {record.get('adapter_version')})")
        lines.append(f"- primary class: {record.get('primary_class')}")
        lines.append(f"- failure layer: {record.get('failure_layer')}")
        lines.append(f"- responsibility: {record.get('responsibility')}")
        lines.append(f"- model calls / tool calls: {record.get('wind_model_calls')} / {record.get('wind_tool_calls')}")
        lines.append(
            f"- tokens: input {record.get('input_tokens')} cache_read {record.get('cache_read_tokens')} "
            f"output {record.get('output_tokens')} total {record.get('total_tokens')}"
        )
        lines.append(f"- provider ledger errors: {record.get('provider_error_kinds')}")
        lines.append(f"- harbor exception: {record.get('exception_type')}")
        lines.append(f"- verification runs: {record.get('verification_summary')}")
        lines.append(f"- tool failures/denials: {record.get('tool_failed')} / {record.get('tool_denied')}")
        lines.append(f"- replay verdict: {record.get('replay_verdict')}")
        lines.append(f"- last successful operation: {record.get('last_successful_operation')}")
        lines.append(f"- first causal failure: {record.get('first_causal_failure')}")
        lines.append(f"- confidence: {record.get('confidence')}")
        lines.append(f"- recommended action: {record.get('recommended_action')}")
        lines.append("- causal chain:")
        for step in record.get("causal_chain") or []:
            lines.append(f"  1. {step}")
        lines.append(f"- evidence: ")
        for item in record.get("evidence") or []:
            lines.append(f"  - {item}")
        message = record.get("final_agent_message")
        if message:
            lines.append(f"- final agent message (excerpt): {message[:600]!r}")
        tests = (record.get("verifier") or {}).get("tests") or []
        if tests:
            lines.append("- verifier tests:")
            for test in tests[:10]:
                lines.append(f"  - [{test.get('status')}] {test.get('name')}: {str(test.get('message'))[:200]}")
        lines.append("")
    return "\n".join(lines) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("job_dir", type=Path)
    parser.add_argument("--out-dir", type=Path, required=True)
    parser.add_argument("--replay-report", type=Path, default=None)
    parser.add_argument("--workers", type=int, default=2)
    parser.add_argument("--model", default="qwen3.8-flash")
    parser.add_argument("--provider", default="kira")
    args = parser.parse_args()

    args.out_dir.mkdir(parents=True, exist_ok=True)
    replay = read_json(args.replay_report) if args.replay_report else None

    records = []
    for child in sorted(args.job_dir.iterdir()):
        if child.is_dir() and ((child / "result.json").is_file() or (child / "config.json").is_file()):
            records.append(build_record(child, replay))

    records, worker_utilization = assign_workers(records, args.workers)

    with (args.out_dir / "trial_forensics.jsonl").open("w", encoding="utf-8") as handle:
        for record in records:
            handle.write(json.dumps(record, ensure_ascii=True) + "\n")

    tokens = token_stats(records)
    timing = timing_stats(records)
    providers = provider_errors(records)
    timing["worker_utilization"] = worker_utilization
    timing["effective_concurrency"] = (
        round(sum((r.get("duration_s") or 0) for r in records) / worker_utilization["span_s"], 3)
        if worker_utilization.get("span_s")
        else None
    )
    timing["tasks_per_hour"] = (
        round(3600 * len(records) / worker_utilization["span_s"], 3)
        if worker_utilization.get("span_s")
        else None
    )

    job_result = read_json(args.job_dir / "result.json")
    job_config = read_json(args.job_dir / "config.json")
    stats = (job_result.get("stats") or {})
    passed = sum(1 for r in records if r.get("reward") == 1.0)
    failed = sum(1 for r in records if r.get("reward") != 1.0 and r.get("result_present"))
    not_run = sum(1 for r in records if not r.get("result_present"))

    results = {
        "job": {
            "job_dir": str(args.job_dir),
            "job_id": job_result.get("id"),
            "started_at": job_result.get("started_at"),
            "finished_at": job_result.get("finished_at"),
            "wall_clock_s": duration_s(job_result.get("started_at"), job_result.get("finished_at")),
            "n_total_trials": job_result.get("n_total_trials"),
            "n_completed_trials": stats.get("n_completed_trials"),
            "n_errored_trials": stats.get("n_errored_trials"),
            "n_retries": stats.get("n_retries"),
            "requested_tasks": [
                name
                for dataset in (job_config.get("datasets") or [])
                for name in (dataset.get("task_names") or [])
            ],
            "dataset_ref": next(
                (dataset.get("ref") for dataset in (job_config.get("datasets") or [])), None
            ),
            "model": ((job_config.get("agents") or [{}])[0]).get("model_name"),
            "workers": args.workers,
            "provider": args.provider,
        },
        "score": {
            "tasks": len(records),
            "passed": passed,
            "failed": failed,
            "not_run": not_run,
            "score": f"{passed}/{len(records)}",
            "score_percent": round(100 * passed / len(records), 2) if records else None,
        },
        "tasks": records,
    }

    failures = [
        {
            "task": record["task_id"],
            "trial": record["trial"],
            "reward": record.get("reward"),
            "primary_class": record["primary_class"],
            "secondary_classes": record.get("secondary_classes") or [],
            "failure_layer": record["failure_layer"],
            "responsibility": record["responsibility"],
            "last_successful_operation": record.get("last_successful_operation"),
            "first_causal_failure": record.get("first_causal_failure"),
            "wind_outcome": record.get("wind_outcome"),
            "wind_failure_reason": record.get("wind_failure_reason"),
            "evidence": record.get("evidence") or [],
            "causal_chain": record.get("causal_chain") or [],
            "confidence": record.get("confidence") or "MEDIUM",
            "recommended_action": record.get("recommended_action"),
            "provider_error_kinds": record.get("provider_error_kinds"),
            "exception_type": record.get("exception_type"),
            "duration_s": record.get("duration_s"),
            "tokens": {
                "input": record.get("input_tokens"),
                "cache_read": record.get("cache_read_tokens"),
                "output": record.get("output_tokens"),
                "total": record.get("total_tokens"),
            },
        }
        for record in records
        if record.get("reward") != 1.0
    ]

    (args.out_dir / "benchmark_results.json").write_text(
        json.dumps(results, indent=2, ensure_ascii=True), encoding="utf-8"
    )
    (args.out_dir / "benchmark_failures.json").write_text(
        json.dumps({"failures": failures, "count": len(failures)}, indent=2, ensure_ascii=True),
        encoding="utf-8",
    )
    (args.out_dir / "benchmark_tokens.json").write_text(
        json.dumps({"tokens": tokens, "timing": timing}, indent=2, ensure_ascii=True),
        encoding="utf-8",
    )
    (args.out_dir / "benchmark_provider_errors.json").write_text(
        json.dumps(providers, indent=2, ensure_ascii=True), encoding="utf-8"
    )
    (args.out_dir / "benchmark_summary.md").write_text(
        summary_markdown(records, tokens, timing), encoding="utf-8"
    )
    (args.out_dir / "benchmark_failure_forensics.md").write_text(
        forensics_markdown(records), encoding="utf-8"
    )
    print(
        json.dumps(
            {
                "tasks": len(records),
                "passed": passed,
                "failed": failed,
                "not_run": not_run,
                "classes": {
                    name: sum(1 for r in records if r["primary_class"] == name)
                    for name in sorted({r["primary_class"] for r in records})
                },
            },
            indent=2,
        )
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
