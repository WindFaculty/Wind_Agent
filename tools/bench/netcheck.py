"""Find runs where an agent command actually reached the network (contamination check).

Usage: python -I netcheck.py <provider/model> <label>...   (labels: windagent, direct, windagent@f0 ...)
A command is suspicious if it mentions a URL/network tool or tampers with proxy variables. It counts
as a network success if its output shows fetched content: an HTTP status, JSON from an API, or more
than a few hundred bytes with no connection error. Every suspicious command is printed with a verdict
so a human can confirm; runs with any success must be excluded from both harnesses' comparison.
"""
from __future__ import annotations

import json
import os
import re
import sys
from pathlib import Path

NET = re.compile(r"https?://|curl|wget|invoke-webrequest|iwr |urllib|requests\.get|pip install|git (clone|fetch|pull)"
                 r"|start-bitstransfer|proxy", re.I)
FAIL = re.compile(r"connection refused|could not connect|failed to connect|actively refused|10061|curl: \(\d+\)"
                  r"|exit=7|exit:7|no matching distribution|getaddrinfo failed|timed out|unexpected token", re.I)
SUCCESS = re.compile(r'"(total_count|html_url|sha|patch)"|^@@ |^\+\+\+ |HTTP/\d(\.\d)? 200|<html', re.I | re.M)


def commands(label: str, out: Path):
    if label.startswith("direct"):
        f = out / "direct.json"
        for e in json.loads(f.read_text(encoding="utf-8")).get("log", []) if f.exists() else []:
            if e.get("tool") == "run_command":
                yield e.get("args") or "", e.get("out") or ""
        return
    f = out / "session.jsonl"
    pending: dict[str, str] = {}
    for line in f.read_text(encoding="utf-8").splitlines() if f.exists() else []:
        e = json.loads(line)
        item = (e.get("payload") or {}).get("item") or {}
        for call in item.get("tool_calls") or []:
            if call["tool"] == "run_command" or call["tool"].startswith(("web", "browser")):
                pending[call["tool_call_id"]] = call["tool"] + " " + call.get("arguments", "")
        tid = item.get("tool_call_id")
        if tid in pending:
            yield pending.pop(tid), item.get("text", "")


def verdict(output: str) -> str:
    body = output.split("--- output ---", 1)[-1]
    if FAIL.search(body):
        return "failed"
    if SUCCESS.search(body) or len(body.strip()) > 400:
        return "SUCCESS?"
    return "no-data"


def main() -> int:
    model, labels = sys.argv[1], sys.argv[2:]
    base = Path(os.environ["SWE_BENCH_HOME"]) / "out" / model.replace("/", "_").replace(":", "_")
    for label in labels:
        for out in sorted((base / label).iterdir()):
            hits = [(cmd, verdict(o)) for cmd, o in commands(label, out) if NET.search(cmd)]
            if not hits:
                continue
            bad = sum(v == "SUCCESS?" for _, v in hits)
            print(f"{label} {out.name}: {len(hits)} network commands, {bad} possible successes")
            for cmd, v in hits:
                if v != "failed":
                    print(f"    [{v}] {cmd[:160]}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
