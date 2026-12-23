"""Loopback OpenAI-chat endpoint for one WindAgent task.

The host talks only to this proxy, which adds the key, refuses any model but the allowed one and
records every upstream call: that count is what the daily quota is charged, and the recorded
errors tell an infrastructure failure from a model failure.
"""
from __future__ import annotations

import http.client
import json
import re
import threading
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

UPSTREAM = "https://openrouter.ai/api/v1"
READ_TIMEOUT = 900
QUOTA_EVERY = 10
QUOTA_FLOOR = 20
WORKER_MARK = "You are a dispatched worker."  # the host's preamble of a dispatched task


class Proxy:
    def __init__(self, key: str, model: str, upstream: str = UPSTREAM, quota=None, coordinator=None,
                 upstream_model: str | None = None, headers: dict | None = None):
        self.key, self.model, self.quota = key, model, quota
        self.upstream_model = upstream_model  # the same model under the upstream's own name
        self.headers = headers or {}
        self.coordinator = coordinator  # {"kind", "spec"}: script the coordinator's turns
        self.upstream = urllib.parse.urlsplit(upstream)
        self.calls: list[dict] = []
        self.lock = threading.Lock()

    def __enter__(self):
        proxy = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):  # never log requests or headers
                pass

            def do_GET(self):
                self._reply(200, b'{"data":[]}')

            def do_POST(self):
                body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
                proxy.forward(self, body)

            def _reply(self, status, payload):
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}/v1"
        return self

    def __exit__(self, *_):
        self.server.shutdown()
        self.server.server_close()

    def _refuse(self, handler, status: int, message: str) -> None:
        handler._reply(status, json.dumps({"error": {"code": status, "message": message}}).encode())

    def forward(self, handler, body: bytes) -> None:
        if not handler.path.endswith("/chat/completions"):
            return self._refuse(handler, 404, "unknown path")
        try:
            request = json.loads(body)
        except ValueError:
            return self._refuse(handler, 400, "bad request body")
        if request.get("model") != self.model:
            return self._refuse(handler, 400, "model not allowed by the benchmark")
        tools = {(t.get("function") or {}).get("name") for t in request.get("tools") or []}
        if self.coordinator and "orch_plan" in tools:  # never reaches upstream, never counted
            return _coordinate(handler, request, self.coordinator)
        with self.lock:
            index = len(self.calls)
        if self.quota and index % QUOTA_EVERY == QUOTA_EVERY - 1 and self.quota() < QUOTA_FLOOR:
            with self.lock:
                self.calls.append({"status": None, "error": "free-models-per-day (benchmark floor)",
                                   "sent": False})
            return self._refuse(handler, 429, "free-models-per-day (benchmark floor)")
        if self.upstream_model:
            body = json.dumps({**request, "model": self.upstream_model}).encode()
        call = {"status": None, "error": None, "finish_reason": None, "usage": {}, "sent": True,
                "max_tokens": request.get("max_tokens"), "temperature": request.get("temperature"),
                "worker": is_worker_request(request.get("messages") or [])}
        with self.lock:
            self.calls.append(call)
        cls = http.client.HTTPSConnection if self.upstream.scheme == "https" else http.client.HTTPConnection
        conn = cls(self.upstream.netloc, timeout=READ_TIMEOUT)
        started = False
        try:
            conn.request("POST", self.upstream.path + "/chat/completions", body=body,
                         headers={**self.headers, "Authorization": "Bearer " + self.key,
                                  "Content-Type": "application/json"})
            response = conn.getresponse()
            call["status"] = response.status
            if response.status != 200:
                payload = response.read()
                call["error"] = f"HTTP {response.status}: {payload[:300].decode('utf-8', 'replace')}".replace(
                    self.key or "\0", "***")
                handler.send_response(response.status)
                handler.send_header("Content-Type", "application/json")
                handler.send_header("Content-Length", str(len(payload)))
                if response.getheader("Retry-After"):
                    handler.send_header("Retry-After", response.getheader("Retry-After"))
                handler.end_headers()
                handler.wfile.write(payload)
                return
            handler.send_response(200)
            handler.send_header("Content-Type", response.getheader("Content-Type") or "text/event-stream")
            handler.send_header("Connection", "close")
            handler.end_headers()
            started = True
            while line := response.readline():
                _inspect(call, line)
                try:
                    handler.wfile.write(line)
                    handler.wfile.flush()
                except OSError:  # the host cancelled: not an upstream fault
                    call["error"] = call["error"] or "client_closed"
                    return
            if call["finish_reason"] in (None, "error") and not call["error"]:
                call["error"] = f"stream ended with finish_reason={call['finish_reason']}"
        except (OSError, http.client.HTTPException) as e:
            call["error"] = f"connection: {type(e).__name__}"
            if not started:
                try:
                    self._refuse(handler, 502, "upstream connection failed")
                except OSError:
                    pass
        finally:
            conn.close()


def is_worker_request(messages: list) -> bool:
    """Whether a request belongs to the dispatched worker, not to another part of the host."""
    return any(m.get("role") == "user" and WORKER_MARK in json.dumps(m.get("content")) for m in messages)


PLAN_OBJECTIVE = "benchmark task"
TASK_TITLE = "task"


def scripted_call(messages: list, coordinator: dict) -> tuple[str, dict] | None:
    """The coordinator's next tool call: plan one task, start it, then only talk."""
    called = [(c.get("function") or {}).get("name") for m in messages for c in m.get("tool_calls") or []]
    if "orch_plan" not in called:
        return "orch_plan", {"objective": PLAN_OBJECTIVE,
                             "tasks": [{"key": "t1", "title": TASK_TITLE, "spec": coordinator["spec"]}]}
    if "orch_start" in called:
        return None
    for message in messages:
        if message.get("role") == "tool" and (found := re.search(r'"tasks":\s*\[\s*\{\s*"id":\s*"([^"]+)"',
                                                               str(message.get("content")))):
            return "orch_start", {"task_id": found[1], "agent": "internal", "kind": coordinator["kind"],
                                  "isolation": coordinator["isolation"]}
    return None


def _coordinate(handler, request: dict, coordinator: dict) -> None:
    call = scripted_call(request.get("messages") or [], coordinator)
    if call:
        delta = {"role": "assistant", "tool_calls": [{"index": 0, "id": f"call_{call[0]}", "type": "function",
                                                      "function": {"name": call[0],
                                                                   "arguments": json.dumps(call[1])}}]}
    else:
        delta = {"role": "assistant", "content": "ok"}
    chunks = [{"choices": [{"index": 0, "delta": delta, "finish_reason": None}]},
              {"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls" if call else "stop"}]}]
    body = "".join(f"data: {json.dumps(c)}\n\n" for c in chunks) + "data: [DONE]\n\n"
    handler.send_response(200)
    handler.send_header("Content-Type", "text/event-stream")
    handler.send_header("Connection", "close")
    handler.end_headers()
    handler.wfile.write(body.encode())


def _inspect(call: dict, line: bytes) -> None:
    text = line.decode("utf-8", "replace").strip()
    if not text.startswith("data:") or text.endswith("[DONE]"):
        return
    try:
        chunk = json.loads(text[5:])
    except ValueError:
        return
    if chunk.get("error"):
        call["error"] = f"stream error: {str(chunk['error'])[:300]}"
    if chunk.get("usage"):
        call["usage"] = chunk["usage"]
    for choice in chunk.get("choices") or []:
        call["finish_reason"] = choice.get("finish_reason") or call["finish_reason"]


def is_infra(call: dict) -> bool:
    return bool(call.get("error")) and call["error"] != "client_closed"
