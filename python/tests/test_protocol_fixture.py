"""Protocol fixture tests (G01 Python foundation).

These tests are part of `ci-python-protocol`; they must pass offline with no
provider credentials and no production worker installed.
"""

from __future__ import annotations

import io
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "python"))

from protocol_fixture import PROTOCOL_VERSION, handle_message  # noqa: E402
from protocol_fixture.worker import run  # noqa: E402


def test_handshake_reports_current_protocol_version():
    response = handle_message(
        json.dumps({"jsonrpc": "2.0", "id": "req-1", "method": "handshake", "params": {"protocol_version": 1}})
    )
    assert response == {
        "jsonrpc": "2.0",
        "id": "req-1",
        "result": {"protocol_version": 1, "worker": "protocol_fixture", "accepted": True},
    }


def test_handshake_rejects_unknown_version_without_crashing():
    response = handle_message(
        json.dumps({"jsonrpc": "2.0", "id": "req-2", "method": "handshake", "params": {"protocol_version": 2}})
    )
    assert response["result"]["accepted"] is False
    assert response["result"]["protocol_version"] == PROTOCOL_VERSION


def test_unknown_method_returns_method_not_found():
    response = handle_message(
        json.dumps({"jsonrpc": "2.0", "id": "req-3", "method": "do_magic", "params": {}})
    )
    assert response["error"]["code"] == -32601
    assert response["error"]["message"] == "METHOD_NOT_FOUND"


def test_malformed_json_returns_parse_error():
    response = handle_message("{not json")
    assert response["error"]["code"] == -32700


def test_wrong_jsonrpc_version_is_invalid_request():
    response = handle_message(
        json.dumps({"jsonrpc": "1.0", "id": "req-4", "method": "health", "params": {}})
    )
    assert response["error"]["code"] == -32600


def test_shutdown_stops_the_loop():
    stdin = io.StringIO('{"jsonrpc":"2.0","id":"req-5","method":"shutdown","params":{}}\n')
    stdout = io.StringIO()
    assert run(stdin=stdin, stdout=stdout) == 0
    assert stdout.getvalue() == ""


def test_worker_runs_as_subprocess_and_only_speaks_protocol_on_stdout():
    script = ROOT / "python" / "protocol_fixture" / "worker.py"
    process = subprocess.run(
        [sys.executable, str(script)],
        input=(
            '{"jsonrpc":"2.0","id":"req-6","method":"handshake","params":{"protocol_version":1}}\n'
            '{"jsonrpc":"2.0","id":"req-7","method":"shutdown","params":{}}\n'
        ),
        capture_output=True,
        text=True,
        timeout=30,
    )
    assert process.returncode == 0
    lines = [line for line in process.stdout.splitlines() if line.strip()]
    assert len(lines) == 1
    payload = json.loads(lines[0])
    assert payload["result"]["protocol_version"] == 1


def test_generated_protocol_version_artifact_matches_worker():
    artifact = ROOT / "schemas" / "protocol-version.json"
    assert artifact.exists(), "schemas/protocol-version.json must be generated"
    payload = json.loads(artifact.read_text(encoding="utf-8"))
    assert payload["protocol_version"] == PROTOCOL_VERSION
    assert payload["schema_version"] == 1
