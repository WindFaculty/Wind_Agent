#!/usr/bin/env python3
"""Run a local verification command and retain its identity, log and exit code."""
from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time


def main() -> int:
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--name", required=True)
    parser.add_argument("--timeout", type=int, default=900)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    command = args.command
    if command and command[0] == "--":
        command = command[1:]
    if not command:
        parser.error("a command is required")
    repo = Path(__file__).resolve().parent.parent
    folder = repo / "evidence" / "v2_execution" / "checks"
    folder.mkdir(parents=True, exist_ok=True)
    log = folder / (args.name + ".log")
    record = {"name": args.name, "command": command, "started_at": dt.datetime.now(dt.timezone.utc).isoformat(),
              "head_sha": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=repo, text=True).strip(),
              "worktree_dirty": True, "log": str(log.relative_to(repo)), "status": "RUNNING"}
    status = folder / (args.name + ".json")
    status.write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")
    start = time.monotonic()
    env = dict(os.environ, PYTHONIOENCODING="utf-8")
    with log.open("w", encoding="utf-8") as output:
        try:
            proc = subprocess.Popen(command, cwd=repo, env=env, stdout=output, stderr=subprocess.STDOUT,
                                    stdin=subprocess.DEVNULL, creationflags=subprocess.CREATE_NO_WINDOW)
        except OSError as error:
            output.write(f"Command was not launched: {error}\n")
            output.flush()
            record.update(status="LAUNCH_FAILED", exit_code=127, reason=str(error),
                          elapsed_seconds=round(time.monotonic() - start, 2),
                          log_sha256=hashlib.sha256(log.read_bytes()).hexdigest())
            status.write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")
            print(f"check={args.name} not launched: {error}", flush=True)
            return 127
        record["pid"] = proc.pid
        status.write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")
        print(f"check={args.name} pid={proc.pid} log={log}", flush=True)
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
    record.update(status="FINISHED", exit_code=code, elapsed_seconds=round(time.monotonic() - start, 2),
                  log_sha256=hashlib.sha256(log.read_bytes()).hexdigest())
    status.write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")
    print(log.read_text(encoding="utf-8", errors="replace")[-6000:], flush=True)
    print(f"check={args.name} exit={code}", flush=True)
    return code


if __name__ == "__main__":
    raise SystemExit(main())
