"""Deterministic loopback OpenAI-chat mock provider for PH23 scenarios.

Serves `/v1/chat/completions` (streaming SSE) and `/v1/models` on
127.0.0.1 only. Three scenarios:

  e14  coordinator plans a 3-task DAG, starts internal mock workers and
       reports completion; workers answer `orch_done`.
  e15  coordinator plans one task and opens a decision gate; after the gate
       is resolved (via RPC/driver) it starts the worker on the next prompt.
  e18  a normal session answers one consolidated review-notes prompt; the
       driver checks the provider saw exactly one user message.

No real network or model is used: all HTTP calls stay on loopback.
"""
from __future__ import annotations

import argparse
import json
import os
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))
from redact import redact_value  # noqa: E402

SCENARIOS = ("e14", "e15", "e18")
MODEL_ID = "e23-mock"


def _text_content(message: dict[str, Any]) -> str:
    content = message.get("content")
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        parts = []
        for part in content:
            if isinstance(part, dict) and isinstance(part.get("text"), str):
                parts.append(part["text"])
            elif isinstance(part, str):
                parts.append(part)
        return "\n".join(parts)
    return ""


def _has_tool_call(messages: list[dict[str, Any]], name: str) -> bool:
    for message in messages:
        for call in message.get("tool_calls") or []:
            if call.get("function", {}).get("name") == name:
                return True
    return False


def _tool_call_names(messages: list[dict[str, Any]]) -> dict[str, str]:
    names: dict[str, str] = {}
    for message in messages:
        for call in message.get("tool_calls") or []:
            call_id = call.get("id")
            name = call.get("function", {}).get("name")
            if call_id and name:
                names[call_id] = name
    return names


def _trailing_tool_results(messages: list[dict[str, Any]]) -> list[tuple[str, str]]:
    names = _tool_call_names(messages)
    results: list[tuple[str, str]] = []
    for message in reversed(messages):
        if message.get("role") != "tool":
            break
        results.append((names.get(message.get("tool_call_id"), "?"), _text_content(message)))
    results.reverse()
    return results


def _parse_tool_json(content: str) -> Any:
    text = content.strip()
    if not text:
        return None
    try:
        return json.loads(text)
    except json.JSONDecodeError:
        pass
    start = text.find("{")
    end = text.rfind("}")
    if start != -1 and end > start:
        try:
            return json.loads(text[start : end + 1])
        except json.JSONDecodeError:
            return None
    return None


