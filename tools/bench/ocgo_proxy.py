"""Loopback proxy for OpenCode Go chat completions (benchmark only).

OpenCode Go expects coding-agent traffic to identify itself with its own user agent and a stable
`x-opencode-session` per conversation (https://opencode.ai/docs/console/go/). WindAgent's custom
providers cannot add headers, so both harnesses talk to this proxy, which adds the key (read from
Windows Credential Manager `WindAgentV2.Dev/opencode-go`), the user agent, and a session id derived
from the conversation's first user message (stable for the whole task, different per task).

Usage: python -I ocgo_proxy.py [--port 8765]
Then use the model `ocgo/<model>` with SWE_OCGO_BASE=http://127.0.0.1:<port>/v1.
"""

import argparse
import ctypes
import ctypes.wintypes as w
import hashlib
import http.client
import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

UPSTREAM_HOST = "opencode.ai"
UPSTREAM_PREFIX = "/inference/go/openai"
USER_AGENT = "windagent-bench/1.0"


def read_key(target: str) -> str:
    class CRED(ctypes.Structure):
        _fields_ = [("Flags", w.DWORD), ("Type", w.DWORD), ("TargetName", w.LPWSTR), ("Comment", w.LPWSTR),
                    ("LastWritten", w.FILETIME), ("CredentialBlobSize", w.DWORD),
                    ("CredentialBlob", ctypes.POINTER(ctypes.c_ubyte)), ("Persist", w.DWORD),
                    ("AttributeCount", w.DWORD), ("Attributes", ctypes.c_void_p), ("TargetAlias", w.LPWSTR),
                    ("UserName", w.LPWSTR)]
    p = ctypes.POINTER(CRED)()
    if not ctypes.windll.advapi32.CredReadW(target, 1, 0, ctypes.byref(p)):
        raise SystemExit(f"no credential {target}")
    blob = bytes(p.contents.CredentialBlob[: p.contents.CredentialBlobSize])
    ctypes.windll.advapi32.CredFree(p)
    return (blob.decode("utf-16-le") if b"\x00" in blob else blob.decode()).strip()


def session_id(body: bytes) -> str:
    try:
        messages = json.loads(body).get("messages") or []
    except ValueError:
        messages = []
    first = next((m for m in messages if m.get("role") == "user"), None)
    seed = json.dumps(first.get("content") if first else "", sort_keys=True)
    return "wa-bench-" + hashlib.sha256(seed.encode()).hexdigest()[:32]


class Handler(BaseHTTPRequestHandler):
    key = ""

    def log_message(self, fmt, *args):  # keep the console quiet; never log headers
        pass

    def _forward(self, method: str) -> None:
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length) if length else b""
        path = UPSTREAM_PREFIX + self.path
        headers = {"Authorization": "Bearer " + self.key, "User-Agent": USER_AGENT,
                   "Content-Type": self.headers.get("Content-Type", "application/json"),
                   "Accept": self.headers.get("Accept", "*/*")}
        if method == "POST":
            headers["x-opencode-session"] = session_id(body)
        conn = http.client.HTTPSConnection(UPSTREAM_HOST, timeout=900)
        try:
            conn.request(method, path, body=body or None, headers=headers)
            resp = conn.getresponse()
            self.send_response(resp.status)
            for name in ("Content-Type", "Retry-After"):
                if resp.getheader(name):
                    self.send_header(name, resp.getheader(name))
            self.send_header("Connection", "close")
            self.end_headers()
            while True:
                chunk = resp.read1(65536)
                if not chunk:
                    break
                self.wfile.write(chunk)
                self.wfile.flush()
        except (OSError, http.client.HTTPException) as err:
            try:
                self.send_response(502)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(json.dumps({"error": {"message": f"proxy: {err}"}}).encode())
            except OSError:
                pass
        finally:
            conn.close()

    def do_POST(self):  # noqa: N802
        self._forward("POST")

    def do_GET(self):  # noqa: N802
        self._forward("GET")


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=8765)
    a = ap.parse_args()
    Handler.key = read_key("WindAgentV2.Dev/opencode-go")
    server = ThreadingHTTPServer(("127.0.0.1", a.port), Handler)
    print(f"ocgo proxy on http://127.0.0.1:{a.port}/v1", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        sys.exit(0)


if __name__ == "__main__":
    main()
