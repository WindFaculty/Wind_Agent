"""Probe OpenRouter raw stream/message shapes for the benchmark model.

Reads OPENROUTER_API_KEY from the environment; never writes it to disk.
Writes raw SSE lines (no credentials) to artifacts/g04-stabilization/probes/.
"""

import json
import os
import pathlib
import sys
import urllib.request
import urllib.error

OUT = pathlib.Path(__file__).resolve().parent
MODEL = os.environ.get("PROBE_MODEL", "z-ai/glm-5.3-flash")
KEY = os.environ.get("OPENROUTER_API_KEY", "")
if not KEY:
    raise SystemExit("OPENROUTER_API_KEY missing")

TOOLS = [
    {
        "type": "function",
        "function": {
            "name": "read_file",
            "description": "Read a file from the workspace",
            "parameters": {
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"],
                "additionalProperties": False,
            },
        },
    }
]


def post(payload, stream):
    req = urllib.request.Request(
        "https://openrouter.ai/api/v1/chat/completions",
        data=json.dumps(payload).encode(),
        headers={
            "Authorization": "Bearer " + KEY,
            "Content-Type": "application/json",
            "User-Agent": "WindAgent-g04-stabilization-probe/1.0",
        },
    )
    try:
        response = urllib.request.urlopen(req, timeout=180)
    except urllib.error.HTTPError as exc:
        return exc.code, exc.read(4000).decode(errors="replace")
    if stream:
        lines = []
        for raw in response:
            lines.append(raw.decode("utf-8", errors="replace").rstrip("\r\n"))
        return response.status, "\n".join(lines)
    return response.status, response.read().decode(errors="replace")


def main():
    only = sys.argv[1] if len(sys.argv) > 1 else None

    cases = []
    cases.append(
        (
            "stream_reasoning",
            True,
            {
                "model": MODEL,
                "stream": True,
                "stream_options": {"include_usage": True},
                "messages": [
                    {
                        "role": "user",
                        "content": "Think step by step. What is 17*23? Reply with the number only.",
                    }
                ],
                "max_tokens": 2048,
            },
        )
    )
    cases.append(
        (
            "stream_tool",
            True,
            {
                "model": MODEL,
                "stream": True,
                "stream_options": {"include_usage": True},
                "messages": [
                    {
                        "role": "user",
                        "content": "Read the file src/main.rs using the read_file tool.",
                    }
                ],
                "tools": TOOLS,
                "tool_choice": "auto",
                "max_tokens": 2048,
            },
        )
    )
    cases.append(
        (
            "nonstream_tool",
            False,
            {
                "model": MODEL,
                "stream": False,
                "messages": [
                    {
                        "role": "user",
                        "content": "Read the file src/main.rs using the read_file tool.",
                    }
                ],
                "tools": TOOLS,
                "tool_choice": "auto",
                "max_tokens": 2048,
            },
        )
    )

    summary = {"model": MODEL, "cases": {}}
    for name, stream, payload in cases:
        if only and name != only:
            continue
        status, body = post(payload, stream)
        path = OUT / (name + (".sse" if stream else ".json"))
        path.write_text(body, encoding="utf-8")
        info = {"status": status, "path": str(path), "bytes": len(body)}
        if stream:
            delta_keys = set()
            choice_keys = set()
            top_keys = set()
            events = 0
            for line in body.splitlines():
                if not line.startswith("data:"):
                    continue
                data = line[5:].strip()
                if data == "[DONE]":
                    continue
                try:
                    value = json.loads(data)
                except json.JSONDecodeError:
                    continue
                events += 1
                top_keys.update(value.keys())
                for choice in value.get("choices", []) or []:
                    choice_keys.update(choice.keys())
                    delta = choice.get("delta") or {}
                    delta_keys.update(delta.keys())
            info.update(
                {
                    "sse_data_events": events,
                    "top_keys": sorted(top_keys),
                    "choice_keys": sorted(choice_keys),
                    "delta_keys": sorted(delta_keys),
                }
            )
        else:
            try:
                value = json.loads(body)
                message = (value.get("choices") or [{}])[0].get("message", {})
                info.update(
                    {
                        "message_keys": sorted(message.keys()),
                        "usage": value.get("usage"),
                        "finish_reason": (value.get("choices") or [{}])[0].get(
                            "finish_reason"
                        ),
                    }
                )
            except (json.JSONDecodeError, IndexError, AttributeError):
                info["parse_error"] = True
        summary["cases"][name] = info
        print(json.dumps({name: info}, ensure_ascii=True, indent=2), flush=True)

    (OUT / "shapes.json").write_text(
        json.dumps(summary, indent=2, ensure_ascii=True), encoding="utf-8"
    )


if __name__ == "__main__":
    main()
