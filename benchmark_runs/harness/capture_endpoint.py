"""Local capture endpoint: records the exact request body Wind puts on the wire.

The 400 error is `invalid message provided at index 1: must have non-empty
content or tool calls`, but the persisted transcript (turn_messages) contains
no message that could serialise empty. So the request that fails is not
reconstructible from the database - the only trustworthy copy is the body the
adapter actually built.

Pointing WIND_HARBOR_ENDPOINT at this server keeps that body on the machine:
nothing is forwarded anywhere. Call 1 is answered with a synthetic tool_call so
the agent builds real history, and call 2 - the first request carrying a tool
exchange, and the first one the provider rejected - is the payload of interest.

Every request body is written to capture/ as capture_<n>.json.
"""

import json
import os
from http.server import BaseHTTPRequestHandler, HTTPServer

OUT_DIR = os.path.join(os.path.dirname(os.path.abspath(__file__)), "capture")
PORT = 8799
MODEL = "cohere/north-mini-code:free"

# A tool the harness actually offers, so the agent's own policy accepts the
# call and appends a real ToolResult rather than refusing it.
TOOL_NAME = "repository_tree"
TOOL_ARGS = '{"depth": 1, "max_entries": 20}'


def sse(chunks):
    body = "".join(f"data: {json.dumps(c)}\n\n" for c in chunks) + "data: [DONE]\n\n"
    return body.encode()


def tool_call_response():
    return sse([
        {
            "id": "chatcmpl-capture-1",
            "object": "chat.completion.chunk",
            "created": 1,
            "model": MODEL,
            "choices": [{
                "index": 0,
                "delta": {
                    "role": "assistant",
                    "content": None,
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_capture_0001",
                        "type": "function",
                        "function": {"name": TOOL_NAME, "arguments": TOOL_ARGS},
                    }],
                },
                "finish_reason": None,
            }],
        },
        {
            "id": "chatcmpl-capture-1",
            "object": "chat.completion.chunk",
            "created": 1,
            "model": MODEL,
            "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}],
        },
    ])


class Handler(BaseHTTPRequestHandler):
    counter = 0

    def log_message(self, *args):
        pass

    def do_POST(self):
        length = int(self.headers.get("Content-Length", 0))
        raw = self.rfile.read(length)
        Handler.counter += 1
        n = Handler.counter

        try:
            body = json.loads(raw)
        except json.JSONDecodeError:
            body = {"__unparsed__": raw.decode("utf-8", "replace")}

        os.makedirs(OUT_DIR, exist_ok=True)
        path = os.path.join(OUT_DIR, f"capture_{n}.json")
        with open(path, "w", encoding="utf-8") as handle:
            json.dump(body, handle, ensure_ascii=False, indent=2)

        # Summary line only - the body is already on disk.
        messages = body.get("messages", [])
        print(
            f"[capture {n}] {self.path}  messages={len(messages)}  "
            f"tools={len(body.get('tools') or [])}  -> {os.path.basename(path)}",
            flush=True,
        )
        for i, m in enumerate(messages):
            has_calls = bool(m.get("tool_calls"))
            content = m.get("content")
            length_ = len(content) if isinstance(content, str) else ("null" if content is None else "?")
            print(
                f"           [{i}] role={m.get('role'):9s} content={length_:>6} "
                f"tool_calls={len(m.get('tool_calls') or [])}"
                + ("   <-- EMPTY, no tool_calls" if not has_calls and length_ in (0, "null") else ""),
                flush=True,
            )

        if n == 1:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            self.wfile.write(tool_call_response())
            self.wfile.flush()
            return

        # Mirror the provider's rejection so the agent takes the same recovery
        # path it took in the real run, and later requests are captured too.
        payload = json.dumps({
            "error": {
                "message": "capture endpoint: no upstream is contacted",
                "type": "invalid_request_error",
                "code": 400,
            }
        }).encode()
        self.send_response(400)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(payload)


if __name__ == "__main__":
    os.makedirs(OUT_DIR, exist_ok=True)
    print(f"capture endpoint on http://127.0.0.1:{PORT}/api/v1 -> {OUT_DIR}", flush=True)
    HTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
