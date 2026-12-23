"""Loopback bridge from the benchmark proxy to the OpenAI-compatible endpoint of a model.

It names the model, caps the calls of one task and adds up what they cost. For Gemini it keeps to the
free per-minute limits, gives tool calls the `index` Gemini leaves out, and returns the thought
signature Gemini 3 requires with every tool call it made (the host's OpenAI-chat history has no field
for it). For OpenCode Go it says who is calling, as its terms ask, and keeps one session per task.
Prompts and answers pass through unchanged.
"""
from __future__ import annotations

import http.client
import json
import threading
import time
import urllib.parse
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

GEMINI = "https://generativelanguage.googleapis.com/v1beta/openai"
OPENCODE_GO = "https://opencode.ai/inference/go/openai/v1"
RPM = 15
TPM = 250_000
MAX_CALLS = 45  # of one task: an agent that repeats itself must not spend the day's quota
SHARE = 0.85  # of the per-minute limits, because the provider's minute is not ours
# What `agent.classify` and `cg.py` read as "no quota left".
DAY_LIMIT = "free-models-per-day (or plan limit)"


class Pacer:
    """Spaces calls by their size. No wait comes near the host's 60 s limit for a first byte."""

    def __init__(self, rpm: int = RPM, tpm: int = TPM, clock=time.monotonic, sleep=time.sleep):
        self.gap, self.tpm, self.clock, self.sleep = 60 / (rpm * SHARE), tpm * SHARE, clock, sleep
        self.free_at = 0.0
        self.lock = threading.Lock()

    def wait(self) -> None:
        with self.lock:
            if (pause := self.free_at - self.clock()) > 0:
                self.sleep(pause)
            self.free_at = self.clock() + self.gap

    def used(self, tokens: int) -> None:
        with self.lock:
            self.free_at = max(self.free_at, self.clock() + min(40.0, 60 * tokens / self.tpm))


class Bridge:
    def __init__(self, model: str, pacer: Pacer | None, upstream: str = GEMINI):
        self.model, self.pacer, self.upstream = model, pacer, urllib.parse.urlsplit(upstream)
        self.go = upstream == OPENCODE_GO
        self.session = f"wa-bench-{uuid.uuid4().hex}"
        self.cost = 0.0  # USD at list price, as the provider reports it
        self.signatures: dict[str, dict] = {}
        self.answered = 0

    def __enter__(self):
        bridge = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):  # never log requests or headers
                pass

            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers.get("Content-Length") or 0)))
                bridge.forward(self, body)

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"
        return self

    def __exit__(self, *_):
        self.server.shutdown()
        self.server.server_close()

    def outgoing(self, request: dict) -> dict:
        for message in request.get("messages") or []:
            if self.go and "reasoning" in message:
                message["reasoning_content"] = message.pop("reasoning")
            for call in message.get("tool_calls") or []:
                if extra := self.signatures.get(call.get("id")):
                    call["extra_content"] = extra
        return {**request, "model": self.model}

    def incoming(self, line: bytes, seen: list) -> bytes:
        """One stream line; `seen` lists the tool calls of this answer."""
        if not line.startswith(b"data: {"):
            return line
        chunk = json.loads(line[6:])
        for choice in chunk.get("choices") or []:
            for call in (choice.get("delta") or {}).get("tool_calls") or []:
                if call.get("id") and call["id"] not in seen:
                    seen.append(call["id"])
                if extra := call.pop("extra_content", None):
                    self.signatures[seen[-1]] = extra
                call.setdefault("index", max(0, len(seen) - 1))
        if usage := chunk.get("usage"):
            self.cost += (usage.get("opencode") or {}).get("list_cost") or 0
            if self.pacer:
                self.pacer.used(usage.get("prompt_tokens") or 0)
        return b"data: " + json.dumps(chunk).encode() + b"\n"

    def forward(self, handler, request: dict) -> None:
        if self.answered >= MAX_CALLS:  # ends the turn with a reply that is graded as no answer
            handler.send_response(200)
            handler.send_header("Content-Type", "text/event-stream")
            handler.send_header("Connection", "close")
            handler.end_headers()
            reply = {"choices": [{"index": 0, "delta": {"content": "Call limit reached."}, "finish_reason": "stop"}]}
            handler.wfile.write(f"data: {json.dumps(reply)}\n\ndata: [DONE]\n\n".encode())
            return
        if self.pacer:
            self.pacer.wait()
        cls = http.client.HTTPSConnection if self.upstream.scheme == "https" else http.client.HTTPConnection
        conn = cls(self.upstream.netloc, timeout=300)
        try:
            headers = {"Authorization": handler.headers["Authorization"], "Content-Type": "application/json"}
            if self.go:
                headers |= {"User-Agent": "windagent-bench/1.0", "x-opencode-session": self.session}
            conn.request("POST", self.upstream.path + "/chat/completions", body=json.dumps(self.outgoing(request)),
                         headers=headers)
            response = conn.getresponse()
            if response.status != 200:
                text = response.read().decode("utf-8", "replace")
                message = DAY_LIMIT if response.status == 429 and ("PerDay" in text or "UsageLimit" in text) else " ".join(text.split())[:250]
                payload = json.dumps({"error": {"code": response.status, "message": message}}).encode()
                handler.send_response(response.status)
                handler.send_header("Content-Type", "application/json")
                handler.send_header("Content-Length", str(len(payload)))
                if response.status == 429 and message != DAY_LIMIT:
                    handler.send_header("Retry-After", "30")
                handler.end_headers()
                handler.wfile.write(payload)
                return
            self.answered += 1
            handler.send_response(200)
            handler.send_header("Content-Type", "text/event-stream")
            handler.send_header("Connection", "close")
            handler.end_headers()
            seen: list = []
            while line := response.readline():
                handler.wfile.write(self.incoming(line, seen))
                handler.wfile.flush()
        except ConnectionError:  # the host gave up waiting and asks again
            pass
        finally:
            conn.close()
