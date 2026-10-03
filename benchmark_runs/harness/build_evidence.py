"""P34.3.4 / P34.4 evidence builder and failure classifier.

Scans a harbor job directory and emits, per trial, the artifact-integrity
record required by P34.3.4 (task_id, timings, session/worker, model/provider,
token usage, tool calls, exit code, benchmark result, Wind result, failure
class, logs) plus the canary metrics required by P34.4.

Usage:
    python build_evidence.py <job_dir> [--out-dir <dir>] [--replay-report path]

Outputs under --out-dir (default: <job_dir>/evidence):
    tasks.jsonl    one JSON object per trial
    summary.json   aggregate metrics + gate verdict
    summary.md     human-readable report
"""

from __future__ import annotations

import argparse
import json
import re
import shutil
import sqlite3
import tempfile
from datetime import datetime, timezone
from pathlib import Path

PROVIDER = "kira"
PROVIDER_ENDPOINT = "https://kiraai.vn/api/v1"
WORKERS = 2

PASS = "PASS"
FAIL = "FAIL"
NOT_RUN = "NOT_RUN"

PROVIDER_CLASSES = {
    "FAIL_PROVIDER_429",
    "FAIL_PROVIDER_5XX",
    "FAIL_PROVIDER_TIMEOUT",
    "FAIL_PROVIDER_PROTOCOL",
}
WIND_CLASSES = {
    "FAIL_WIND_TOOL",
    "FAIL_WIND_REPLAY",
    "FAIL_WIND_RECOVERY",
    "FAIL_WIND_PERSISTENCE",
    "FAIL_WIND_WORKSPACE",
    "FAIL_WIND_INDEX",
    "FAIL_WIND_APPROVAL",
    "FAIL_WIND_RUNTIME",
}
HARNESS_CLASSES = {"FAIL_HARBOR", "FAIL_ADAPTER", "FAIL_RESULT_COLLECTION"}
ENVIRONMENT_CLASSES = {"FAIL_DOCKER", "FAIL_NETWORK", "FAIL_DEPENDENCY"}

