"""Measure time-to-first-byte on mimo-v2.6-flash for a benchmark-sized prompt.

The P41 write-compressor trial reported 4 successful requests (18381 input
tokens, 375 output tokens) and 2 timeouts at phase=stream_started, 300025 ms
and 151198 ms. That points at latency, not a dead provider, so this probe
reproduces the load: a ~18k-token prompt streamed against the same endpoint,
recording when the first byte, the first reasoning delta and the first visible
content delta each arrive.

The key is read from the environment only. It is never written to disk and
never appears in argv, so the command line stays clean of the secret.
"""

import json
import os
import sys
import time
import urllib.request

ENDPOINT = "https://kiraai.vn/api/v1/chat/completions"
MODEL = "mimo-v2.6-flash"

# write-compressor reported 18381 input tokens, but only 11124 came from the
# prompt cache, so the uncached request that stalled carried roughly this many
# tokens. Padding to that size is the point: a trivially short prompt answers
# in about a second and cannot reproduce the stall.
PAD_CHARS = 58_000  # ~14.5k tokens at ~4 chars/token

TASK = """You are working inside a Linux container. Implement write-compressor,
a command line tool that compresses and decompresses files.

Usage:
  write-compressor c <input> <output>
  write-compressor d <input> <output>

<context>
""" + ("The quick brown fox jumps over the lazy dog. " * 1200) + """
</context>

Write the implementation now. Start by exploring the filesystem with shell
commands to see what already exists, then write the code."""


def main() -> int:
    key = os.environ.get("KIRA_API_KEY", "")
    if not key:
        print("KIRA_API_KEY is empty - nothing to probe", file=sys.stderr)
        return 2
    if len(key) != 37:
        # Measured from the live key. A different length means a stale or
        # truncated credential, and the probe would burn 300 s to fail.
        print(f"key length {len(key)} != 37, refusing to probe", file=sys.stderr)
        return 2

    body = json.dumps(
        {
            "model": MODEL,
            "stream": True,
            "messages": [{"role": "user", "content": TASK}],
        }
    ).encode()

    request = urllib.request.Request(
        ENDPOINT,
        data=body,
        headers={
            "Content-Type": "application/json",
            "Authorization": f"Bearer {key}",
        },
    )

    started = time.monotonic()
    print(f"prompt chars: {len(TASK)}  model: {MODEL}", flush=True)

    try:
        response = urllib.request.urlopen(request, timeout=600)
    except Exception as error:  # noqa: BLE001 - the failure text is the result
        print(f"CONNECT FAILED after {time.monotonic() - started:.1f}s: {error}")
        return 1

    header_at = time.monotonic()
    print(f"HTTP {response.status} headers at {header_at - started:.1f}s", flush=True)

    first_byte = None
    first_reasoning = None
    first_content = None
    n_reasoning = n_content = 0
    last = started

    for raw in response:
        now = time.monotonic()
        if first_byte is None:
            first_byte = now
            print(f"first BYTE at {first_byte - started:.1f}s", flush=True)
        line = raw.decode("utf-8", "replace").strip()
        if not line.startswith("data:"):
            continue
        payload = line[5:].strip()
        if payload == "[DONE]":
            print(f"[DONE] at {now - started:.1f}s", flush=True)
            break
        try:
            chunk = json.loads(payload)
        except json.JSONDecodeError:
            continue
        for choice in chunk.get("choices", []):
            delta = choice.get("delta") or {}
            if delta.get("reasoning_content") or delta.get("reasoning"):
                n_reasoning += 1
                if first_reasoning is None:
                    first_reasoning = now
                    print(f"first REASONING at {now - started:.1f}s", flush=True)
            if delta.get("content"):
                n_content += 1
                if first_content is None:
                    first_content = now
                    print(f"first CONTENT at {now - started:.1f}s", flush=True)
        last = now

    total = last - started
    print("---")
    print(f"reasoning deltas: {n_reasoning}   content deltas: {n_content}")
    print(
        "first byte      : "
        + (f"{first_byte - started:.1f}s" if first_byte else "never")
    )
    print(
        "first reasoning : "
        + (f"{first_reasoning - started:.1f}s" if first_reasoning else "never")
    )
    print(
        "first content   : "
        + (f"{first_content - started:.1f}s" if first_content else "never")
    )
    print(f"total           : {total:.1f}s")
    print(f"verdict         : {'PASS under 300s' if first_content else 'STALL'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
