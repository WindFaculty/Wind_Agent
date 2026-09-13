"""Minimal logging proxy: receives OpenAI-compatible requests, forwards to
OpenRouter, logs request bodies (minus Authorization) to a file."""

import http.server
import json
import os
import pathlib
import sys
import urllib.request

LOG = pathlib.Path(os.environ.get("PROXY_LOG", "proxy-requests.jsonl"))
UPSTREAM = "https://openrouter.ai/api/v1/chat/completions"


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def _read_body(self):
        if self.headers.get("Transfer-Encoding", "").lower() == "chunked":
            chunks = []
            while True:
                size_line = self.rfile.readline().strip()
                size = int(size_line.split(b";")[0], 16)
                if size == 0:
                    self.rfile.readline()
                    break
                chunks.append(self.rfile.read(size))
                self.rfile.readline()
            return b"".join(chunks)
        length = int(self.headers.get("Content-Length", 0))
        return self.rfile.read(length)

    def do_POST(self):
        body = self._read_body()
        try:
            parsed = json.loads(body)
        except json.JSONDecodeError:
            parsed = {"_raw_bytes": len(body)}
        with LOG.open("a", encoding="utf-8") as handle:
            handle.write(
                json.dumps(
                    {
                        "path": self.path,
                        "headers": {
                            key: value
                            for key, value in self.headers.items()
                            if key.lower() not in ("authorization", "x-api-key")
                        },
                        "body": parsed,
                    },
                    ensure_ascii=True,
                )
                + "\n"
            )
        request = urllib.request.Request(
            UPSTREAM,
            data=body,
            headers={
                "Authorization": self.headers.get("Authorization", ""),
                "Content-Type": "application/json",
                "User-Agent": "windagent-proxy/1.0",
            },
            method="POST",
        )
        try:
            with urllib.request.urlopen(request, timeout=600) as response:
                self.send_response(response.status)
                for key, value in response.headers.items():
                    if key.lower() in ("transfer-encoding", "content-length", "connection"):
                        continue
                    self.send_header(key, value)
                self.send_header("Transfer-Encoding", "chunked")
                self.end_headers()
                while True:
                    chunk = response.read(1)
                    if not chunk:
                        break
                    self.wfile.write(
                        ("%x\r\n" % len(chunk)).encode() + chunk + b"\r\n"
                    )
                    self.wfile.flush()
                self.wfile.write(b"0\r\n\r\n")
                self.wfile.flush()
        except Exception as error:  # pragma: no cover - diagnostic proxy
            payload = json.dumps({"error": str(error)}).encode()
            self.send_response(502)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)


def main():
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 8899
    server = http.server.ThreadingHTTPServer(("127.0.0.1", port), Handler)
    print("proxy listening on %d -> %s" % (port, UPSTREAM), flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
