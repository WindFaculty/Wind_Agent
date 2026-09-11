"""SP-05 IPC fixture worker.

Giao thức: JSON-RPC 2.0, mỗi message một dòng JSON trên stdin/stdout.
stdout CHỈ chứa protocol; log đi stderr (trừ khi bật --noisy-stdout để test lỗi).
Không có quyền: không nhận credential, không nhận DB path, không tự gọi provider.
"""

import argparse
import json
import os
import sys
import time

PROTOCOL_VERSION = 1
MAX_MESSAGE_BYTES = 1024 * 1024


def send(message):
    line = json.dumps(message, separators=(",", ":"))
    sys.stdout.write(line + "\n")
    sys.stdout.flush()


def log(text):
    sys.stderr.write("[worker] " + text + "\n")
    sys.stderr.flush()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--mode", default="normal")
    parser.add_argument("--fail-version", type=int, default=PROTOCOL_VERSION)
    parser.add_argument("--request-model", action="store_true")
    parser.add_argument("--hang-on", default="")
    parser.add_argument("--crash-on", default="")
    parser.add_argument("--big-on", default="")
    args = parser.parse_args()

    log("start pid=%d mode=%s" % (os.getpid(), args.mode))

    if args.request_model:
        send(
            {
                "jsonrpc": "2.0",
                "id": "worker-1",
                "method": "model.request",
                "params": {"purpose": "classify_task", "budget_tokens": 128},
            }
        )

    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        if len(line.encode("utf-8")) > MAX_MESSAGE_BYTES:
            import re

            match = re.search(r'"id"\s*:\s*"?([\w.-]+)"?', line[:512])
            request_id = match.group(1) if match else None
            send(
                {
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "error": {"code": -32002, "message": "IPC_MESSAGE_TOO_LARGE"},
                }
            )
            continue
        try:
            request = json.loads(line)
        except json.JSONDecodeError:
            log("bad json: %s" % line[:80])
            continue

        method = request.get("method")
        request_id = request.get("id")

        if args.mode == "noisy-stdout":
            print("this is a log line, not JSON")

        if method == "handshake":
            send(
                {
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {
                        "protocol_version": args.fail_version,
                        "worker": "sp05-fixture",
                        "pid": os.getpid(),
                    },
                }
            )
        elif method == "echo":
            send({"jsonrpc": "2.0", "id": request_id, "result": request.get("params", {})})
        elif method == "env":
            send(
                {
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {
                        "env_keys": sorted(os.environ.keys()),
                        "openrouter_key_present": "OPENROUTER_API_KEY" in os.environ,
                        "cwd": os.getcwd(),
                    },
                }
            )
        elif method == "probe":
            path = request.get("params", {}).get("path", "")
            send(
                {
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {
                        "path": path,
                        "exists": os.path.exists(path),
                        "readable": os.access(path, os.R_OK) if os.path.exists(path) else False,
                    },
                }
            )
        elif method == "sleep":
            if request_id == args.hang_on:
                time.sleep(3600)
            time.sleep(float(request.get("params", {}).get("seconds", 1)))
            send({"jsonrpc": "2.0", "id": request_id, "result": {"slept": True}})
        elif method == "big":
            if request_id == args.big_on:
                send(
                    {
                        "jsonrpc": "2.0",
                        "id": request_id,
                        "result": {"blob": "x" * (MAX_MESSAGE_BYTES + 1024)},
                    }
                )
            else:
                send({"jsonrpc": "2.0", "id": request_id, "result": {"blob": "small"}})
        elif method == "crash":
            if request_id == args.crash_on:
                os._exit(42)
            send({"jsonrpc": "2.0", "id": request_id, "result": {"crashed": False}})
        elif method == "model.request":
            send(
                {
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {"served_by": "rust-mock", "provider_key_used": False},
                }
            )
        else:
            send(
                {
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "error": {"code": -32601, "message": "METHOD_NOT_FOUND"},
                }
            )


if __name__ == "__main__":
    main()