_RATE_LIMIT = (
    "429",
    "rate limit",
    "rate-limit",
    "ratelimit",
    "too many requests",
    "quota",
    "giới hạn cuộc gọi",
    "yêu cầu/phút",
)
_OVERLOADED = ("temporarily unavailable", "overloaded", "service unavailable")
_SERVER = (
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
_TIMEOUT = (
    "timeout",
    "timed out",
    "connection reset",
    "connection closed",
    "connection refused",
    "connection aborted",
    "stream_interrupted",
    "streaminterrupted",
    "stream interrupted",
    "stream failed",
    "response stalled",
    "empty stream body",
)
_CONTEXT = (
    "context_overflow",
    "contextoverflow",
    "context window",
    "context length",
    "maximum context",
    "context budget exceeded",
)
_AUTH = (
    "invalid or expired session token",
    "invalid api key",
    "authentication failed",
    "unauthorized",
    "http 401",
)


def _read_json(path: Path) -> dict | None:
    try:
        value = json.loads(path.read_text(encoding="utf-8", errors="replace"))
    except (OSError, ValueError):
        return None
    return value if isinstance(value, dict) else None


def _read_text(path: Path) -> str | None:
    try:
        return path.read_text(encoding="utf-8", errors="replace").strip()
    except OSError:
        return None


def _contains(haystack: str, markers: tuple[str, ...]) -> bool:
    lower = haystack.lower()
    return any(marker in lower for marker in markers)


def _classify_provider_reason(reason: str) -> str | None:
    if _contains(reason, _AUTH):
        return "FAIL_HARNESS"
    if _contains(reason, _RATE_LIMIT):
        return "FAIL_PROVIDER_429"
    if _contains(reason, _CONTEXT):
        return "FAIL_AGENT_CONTEXT"
    if _contains(reason, _OVERLOADED):
        return "FAIL_PROVIDER_5XX"
    if _contains(reason, _SERVER):
        return "FAIL_PROVIDER_5XX"
    if _contains(reason, _TIMEOUT):
        return "FAIL_PROVIDER_TIMEOUT"
    return None


def _classify_exception(exception_type: str) -> str | None:
    if not exception_type:
        return None
    mapping = {
        "ApiRateLimitError": "FAIL_PROVIDER_429",
        "ApiUsageLimitError": "FAIL_PROVIDER_429",
        "ApiInternalServerError": "FAIL_PROVIDER_5XX",
        "ApiOverloadedError": "FAIL_PROVIDER_5XX",
        "ApiConnectionClosedError": "FAIL_PROVIDER_TIMEOUT",
        "ApiResponseStalledError": "FAIL_PROVIDER_TIMEOUT",
        "OutputTokenExceededError": "FAIL_MODEL_COMPLETION",
        "ContextWindowExceededError": "FAIL_AGENT_CONTEXT",
        "UnknownApiError": "FAIL_PROVIDER_PROTOCOL",
        "AgentSafetyRefusalError": "FAIL_MODEL_INSTRUCTION",
        "NonZeroAgentExitCodeError": "FAIL_WIND_RUNTIME",
        "AgentAuthenticationError": "FAIL_HARNESS",
        "ModelNotFoundError": "FAIL_ADAPTER",
        "NetworkConnectionError": "FAIL_NETWORK",
    }
    if exception_type in mapping:
        return mapping[exception_type]
    if "Docker" in exception_type or "Container" in exception_type:
        return "FAIL_DOCKER"
    if "Timeout" in exception_type:
        return "FAIL_HARNESS"
    return "FAIL_HARBOR"


def _session_id(db_dir: Path) -> str | None:
    source = db_dir / "wind.db"
    if not source.is_file():
        return None
    with tempfile.TemporaryDirectory(prefix="wind-ev-") as tmp:
        for suffix in ("", "-wal", "-shm"):
            candidate = Path(str(source) + suffix)
            if candidate.is_file():
                shutil.copy2(candidate, Path(tmp) / candidate.name)
        try:
            conn = sqlite3.connect(f"file:{Path(tmp) / 'wind.db'}?mode=ro", uri=True)
        except sqlite3.Error:
            return None
        try:
            row = conn.execute(
                "SELECT session_id FROM sessions ORDER BY created_at DESC LIMIT 1"
            ).fetchone()
            return row[0] if row else None
        except sqlite3.Error:
            return None
        finally:
            conn.close()


def _iso(value: str | None) -> str | None:
    return value


def _duration_s(start: str | None, end: str | None) -> float | None:
    if not start or not end:
        return None
    try:
        a = datetime.fromisoformat(start.replace("Z", "+00:00"))
        b = datetime.fromisoformat(end.replace("Z", "+00:00"))
    except ValueError:
        return None
    return round((b - a).total_seconds(), 3)


def _classify(record: dict) -> tuple[str, str]:
    """Return (failure_class, note).

    A well-formed Wind CodingReport is the primary evidence (adapter 0.2.0
    never raises for agent-level failures); the exception class is only the
    fallback when the payload is missing or unreadable.
    """
    if not record.get("trial_result_present"):
        return NOT_RUN, "trial did not finish (no result.json)"

    exception_type = record.get("exception_type") or ""
    reason = record.get("failure_reason") or ""
    outcome = record.get("wind_outcome") or ""
    reward = record.get("benchmark_reward")

    provider_class = _classify_provider_reason(reason) if reason else None
    exception_class = _classify_exception(exception_type)
    if provider_class is None and exception_class in PROVIDER_CLASSES:
        provider_class = exception_class

    # A passed trial is PASS; a transient provider/agent event on the path to
    # a passing verifier is recorded as a secondary event, never the primary
    # failure class.
    if reward == 1.0:
        note = "benchmark verifier passed"
        if outcome == "Failed":
            note += f"; wind reported failure: {reason[:120]}"
        if exception_class and exception_class not in (PASS, FAIL):
            note += f"; secondary exception {exception_type}"
        elif provider_class and provider_class in PROVIDER_CLASSES:
            note += f"; secondary transient provider event ({provider_class})"
        return PASS, note

    if provider_class:
        return provider_class, f"failure-reason signature match: {provider_class}"

    if outcome == "Completed":
        return "FAIL_MODEL_COMPLETION", "agent declared completion; verifier rejected"

    if outcome == "Cancelled":
        return "FAIL_AGENT_TERMINATION", "turn cancelled (budget or cancel token)"

    if outcome == "Failed" or reason:
        if "no verification plan" in reason or "verification plan provided" in reason:
            return (
                "FAIL_AGENT_TERMINATION",
                "wind refused completion: side effects without a deterministic verification plan",
            )
        if "repair budget exhausted" in reason or "verification could not run" in reason:
            return "FAIL_AGENT_TERMINATION", "verification failed and repair budget exhausted"
        if "model produced no usable output" in reason:
            return "FAIL_MODEL_REASONING", reason
        if reason:
            return "FAIL_MODEL_REASONING", reason

    if exception_class:
        return exception_class, f"exception {exception_type}"

    if not record.get("has_result"):
        return NOT_RUN, "trial produced no result.json (cancelled or aborted)"
    return "FAIL_RESULT_COLLECTION", "result present but outcome unreadable"


def _trial_record(trial_dir: Path, replay: dict | None) -> dict:
    trial_result_path = trial_dir / "result.json"
    result = _read_json(trial_result_path) or {}
    config = _read_json(trial_dir / "config.json") or {}
    agent_dir = trial_dir / "agent"
    wind_result = _read_json(agent_dir / "wind-result.json") or {}
    usage = _read_json(agent_dir / "wind-usage.json") or {}

    task_name = result.get("task_name") or config.get("task", {}).get("name") or trial_dir.name
    task_id = str(task_name).split("/")[-1]
    outcome = wind_result.get("outcome")
    if isinstance(outcome, dict) and len(outcome) == 1:
        wind_outcome, body = next(iter(outcome.items()))
        failure_reason = str(body.get("reason", "")) if isinstance(body, dict) else ""
    else:
        wind_outcome = ""
        failure_reason = str(wind_result.get("error") or "")

    verifier = result.get("verifier_result") or {}
    rewards = verifier.get("rewards") or {}
    reward = rewards.get("reward")
    exception = result.get("exception_info") or {}
    agent_result = result.get("agent_result") or {}

    record = {
        "trial": trial_dir.name,
        "task_id": task_id,
        "task_name": task_name,
        "started_at": _iso(result.get("started_at")),
        "finished_at": _iso(result.get("finished_at")),
        "duration_s": _duration_s(result.get("started_at"), result.get("finished_at")),
        "agent_duration_s": _duration_s(
            (result.get("agent_execution") or {}).get("started_at"),
            (result.get("agent_execution") or {}).get("finished_at"),
        ),
        "worker_id": None,
        "workers": WORKERS,
        "session_id": _session_id(agent_dir / "wind-state"),
        "model": (result.get("agent_info") or {}).get("model_info", {}).get("name")
        or (config.get("agents") or [{}])[0].get("model_name"),
        "provider": PROVIDER,
        "provider_endpoint": PROVIDER_ENDPOINT,
        "input_tokens": agent_result.get("n_input_tokens"),
        "cached_tokens": agent_result.get("n_cache_tokens"),
        "output_tokens": agent_result.get("n_output_tokens"),
        "cost_usd": agent_result.get("cost_usd"),
        "usage_requests": usage.get("requests"),
        "usage_total_tokens": usage.get("total_tokens"),
        "tool_calls": wind_result.get("tool_calls"),
        "model_calls": wind_result.get("model_calls"),
        "mutations": wind_result.get("mutations"),
        "blocked_mutations": wind_result.get("blocked_mutations"),
        "duplicate_calls": wind_result.get("duplicate_calls"),
        "loop_signals": wind_result.get("loop_signals"),
        "repairs": wind_result.get("repairs"),
        "verification_runs": wind_result.get("verification_runs"),
        "stale_evidence_blocks": wind_result.get("stale_evidence_blocks"),
        "turn_id": wind_result.get("turn_id"),
        "exit_code": _read_text(agent_dir / "wind-exit-code.txt"),
        "has_result": bool(wind_result),
        "trial_result_present": trial_result_path.is_file(),
        "wind_outcome": wind_outcome,
        "failure_reason": failure_reason,
        "benchmark_reward": reward,
        "exception_type": exception.get("exception_type"),
        "exception_message": exception.get("exception_message"),
        "agent_version": (result.get("agent_info") or {}).get("version"),
        "adapter_version": _read_text(agent_dir / "wind-adapter-version.txt"),
        "logs": sorted(
            str(path.relative_to(trial_dir))
            for path in agent_dir.rglob("*")
            if path.is_file()
        )
        if agent_dir.is_dir()
        else [],
    }

    if replay and replay.get("trials"):
        match = next((t for t in replay["trials"] if t["trial"] == trial_dir.name), None)
        if match:
            record["replay_verdict"] = match["verdict"]
            record["replay_violations"] = match["violations"]
            record["replay_400"] = match["journal"]["replay_400"]

    failure_class, note = _classify(record)
    record["failure_class"] = failure_class
    record["failure_note"] = note
    return record


def _summary(records: list[dict]) -> dict:
    def count(predicate) -> int:
        return sum(1 for r in records if predicate(r))

    rewards = [r["benchmark_reward"] for r in records if isinstance(r["benchmark_reward"], (int, float))]
    durations = [r["duration_s"] for r in records if r["duration_s"] is not None]
    input_tokens = [r["input_tokens"] for r in records if isinstance(r["input_tokens"], int)]
    cache_tokens = [r["cached_tokens"] for r in records if isinstance(r["cached_tokens"], int)]
    output_tokens = [r["output_tokens"] for r in records if isinstance(r["output_tokens"], int)]
    tool_calls = [r["tool_calls"] for r in records if isinstance(r["tool_calls"], int)]

    classes: dict[str, int] = {}
    for record in records:
        classes[record["failure_class"]] = classes.get(record["failure_class"], 0) + 1

    wind_failures = count(lambda r: r["failure_class"] in WIND_CLASSES)
    harness_failures = count(lambda r: r["failure_class"] in HARNESS_CLASSES)
    environment_failures = count(lambda r: r["failure_class"] in ENVIRONMENT_CLASSES)
    provider_failures = count(lambda r: r["failure_class"] in PROVIDER_CLASSES)
    not_run = count(lambda r: r["failure_class"] == NOT_RUN)
    duplicate_effects = sum(
        r["duplicate_calls"] for r in records if isinstance(r["duplicate_calls"], int)
    )
    replay_failures = count(lambda r: r.get("replay_verdict") == FAIL)
    replay_400 = sum(r.get("replay_400") or 0 for r in records)

    gate = "PASS"
    incomplete = not_run > 0
    if (
        wind_failures
        or harness_failures
        or environment_failures
        or replay_failures
        or replay_400
        or duplicate_effects
        or incomplete
    ):
        gate = "FAIL"

    return {
        "trials_total": len(records),
        "executed": count(lambda r: r["trial_result_present"]),
        "passed": count(lambda r: r["benchmark_reward"] == 1.0),
        "failed": count(lambda r: isinstance(r["benchmark_reward"], (int, float)) and r["benchmark_reward"] != 1.0),
        "not_run": not_run,
        "capability_score": round(
            count(lambda r: r["benchmark_reward"] == 1.0) / len(records), 4
        )
        if records
        else None,
        "reliability_score": round(
            1
            - (wind_failures + harness_failures + environment_failures + replay_failures)
            / len(records),
            4,
        )
        if records
        else None,
        "failure_classes": classes,
        "wind_caused_failures": wind_failures,
        "harness_failures": harness_failures,
        "environment_failures": environment_failures,
        "provider_failures": provider_failures,
        "model_failures": count(lambda r: r["failure_class"].startswith("FAIL_MODEL")),
        "agent_failures": count(lambda r: r["failure_class"].startswith("FAIL_AGENT")),
        "duplicate_side_effects": duplicate_effects,
        "replay_violations": replay_failures,
        "replay_http_400": replay_400,
        "token_usage": {
            "input_tokens": sum(input_tokens) if input_tokens else None,
            "cached_tokens": sum(cache_tokens) if cache_tokens else None,
            "output_tokens": sum(output_tokens) if output_tokens else None,
            "cache_ratio": round(sum(cache_tokens) / sum(input_tokens), 4)
            if input_tokens and cache_tokens
            else None,
            "per_trial_input": {r["task_id"]: r["input_tokens"] for r in records},
        },
        "wall_clock_s": round(sum(durations), 3) if durations else None,
        "max_trial_s": max(durations) if durations else None,
        "tool_calls_total": sum(tool_calls) if tool_calls else None,
        "tool_calls_per_task": round(sum(tool_calls) / len(tool_calls), 2) if tool_calls else None,
        "rewards": {r["task_id"]: r["benchmark_reward"] for r in records},
        "gate": gate,
        "gate_rules": {
            "infrastructure_failures_zero": harness_failures + environment_failures == 0,
            "critical_wind_failures_zero": wind_failures == 0,
            "replay_zero": replay_failures == 0 and replay_400 == 0,
            "duplicate_side_effects_zero": duplicate_effects == 0,
            "all_trials_completed": not incomplete,
        },
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("job_dir", type=Path)
    parser.add_argument("--out-dir", type=Path, default=None)
    parser.add_argument("--replay-report", type=Path, default=None)
    args = parser.parse_args()

    out_dir = args.out_dir or (args.job_dir / "evidence")
    out_dir.mkdir(parents=True, exist_ok=True)

    replay = _read_json(args.replay_report) if args.replay_report else None

    records = []
    for child in sorted(args.job_dir.iterdir()):
        if child.is_dir() and (
            (child / "result.json").is_file() or (child / "config.json").is_file()
        ):
            records.append(_trial_record(child, replay))

    with (out_dir / "tasks.jsonl").open("w", encoding="utf-8") as handle:
        for record in records:
            handle.write(json.dumps(record, ensure_ascii=True) + "\n")

    summary = _summary(records)
    (out_dir / "summary.json").write_text(
        json.dumps(summary, indent=2, ensure_ascii=True), encoding="utf-8"
    )

    lines = [
        "# P34.4 canary / P34.3.4 artifact integrity",
        "",
        f"- job: `{args.job_dir}`",
        f"- trials: {summary['trials_total']} "
        f"(passed {summary['passed']}, failed {summary['failed']}, not-run {summary['not_run']})",
        f"- capability score: {summary['capability_score']}",
        f"- reliability score: {summary['reliability_score']}",
        f"- wind-caused failures: {summary['wind_caused_failures']}",
        f"- harness/environment failures: "
        f"{summary['harness_failures']}/{summary['environment_failures']}",
        f"- provider failures: {summary['provider_failures']}",
        f"- duplicate side effects: {summary['duplicate_side_effects']}",
        f"- replay violations: {summary['replay_violations']} (HTTP 400: {summary['replay_http_400']})",
        f"- cache ratio: {summary['token_usage']['cache_ratio']}",
        f"- tool calls/task: {summary['tool_calls_per_task']}",
        "",
        f"## Gate: **{summary['gate']}**",
        "",
        "| trial | task | reward | class | note | duration_s | input | cached | output |",
        "| --- | --- | ---: | --- | --- | ---: | ---: | ---: | ---: |",
    ]
    for record in records:
        lines.append(
            "| {trial} | {task} | {reward} | {cls} | {note} | {dur} | {inp} | {cache} | {out} |".format(
                trial=record["trial"],
                task=record["task_id"],
                reward=record["benchmark_reward"],
                cls=record["failure_class"],
                note=record["failure_note"].replace("|", "/")[:90],
                dur=record["duration_s"],
                inp=record["input_tokens"],
                cache=record["cached_tokens"],
                out=record["output_tokens"],
            )
        )
    (out_dir / "summary.md").write_text("\n".join(lines) + "\n", encoding="utf-8")

    print(json.dumps(summary, indent=2))
    return 0 if summary["gate"] == "PASS" else 1


if __name__ == "__main__":
    raise SystemExit(main())
