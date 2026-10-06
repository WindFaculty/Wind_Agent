#!/usr/bin/env python3
"""Run a scoped OpenCode worker with credential-free, bounded evidence logs."""
from __future__ import annotations

import argparse
import datetime as dt
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time


def main() -> int:
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--task", type=Path, required=True)
    parser.add_argument("--name", required=True)
    parser.add_argument("--model", default="opencode/space-bunny-free")
    parser.add_argument("--timeout", type=int, default=1200)
    parser.add_argument("--resume-worker", help="Resume the recorded OpenCode session of this worker")
    args = parser.parse_args()
    repo = Path(__file__).resolve().parent.parent
    spec = json.loads(args.task.read_text(encoding="utf-8"))
    folder = repo / "evidence/v2_execution/workers" / args.name
    folder.mkdir(parents=True, exist_ok=True)
    # OpenCode read permissions match paths relative to the worktree.
    read = {"*": "deny", "*.md": "allow", "Cargo.toml": "allow", "Cargo.lock": "allow"}
    for area in ("core", "agent", "runtime", "services", "features", "infrastructure", "apps",
                 "integrations", "evaluation", "tests", "docs", "config", "migrations", "scripts", ".github/workflows"):
        read[area + "/*"] = "allow"
        read[area + "\\*"] = "allow"
    for pattern in ("*.env*", "*/.claude/*", "*/.codex/*", "*/.agents/*", "*/.git/*", "*/.aws/*", "*credential*", "*secret*"):
        read[pattern] = "deny"
        read[pattern.replace("/", "\\")] = "deny"
    for prefix in (".claude", ".codex", ".agents", ".aws", ".env"):
        read[prefix + "*"] = "deny"
    read[".git"] = "deny"
    read[".git/*"] = "deny"
    read[".git\\*"] = "deny"
    edit = {"*": "deny"}
    for scope in spec.get("write_scopes", []):
        edit[scope] = "allow"
        edit[scope.replace("/", "\\")] = "allow"
        edit[(repo / scope).as_posix()] = "allow"
        edit[str(repo / scope.replace("/", "\\"))] = "allow"
    permissions = {"*": "deny", "read": read, "glob": "allow", "edit": edit,
                   "external_directory": "deny", "bash": "deny", "grep": "deny", "task": "deny"}
    if spec.get("tool_less"):
        permissions = {"*": "deny"}
    system = ("You are a scoped implementation worker in WindAgent. Preserve existing dirty edits. "
              "Read only repository code/docs, never secrets or credentials. Follow the task's file ownership. "
              "Shell, network, subagents and external files are disabled; use read/glob/edit/write/patch tools. "
              "Do not run tests: give exact commands to root for serial execution. Do not commit, revert, delete, "
              "change security policy, existing benchmark answers or delegation. Code comments English; Markdown Vietnamese. "
              "Do not claim completion without evidence. Finish with changed files and remaining limitations.")
    if spec.get("tool_less"):
        system = ("You are a bounded code/data generation worker. No tools or files are available. "
                  "Use only the task description. Return exactly the requested structured output, without prose or fences. "
                  "Never request tools, credentials or external information.")
    config = {"$schema": "https://opencode.ai/config.json", "share": "disabled", "permission": permissions,
              "agent": {"wind-worker": {"mode": "primary", "description": "Scoped WindAgent worker",
                        "model": args.model, "prompt": system, "steps": spec.get("max_turns", 60),
                        "permission": permissions}}}
    kira = args.model == "kira/mimo-v2.6-flash-sale"
    if kira:
        if not os.environ.get("KIRAAI_API_KEY"):
            raise SystemExit("KIRAAI_API_KEY unavailable; no worker launched")
        config["provider"] = {"kira": {
            "npm": "@ai-sdk/openai-compatible", "name": "KiraAI",
            "options": {"baseURL": "https://kiraai.vn/api/v1", "apiKey": "{env:KIRAAI_API_KEY}"},
            "models": {"mimo-v2.6-flash-sale": {
                "name": "MiMo V2.6 Flash Sale",
                "limit": {"context": 32000, "output": 4096},
                "options": {"parallel_tool_calls": False}}}}}
        if not spec.get("tool_less"):
            config["agent"]["wind-worker"]["prompt"] += (
            " Use one tool call at a time. Never repeat a successful read or glob with identical arguments. "
            "Read only the relevant portions of owned files and their direct dependencies; write the requested changes promptly.")
    env = dict(os.environ, OPENCODE_CONFIG_CONTENT=json.dumps(config), PYTHONIOENCODING="utf-8")
    # No OpenRouter/Claude credential is needed by OpenCode's Free model.
    for key in list(env):
        if kira and key == "KIRAAI_API_KEY":
            continue
        if any(part in key.upper() for part in ("API_KEY", "AUTH_TOKEN", "ANTHROPIC", "OPENROUTER")):
            env.pop(key, None)
    executable = shutil.which("opencode")
    if not executable:
        raise SystemExit("OpenCode executable not found")
    command = [executable, "run", "--pure", "--model", args.model, "--agent", "wind-worker",
               "--format", "json", "--dir", str(repo), spec["prompt"]]
    if args.resume_worker:
        previous = repo / "evidence/v2_execution/workers" / args.resume_worker / "events.jsonl"
        session = next((json.loads(line).get("sessionID") for line in
                        previous.read_text(encoding="utf-8").splitlines()
                        if json.loads(line).get("sessionID")), None)
        if not session:
            raise SystemExit("No recorded OpenCode session to resume")
        command[1:1] = ["--session", session]
    record = {"name": args.name, "backend": "OpenCode CLI", "model": args.model,
              "task": str(args.task), "write_scopes": spec.get("write_scopes", []),
              "started_at": dt.datetime.now(dt.timezone.utc).isoformat(), "status": "STARTING"}
    status = folder / "status.json"
    def save():
        status.write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")
    save()
    start = time.monotonic()
    with (folder / "events.jsonl").open("w", encoding="utf-8") as out, (folder / "stderr.log").open("w", encoding="utf-8") as err:
        proc = subprocess.Popen(command, cwd=repo, env=env, stdin=subprocess.DEVNULL, stdout=out,
                                stderr=err, creationflags=subprocess.CREATE_NO_WINDOW)
        record.update(pid=proc.pid, status="RUNNING")
        save()
        print(f"worker={args.name} pid={proc.pid} model={args.model}", flush=True)
        try:
            code = proc.wait(timeout=args.timeout)
        except subprocess.TimeoutExpired:
            stopped = subprocess.run(["taskkill", "/PID", str(proc.pid), "/T", "/F"], capture_output=True)
            record["cleanup_exit"] = stopped.returncode
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                record["cleanup_required_pid"] = proc.pid
            code = 124
    record.update(status="TIMEOUT" if code == 124 else "FINISHED", exit_code=code,
                  elapsed_seconds=round(time.monotonic() - start, 2))
    save()
    texts = []
    for line in (folder / "events.jsonl").read_text(encoding="utf-8", errors="replace").splitlines():
        try:
            event = json.loads(line)
        except json.JSONDecodeError:
            continue
        if event.get("type") == "text":
            texts.append(event.get("part", {}).get("text", ""))
    (folder / "result.json").write_text(json.dumps({"text": texts}, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    if texts:
        print(texts[-1][:9000], flush=True)
    print(f"worker={args.name} exit={code}", flush=True)
    return code


if __name__ == "__main__":
    raise SystemExit(main())
