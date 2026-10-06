#!/usr/bin/env python3
"""Summarize worker progress without printing prompts, source or credentials."""
from __future__ import annotations

import json
from pathlib import Path
import sys

sys.stdout.reconfigure(encoding="utf-8", errors="replace")
root = Path(__file__).resolve().parent.parent / "evidence/v2_execution"
rows = []
for status in sorted((root / "workers").glob("*/status.json")):
    data = json.loads(status.read_text(encoding="utf-8"))
    changes = []
    errors = []
    events = 0
    for line in status.with_name("events.jsonl").read_text(encoding="utf-8", errors="replace").splitlines():
        try:
            event = json.loads(line)
        except json.JSONDecodeError:
            continue
        events += 1
        message = event.get("message")
        if not isinstance(message, dict):
            continue
        for block in message.get("content", []):
            if not isinstance(block, dict):
                continue
            if block.get("type") == "tool_use" and block.get("name") in ("Write", "Edit"):
                changes.append(block.get("input", {}).get("file_path"))
            if block.get("type") == "tool_result" and block.get("is_error"):
                errors.append(str(block.get("content", ""))[:180])
    rows.append({"worker": status.parent.name,
                 **{key: data[key] for key in ("status", "exit_code", "elapsed_seconds") if key in data},
                 "events": events, "last_changes": changes[-3:], "recent_errors": errors[-2:],
                 "report_exists": (root / status.parent.name / "report.json").is_file()})
print(json.dumps(rows, ensure_ascii=False, indent=2))