class ScenarioEngine:
    """Pure decision logic (testable without HTTP)."""

    def __init__(self, scenario: str, model_id: str = MODEL_ID) -> None:
        if scenario not in SCENARIOS:
            raise ValueError(f"unknown scenario {scenario!r}; expected one of {SCENARIOS}")
        self.scenario = scenario
        self.model_id = model_id

    def decision(self, messages: list[dict[str, Any]]) -> tuple[str, Any]:
        for message in messages:
            if message.get("role") in ("system", "user") and "You are a dispatched worker." in _text_content(message):
                return self._worker_decision(messages)
        if self.scenario == "e18":
            return ("text", "Đã nhận 3 ghi chú review cùng lúc.")
        return self._coordinator_decision(messages)

    def _worker_decision(self, messages: list[dict[str, Any]]) -> tuple[str, Any]:
        if _has_tool_call(messages, "orch_done"):
            return ("text", "Đã báo xong.")
        return (
            "tools",
            [
                (
                    "orch_done",
                    {
                        "outcome": "succeeded",
                        "summary": "Đã hoàn thành task thử nghiệm. Không còn gì cần làm.",
                        "files_modified": [],
                    },
                )
            ],
        )

    def _plan_for_scenario(self) -> dict[str, Any]:
        if self.scenario == "e14":
            return {
                "objective": "Kịch bản E14: DAG 3 task thử nghiệm",
                "tasks": [
                    {
                        "key": "a",
                        "title": "Task A",
                        "spec": "Task A: mô tả ngắn cho worker nội bộ.",
                        "deps": [],
                    },
                    {
                        "key": "b",
                        "title": "Task B",
                        "spec": "Task B: phụ thuộc Task A.",
                        "deps": ["a"],
                    },
                    {
                        "key": "c",
                        "title": "Task C",
                        "spec": "Task C: phụ thuộc Task A.",
                        "deps": ["a"],
                    },
                ],
            }
        return {
            "objective": "Kịch bản E15: gate trong hộp Cần bạn",
            "tasks": [
                {
                    "key": "gate",
                    "title": "Task có gate",
                    "spec": "Task thử nghiệm cho decision gate.",
                    "deps": [],
                }
            ],
        }

    def _coordinator_decision(self, messages: list[dict[str, Any]]) -> tuple[str, Any]:
        trailing = _trailing_tool_results(messages)
        if trailing:
            names = [name for name, _ in trailing]
            if "orch_plan" in names:
                if self.scenario == "e15":
                    plan_result = next(
                        (_parse_tool_json(content) for name, content in reversed(trailing) if name == "orch_plan"),
                        None,
                    )
                    tasks = (plan_result or {}).get("tasks") or []
                    if tasks and isinstance(tasks[0], dict) and tasks[0].get("id"):
                        return (
                            "tools",
                            [
                                (
                                    "orch_gate",
                                    {
                                        "action": "open",
                                        "task_id": tasks[0]["id"],
                                        "question": "Chọn đáp án cho gate thử nghiệm?",
                                        "options": ["A", "B"],
                                    },
                                )
                            ],
                        )
                    return ("text", "Không đọc được task id từ orch_plan.")
                return ("tools", [("orch_status", {})])
            if "orch_gate" in names:
                return ("text", "Đã mở gate, chờ người giải.")
            if "orch_status" in names:
                status = None
                for name, content in reversed(trailing):
                    if name == "orch_status":
                        status = _parse_tool_json(content)
                        break
                ready = list((status or {}).get("ready_tasks") or [])
                tasks = list((status or {}).get("tasks") or [])
                if ready:
                    return (
                        "tools",
                        [
                            (
                                "orch_start",
                                {"task_id": task_id, "agent": "internal", "isolation": "shared"},
                            )
                            for task_id in ready
                        ],
                    )
                if tasks and all(task.get("state") == "completed" for task in tasks if isinstance(task, dict)):
                    label = "E14" if self.scenario == "e14" else "E15"
                    return ("text", f"Đã hoàn thành kịch bản {label}.")
                return ("text", "Đang chờ worker hoàn thành.")
            if "orch_start" in names:
                return ("text", "Đã giao việc, chờ worker báo xong.")
            if "orch_reply" in names:
                return ("text", "Đã trả lời worker.")
            return ("text", "ok")
        # New user prompt or wake mail: if the run was planned, refresh status.
        if _has_tool_call(messages, "orch_plan"):
            return ("tools", [("orch_status", {})])
        return ("tools", [("orch_plan", self._plan_for_scenario())])


def _text_events(text: str) -> list[dict[str, Any]]:
    return [
        {"id": "e23-mock-text", "model": MODEL_ID, "choices": [{"delta": {"content": text}}]},
        {"id": "e23-mock-text", "choices": [{"delta": {}, "finish_reason": "stop"}]},
        {
            "id": "e23-mock-text",
            "choices": [],
            "usage": {"prompt_tokens": 3, "completion_tokens": 5, "total_tokens": 8},
        },
    ]


def _tool_events(calls: list[tuple[str, dict[str, Any]]]) -> list[dict[str, Any]]:
    tool_calls = [
        {
            "index": index,
            "id": f"call-{index}",
            "type": "function",
            "function": {"name": name, "arguments": json.dumps(args, ensure_ascii=False)},
        }
        for index, (name, args) in enumerate(calls)
    ]
    return [
        {
            "id": "e23-mock-tools",
            "model": MODEL_ID,
            "choices": [{"delta": {"tool_calls": tool_calls}}],
        },
        {"id": "e23-mock-tools", "choices": [{"delta": {}, "finish_reason": "tool_calls"}]},
    ]


def sse_body(events: list[dict[str, Any]]) -> bytes:
    chunks = []
    for event in events:
        chunks.append("data: " + json.dumps(event, ensure_ascii=False) + "\n\n")
    chunks.append("data: [DONE]\n\n")
    return "".join(chunks).encode("utf-8")


