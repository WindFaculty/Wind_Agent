#!/usr/bin/env python3
"""Read-only Claude CLI arm for source QA. Live execution requires --execute.

The host keeps the answer key outside an isolated source-only workspace.
CLI cost/model metadata is retained as reported evidence, never provider billing
or physical-attempt telemetry. Unknown actual provenance prevents parity claims.
"""
from __future__ import annotations
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time

import runtime_runner as host

MODEL = "stealth/space-bunny-alpha"
BASE_URL = "https://openrouter.ai/api"


def cli_command(executable: str, workspace: Path, model: str = MODEL) -> list[str]:
    scope = workspace.resolve().as_posix()
    return [executable, "--print", "--model", model, "--output-format", "json",
            "--safe-mode", "--setting-sources", "", "--strict-mcp-config", "--restricted",
            "--permission-mode", "dontAsk", "--permission-prompts", "none",
            "--no-session-persistence", "--tools", "Read,Grep,Glob",
            "--allowedTools", f"Read({scope}/**)", f"Grep({scope}/**)", f"Glob({scope}/**)",
            "--max-turns", "12", "--system-prompt",
            "Inspect the supplied Rust source and answer the question concisely with source paths. "
            "Only read files within this workspace. Do not read credentials, home files, or answer keys."]


def parse_result(stdout: str, rc: int, task: dict, task_id: str) -> dict:
    """Grade only a successful final result; infrastructure errors stay unknown."""
    record = {"task_id": task_id, "arm": "claude-cli", "repeat_index": 0,
              "score_kind": "claude_cli_path_pass_rate", "is_windagent_runtime": False,
              "is_model_measurement": None, "physical_model_attempts": None,
              "verdict": "unknown", "cost": {"total_usd": None, "verified": False,
              "source": "UNKNOWN", "impact": "CLI estimated cost is not OpenRouter billed cost"},
              "model_actual": None, "provider_actual": None}
    try:
        report = json.loads(stdout)
    except (ValueError, TypeError):
        record["failure"] = {"secondary": ["malformed_report"], "reason": "CLI did not emit a JSON object"}
        return record
    if not isinstance(report, dict):
        record["failure"] = {"secondary": ["malformed_report"]}
        return record
    record["cli_reported_usage"] = report.get("usage")
    record["cli_reported_model_usage"] = report.get("modelUsage")
    record["cli_estimated_cost_usd"] = report.get("total_cost_usd")
    if rc != 0 or report.get("is_error") is not False or report.get("subtype") != "success":
        error = str(report.get("result") or report.get("errors") or "CLI failed")
        tag = "provider_error" if any(x in error.lower() for x in ("api error", "no endpoints", "provider", "429", "rate limit")) else "harness_crash"
        record["failure"] = {"secondary": [tag], "reason": error[:500]}
        return record
    answer = report.get("result")
    if not isinstance(answer, str):
        record["failure"] = {"secondary": ["malformed_report"]}
        return record
    passed, reason = host.grade(answer, task["asked"])
    record.update(verdict="solved" if passed else "failed", passed=passed, reason=reason, answer=answer)
    # A successful CLI response is evidence of an answer, not proof of the
    # provider's routed model identity or number of physical attempts.
    if not passed:
        record["failure"] = {"secondary": ["wrong_answer"], "reason": reason}
    return record


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--execute", action="store_true")
    parser.add_argument("--claude", default="claude")
    parser.add_argument("--model", default=MODEL)
    parser.add_argument("--timeout", type=int, default=540)
    args = parser.parse_args()
    if not 1 <= args.timeout <= 900:
        parser.error("timeout must be between 1 and 900 seconds")
    payload = json.loads(sys.stdin.read() or "{}")
    domain = payload.get("domain", "")
    if not isinstance(domain, str) or not re.fullmatch(r"[a-zA-Z0-9_-]+", domain):
        parser.error("domain must be a fixture identifier")
    if not isinstance(payload.get("task_id"), str) or not payload["task_id"]:
        parser.error("task_id is required")
    if not args.execute:
        print(json.dumps({"status": "PLAN_ONLY", "arm": "claude-cli", "model_requested": args.model,
                          "provider_requested": "openrouter", "scope": "source QA only",
                          "physical_model_attempts": 0, "is_model_measurement": False}))
        return 0
    executable = shutil.which(args.claude)
    if not executable:
        parser.error("Claude CLI executable not found")
    if not os.environ.get("OPENROUTER_API_KEY"):
        parser.error("OPENROUTER_API_KEY must be set; the runner does not read home credential files")
    repo = host.find_repo_root()
    os.environ["WIND_BENCH_SOURCE_QA"] = "1"
    task = host.load_task(repo, domain)
    if task["ungradeable"]:
        parser.error("fixture has no host-owned expected identifiers")
    prompt = payload.get("prompt") or task["prompt"]
    if not isinstance(prompt, str) or not prompt.strip():
        parser.error("prompt must be a nonempty string")
    parent = repo / "target" / "parity-workspaces"
    parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="claude-", dir=parent) as temporary:
        workspace = Path(temporary)
        index = host.crate_dirs(repo)
        copied = sum(host.copy_crate_source(repo, workspace, crate, index) for crate in task["source_crates"])
        if not copied:
            parser.error("no source files were provisioned")
        # Construct a minimal child environment, rather than inheriting other
        # provider credentials or automatic model-routing switches.
        env = {k: v for k, v in os.environ.items() if k.upper() in {
            "PATH", "SYSTEMROOT", "WINDIR", "TEMP", "TMP", "PATHEXT", "COMSPEC", "USERPROFILE", "HOME", "APPDATA", "LOCALAPPDATA"}}
        credential = os.environ["OPENROUTER_API_KEY"]
        env.update(ANTHROPIC_BASE_URL=BASE_URL, ANTHROPIC_AUTH_TOKEN=credential,
                   ANTHROPIC_API_KEY="", ANTHROPIC_MODEL=args.model,
                   ANTHROPIC_DEFAULT_OPUS_MODEL=args.model, ANTHROPIC_DEFAULT_SONNET_MODEL=args.model,
                   ANTHROPIC_DEFAULT_HAIKU_MODEL=args.model, CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1")
        start = time.monotonic()
        command = cli_command(executable, workspace, args.model)
        try:
            proc = subprocess.Popen(command, cwd=workspace, env=env, stdin=subprocess.PIPE,
                                    stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            try:
                stdout, stderr = proc.communicate(prompt.encode("utf-8"), timeout=args.timeout)
            except subprocess.TimeoutExpired:
                if os.name == "nt":
                    subprocess.run(["rtk", "proxy", "taskkill", "/PID", str(proc.pid), "/T", "/F"],
                                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)
                else:
                    proc.kill()
                stdout, stderr = proc.communicate(timeout=10)
                record = parse_result("{}", 124, task, payload["task_id"])
                record["failure"] = {"secondary": ["timeout"], "reason": "harness timeout; not a model capability failure"}
            else:
                clean = stdout.decode("utf-8", errors="replace").replace(credential, "[REDACTED]")
                record = parse_result(clean, proc.returncode, task, payload["task_id"])
        except (OSError, subprocess.SubprocessError) as exc:
            record = parse_result("{}", 1, task, payload["task_id"])
            record["failure"] = {"secondary": ["harness_crash"], "reason": str(exc).replace(credential, "[REDACTED]")}
        record.update(model_requested=args.model, provider_requested="openrouter",
                      duration_ms=round((time.monotonic() - start) * 1000), source_files=copied,
                      limitations=["provider-routed model and physical attempts UNKNOWN", "source QA does not measure code repair"])
        print(json.dumps(record, ensure_ascii=False, allow_nan=False))
        return 0 if record["verdict"] in {"solved", "failed"} else 3


if __name__ == "__main__":
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")
    raise SystemExit(main())
