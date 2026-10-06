"""Probe the requested KiraAI model without exposing its credential."""
import datetime as dt
import argparse
import json
import os
from pathlib import Path
import urllib.error
import urllib.request

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--tools", action="store_true", help="Synthetic tool-call check; no repository content")
parser.add_argument("--stream", action="store_true", help="Inspect synthetic SSE framing")
args = parser.parse_args()
token = os.environ.get("KIRAAI_API_KEY")
if not token:
    raise SystemExit("KIRAAI_API_KEY unavailable; no request made")
payload = {"model": "mimo-v2.6-flash-sale", "max_tokens": 32,
           "messages": [{"role": "user", "content": "Reply WORKER_OK"}]}
if args.tools:
    payload.update(max_tokens=128, messages=[{"role": "user", "content": "Call echo with text WORKER_OK."}],
        tools=[{"type": "function", "function": {"name": "echo", "description": "Echo a synthetic string",
            "parameters": {"type": "object", "properties": {"text": {"type": "string"}},
                           "required": ["text"], "additionalProperties": False}}}],
        tool_choice={"type": "function", "function": {"name": "echo"}})
if args.stream:
    payload["stream"] = True
request = urllib.request.Request("https://kiraai.vn/api/v1/chat/completions",
    data=json.dumps(payload).encode(), headers={"Authorization": "Bearer " + token,
                                              "Content-Type": "application/json"})
try:
    with urllib.request.urlopen(request, timeout=60) as response:
        status, body = response.status, response.read().decode()
except urllib.error.HTTPError as error:
    status, body = error.code, error.read().decode()
except Exception as error:
    status, body = None, str(error)
record = {"model": payload["model"], "provider": "kira", "http_status": status,
          "checked_at_utc": dt.datetime.now(dt.timezone.utc).isoformat(),
          "body": body.replace(token, "[REDACTED]")}
path = Path("evidence/v2_execution/provider-p1-kira-stream.json" if args.stream else
            "evidence/v2_execution/provider-p1-kira-tools.json" if args.tools else
            "evidence/v2_execution/provider-p1-kira-resume.json")
path.parent.mkdir(parents=True, exist_ok=True)
path.write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")
print(json.dumps(record, indent=2))
raise SystemExit(0 if status == 200 else 3)