class ScenarioMockProvider:
    """Runs the loopback HTTP server in a background thread."""

    def __init__(self, scenario: str, port: int = 0, model_id: str = MODEL_ID) -> None:
        self.scenario = scenario
        self.model_id = model_id
        self.engine = ScenarioEngine(scenario, model_id)
        self._lock = threading.Lock()
        self.requests: list[dict[str, Any]] = []
        self.decisions: list[tuple[str, Any]] = []
        self._server = ThreadingHTTPServer(("127.0.0.1", port), self._handler_class())
        self.port = int(self._server.server_address[1])
        self._thread = threading.Thread(target=self._server.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self.port}/v1"

    @property
    def host(self) -> str:
        return "127.0.0.1"

    def start(self) -> "ScenarioMockProvider":
        self._thread.start()
        return self

    def close(self) -> None:
        try:
            self._server.shutdown()
        finally:
            self._server.server_close()
        self._thread.join(timeout=2)

    def snapshot_requests(self) -> list[dict[str, Any]]:
        with self._lock:
            return json.loads(json.dumps(self.requests))

    def has_decision_text(self, needle: str) -> bool:
        with self._lock:
            return any(kind == "text" and needle in str(value) for kind, value in self.decisions)

    def tool_call_count(self, name: str) -> int:
        count = 0
        with self._lock:
            for kind, value in self.decisions:
                if kind == "tools":
                    count += sum(1 for call_name, _ in value if call_name == name)
        return count

    def _record_request(self, body: dict[str, Any]) -> tuple[str, Any]:
        decision = self.engine.decision(list(body.get("messages") or []))
        with self._lock:
            self.requests.append(body)
            self.decisions.append(decision)
        return decision

    def _handler_class(self) -> type[BaseHTTPRequestHandler]:
        provider = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, format: str, *args: Any) -> None:  # noqa: A003
                return

            def _send_json(self, payload: dict[str, Any], status: int = 200) -> None:
                raw = json.dumps(payload, ensure_ascii=False).encode("utf-8")
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(raw)

            def do_GET(self) -> None:  # noqa: N802
                if self.path.rstrip("/") in ("/v1/models", "/models"):
                    self._send_json(
                        {
                            "object": "list",
                            "data": [{"id": provider.model_id, "object": "model", "owned_by": "e23"}],
                        }
                    )
                    return
                self._send_json({"error": {"message": "not found"}}, status=404)

            def do_POST(self) -> None:  # noqa: N802
                if self.path.rstrip("/") not in ("/v1/chat/completions", "/chat/completions"):
                    self._send_json({"error": {"message": "not found"}}, status=404)
                    return
                length = int(self.headers.get("Content-Length") or "0")
                raw = self.rfile.read(length) if length > 0 else b""
                try:
                    body = json.loads(raw.decode("utf-8"))
                except (UnicodeDecodeError, json.JSONDecodeError):
                    self._send_json({"error": {"message": "bad json"}}, status=400)
                    return
                try:
                    kind, value = provider._record_request(body)
                except Exception as error:  # noqa: BLE001
                    self._send_json({"error": {"message": str(error)}}, status=500)
                    return
                events = _text_events(value) if kind == "text" else _tool_events(value)
                payload = sse_body(events)
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Cache-Control", "no-cache")
                self.send_header("Content-Length", str(len(payload)))
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(payload)
                self.wfile.flush()

        return Handler


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scenario", choices=SCENARIOS, required=True)
    parser.add_argument("--port", type=int, default=17871)
    parser.add_argument("--model-id", default=MODEL_ID)
    parser.add_argument("--port-file", help="write the bound port to this file")
    parser.add_argument("--log-file", help="append redacted requests/decisions JSONL")
    args = parser.parse_args(argv)
    provider = ScenarioMockProvider(args.scenario, args.port, args.model_id).start()
    try:
        if args.port_file:
            Path(args.port_file).write_text(str(provider.port), encoding="utf-8")
        print(
            json.dumps(
                {
                    "scenario": args.scenario,
                    "port": provider.port,
                    "url": provider.base_url,
                    "model_id": provider.model_id,
                },
                ensure_ascii=False,
            ),
            flush=True,
        )
        log_path = Path(args.log_file) if args.log_file else None
        while True:
            time.sleep(0.2)
            if log_path is not None:
                with provider._lock:  # noqa: SLF001
                    requests = list(provider.requests)
                    decisions = list(provider.decisions)
                if requests or decisions:
                    with log_path.open("a", encoding="utf-8") as handle:
                        line = redact_value({"requests": requests, "decisions": decisions})
                        handle.write(json.dumps(line, ensure_ascii=False) + "\n")
                    with provider._lock:  # noqa: SLF001
                        provider.requests.clear()
                        provider.decisions.clear()
    except KeyboardInterrupt:
        return 0
    finally:
        provider.close()


if __name__ == "__main__":
    raise SystemExit(main())
