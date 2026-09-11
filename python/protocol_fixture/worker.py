"""Minimal protocol fixture worker for WindAgent (G01-G05).

stdout carries newline-delimited JSON-RPC 2.0 protocol messages only.
Diagnostics go to stderr. This is a fixture, not the production intelligence
worker; it never sees credentials or database paths (ADR-009).
"""

from __future__ import annotations

import json
import sys
from typing import Any, Callable

PROTOCOL_VERSION = 1
WORKER_NAME = "protocol_fixture"


def _result(request_id: Any, result: Any) -> dict[str, Any]:
    return {"jsonrpc": "2.0", "id": request_id, "result": result}


def _error(request_id: Any, code: int, message: str) -> dict[str, Any]:
    return {"jsonrpc": "2.0", "id": request_id, "error": {"code": code, "message": message}}


def handle_message(raw: str) -> dict[str, Any] | None:
    """Handle one protocol line; returns the response (or None for shutdown)."""
    try:
        message = json.loads(raw)
    except json.JSONDecodeError:
        return _error(None, -32700, "PARSE_ERROR")

    if not isinstance(message, dict) or message.get("jsonrpc") != "2.0":
        return _error(None, -32600, "INVALID_REQUEST")

    request_id = message.get("id")
    method = message.get("method")
    params = message.get("params") or {}

    handlers: dict[str, Callable[[Any], Any]] = {
        "handshake": lambda p: {
            "protocol_version": PROTOCOL_VERSION,
            "worker": WORKER_NAME,
            "accepted": p.get("protocol_version") == PROTOCOL_VERSION,
        },
        "health": lambda _p: {"status": "ok", "worker": WORKER_NAME},
        "create_plan": lambda _p: {"plan": {"steps": []}, "confidence": 0.0},
    }

    if method == "shutdown":
        return None
    if method not in handlers:
        return _error(request_id, -32601, "METHOD_NOT_FOUND")
    return _result(request_id, handlers[method](params))


def run(stdin: Any = None, stdout: Any = None) -> int:
    stdin = stdin or sys.stdin
    stdout = stdout or sys.stdout
    for line in stdin:
        line = line.strip()
        if not line:
            continue
        response = handle_message(line)
        if response is None:
            return 0
        stdout.write(json.dumps(response, separators=(",", ":")) + "\n")
        stdout.flush()
    return 0


def main() -> int:
    return run()


if __name__ == "__main__":
    raise SystemExit(main())
