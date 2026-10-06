#!/usr/bin/env python3
"""Run one scoped Claude CLI worker through an isolated OpenRouter environment."""
from __future__ import annotations

import argparse
import datetime as dt
import json
import os
from pathlib import Path
import subprocess
import sys
import time


def main() -> int:
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--task", type=Path, required=True)
    parser.add_argument("--name", required=True)
    parser.add_argument("--timeout", type=int, default=1200)
    parser.add_argument("--read-only", action="store_true")
    parser.add_argument("--model", default="stealth/space-bunny-alpha")
    args = parser.parse_args()
    repo = Path(__file__).resolve().parent.parent
    folder = repo / "evidence" / "v2_execution" / "workers" / args.name
    folder.mkdir(parents=True, exist_ok=True)
    settings = json.loads((Path.home() / ".claude" / "settings.json").read_text(encoding="utf-8-sig"))
    env = os.environ.copy()
    token = env.get("OPENROUTER_API_KEY") or settings.get("env", {}).get("ANTHROPIC_AUTH_TOKEN", "")
    if not token.startswith("sk-or-"):
        raise SystemExit("No OpenRouter credential available")
    model = args.model
    env.update({"ANTHROPIC_BASE_URL": "https://openrouter.ai/api", "ANTHROPIC_AUTH_TOKEN": token,
                "ANTHROPIC_API_KEY": "", "OPENROUTER_API_KEY": token,
                "CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY": "1",
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1", "PYTHONIOENCODING": "utf-8"})
    for name in ("ANTHROPIC_MODEL", "ANTHROPIC_DEFAULT_OPUS_MODEL", "ANTHROPIC_DEFAULT_SONNET_MODEL",
                 "ANTHROPIC_DEFAULT_HAIKU_MODEL", "ANTHROPIC_DEFAULT_FABLE_MODEL",
                 "CLAUDE_CODE_SUBAGENT_MODEL", "ANTHROPIC_SMALL_FAST_MODEL"):
        env[name] = model
    for name in ("CLAUDE_CODE_USE_BEDROCK", "CLAUDE_CODE_USE_VERTEX", "CLAUDE_CODE_USE_FOUNDRY"):
        env.pop(name, None)
    spec = json.loads(args.task.read_text(encoding="utf-8"))
    prompt = spec["prompt"]
    tools = "Read,Glob,Grep,Bash" if args.read_only else "Read,Glob,Grep,Edit,Write,Bash"
    allowed = ["Read", "Glob", "Grep", "Bash(rtk *)"]
    if not args.read_only:
        for scope in spec.get("write_scopes", []):
            allowed.extend([f"Edit(/{scope})", f"Write(/{scope})"])
    command = [str(Path.home() / ".local" / "bin" / "claude.exe"), "-p", prompt,
               "--model", model, "--safe-mode", "--setting-sources", "", "--tools", tools,
               "--allowedTools", *allowed, "--permission-mode", "dontAsk", "--permission-prompts", "none",
               "--restricted", "--strict-mcp-config",
               "--no-session-persistence", "--max-turns", str(spec.get("max_turns", 70)),
               "--output-format", "stream-json", "--verbose", "--effort", "high",
               "--system-prompt", "You are a scoped implementation worker in WindAgent. Follow the task's file ownership boundaries strictly. Work autonomously within them. Preserve existing user edits. Do not commit, revert, delete, change security policy, expose credentials, or run concurrent cargo. Never read .env, .claude, user home, credentials, secrets or external files; never print environment variable values. Prefix shell commands with rtk. Never use hidden benchmark answers to tune runtime behavior. Report exact files changed, checks actually run, and remaining limitations."]
    start = time.monotonic()
    metadata = {"name": args.name, "model": model, "provider": "openrouter", "pid": None,
                "started_at": dt.datetime.now(dt.timezone.utc).isoformat(), "status": "STARTING",
                "task": str(args.task), "write_scopes": spec.get("write_scopes", [])}
    meta_path = folder / "status.json"
    def save():
        meta_path.write_text(json.dumps(metadata, indent=2) + "\n", encoding="utf-8")
    save()
    # Files drain both pipes concurrently in the OS, avoiding the Windows pipe limit.
    with (folder / "events.jsonl").open("w", encoding="utf-8") as out, \
            (folder / "stderr.log").open("w", encoding="utf-8") as err:
        proc = subprocess.Popen(command, cwd=repo, env=env, stdin=subprocess.DEVNULL,
                                stdout=out, stderr=err, creationflags=subprocess.CREATE_NO_WINDOW)
        metadata.update(pid=proc.pid, status="RUNNING")
        save()
        print(f"worker={args.name} pid={proc.pid} model={model}", flush=True)
        try:
            code = proc.wait(timeout=args.timeout)
        except subprocess.TimeoutExpired:
            stopped = subprocess.run(["taskkill", "/PID", str(proc.pid), "/T", "/F"], capture_output=True)
            metadata["cleanup_exit"] = stopped.returncode
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                metadata["cleanup_required_pid"] = proc.pid
            code = 124
    metadata.update(status="TIMEOUT" if code == 124 else "FINISHED", exit_code=code,
                    elapsed_seconds=round(time.monotonic() - start, 2))
    save()
    events = []
    for line in (folder / "events.jsonl").read_text(encoding="utf-8", errors="replace").splitlines():
        try:
            events.append(json.loads(line))
        except json.JSONDecodeError:
            pass
    results = [event for event in events if event.get("type") == "result"]
    if results:
        result = results[-1]
        (folder / "result.json").write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        print(str(result.get("result", ""))[:12000].replace(token, "[REDACTED]"), flush=True)
    print(f"worker={args.name} exit={code} elapsed={metadata['elapsed_seconds']}s", flush=True)
    return code


if __name__ == "__main__":
    raise SystemExit(main())
