"""Isolate why a benchmark model call averages ~76 s while a bare probe took 4.4 s.

Three variables differ between the probe and a real harness call, so measure
each one instead of guessing:

  1. max_output_tokens - the harness pins 32768 (wind_agent.py:303); the first
     probe sent no max_tokens at all, so the provider applied its own default.
     A large cap can make a reasoning model allocate a much bigger scratch
     budget before it emits anything.
  2. streaming - the agent always streams. A non-streaming call forces the
     provider to buffer the whole completion, so it isolates provider-side
     generation time from time-to-first-byte.
  3. tool schema - the agent sends a tool-calling system prompt; the probe sent
     a plain user message.

Each case reports time to first byte, first reasoning delta and first visible
content, so a case that streams reasoning early but thinks for a minute is
distinguishable from a case that produces nothing at all.

The key comes from the environment only and never reaches argv.
"""

import json
import os
import sys
import time
import urllib.request

ENDPOINT = "https://kiraai.vn/api/v1/chat/completions"
MODEL = "mimo-v2.6-flash"

PAD_CHARS = 58_000  # matches probe_ttfb.py, ~14.5k tokens

PLAIN = """You are working inside a Linux container. Implement write-compressor,
a command line tool that compresses and decompresses files.

Usage:
  write-compressor c <input> <output>
  write-compressor d <input> <output>

<context>
""" + ("The quick brown fox jumps over the lazy dog. " * 1200) + """
</context>

Write the implementation now. Start by exploring the filesystem with shell
commands to see what already exists, then write the code."""

TOOLS = [
    {
        "type": "function",
        "function": {
            "name": "bash",
            "description": "Run a shell command in the container and return stdout.",
            "parameters": {
                "type": "object",
                "properties": {
                    "command": {"type": "string", "description": "the command to run"}
                },
                "required": ["command"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "read_file",
            "description": "Read a file from the container filesystem.",
            "parameters": {
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "write_file",
            "description": "Write a file in the container filesystem.",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "content": {"type": "string"},
                },
                "required": ["path", "content"],
            },
        },
    },
]

SYSTEM_WITH_TOOLS = (
    "You are a terminal agent working inside a Linux container. Use the "
    "provided tools to explore and modify the filesystem. Prefer running "
    "commands over guessing. Verify your work by running it before you "
    "finish.\n\n<context>\n"
    + ("The quick brown fox jumps over the lazy dog. " * 1200)
    + "\n</context>"
)


def timed_stream(key, messages, max_tokens, tools, label):
    body = {"model": MODEL, "stream": True, "messages": messages}
    if max_tokens is not None:
        body["max_tokens"] = max_tokens
    if tools:
        body["tools"] = tools

    request = urllib.request.Request(
        ENDPOINT,
        data=json.dumps(body).encode(),
        headers={
            "Content-Type": "application/json",
            "Authorization": f"Bearer {key}",
        },
    )
    started = time.monotonic()
    try:
        response = urllib.request.urlopen(request, timeout=600)
    except Exception as error:  # noqa: BLE001 - the failure text is the result
        print(f"[{label}] CONNECT FAILED after {time.monotonic() - started:.1f}s: {error}")
        return None

    t_head = time.monotonic()
    first_byte = first_reasoning = first_content = None
    n_reasoning = n_content = 0
    finish = None
    last = started

    for raw in response:
        now = time.monotonic()
        if first_byte is None:
            first_byte = now
        line = raw.decode("utf-8", "replace").strip()
        if not line.startswith("data:"):
            continue
        payload = line[5:].strip()
        if payload == "[DONE]":
            break
        try:
            chunk = json.loads(payload)
        except json.JSONDecodeError:
            continue
        for choice in chunk.get("choices", []):
            if choice.get("finish_reason"):
                finish = choice["finish_reason"]
            delta = choice.get("delta") or {}
            if delta.get("reasoning_content") or delta.get("reasoning"):
                n_reasoning += 1
                if first_reasoning is None:
                    first_reasoning = now
            if delta.get("content"):
                n_content += 1
                if first_content is None:
                    first_content = now
        last = now

    def at(mark):
        return f"{mark - started:.1f}s" if mark else "never"

    print(
        f"[{label}] headers={t_head - started:.1f}s first_byte={at(first_byte)} "
        f"first_reasoning={at(first_reasoning)} first_content={at(first_content)} "
        f"total={last - started:.1f}s reasoning={n_reasoning} content={n_content} "
        f"finish={finish}"
    )
    return {
        "label": label,
        "first_content_s": None if not first_content else round(first_content - started, 1),
        "total_s": round(last - started, 1),
        "content_deltas": n_content,
    }


def main() -> int:
    key = os.environ.get("KIRA_API_KEY", "")
    if len(key) != 37:
        print(f"key length {len(key)} != 37, refusing to probe", file=sys.stderr)
        return 2

    user = [{"role": "user", "content": PLAIN}]
    tooled = [
        {"role": "system", "content": SYSTEM_WITH_TOOLS},
        {"role": "user", "content": "Implement write-compressor now."},
    ]

    cases = [
        # (label, messages, max_tokens, tools)
        ("A no-max_tokens, plain", user, None, None),
        ("B max_tokens=32768, plain", user, 32768, None),
        ("C max_tokens=32768, tools", tooled, 32768, TOOLS),
        ("D max_tokens=2048, plain", user, 2048, None),
    ]

    results = []
    for label, messages, max_tokens, tools in cases:
        out = timed_stream(key, messages, max_tokens, tools, label)
        if out:
            results.append(out)
        # A real agent never fires two model calls back to back, so do not
        # measure provider behaviour under a self-inflicted burst.
        time.sleep(3)

    print("---")
    for row in results:
        print(
            f"  {row['label']:30s} first_content={row['first_content_s']}s "
            f"total={row['total_s']}s deltas={row['content_deltas']}"
        )
    return 0


if __name__ == "__main__":
    sys.exit(main())
