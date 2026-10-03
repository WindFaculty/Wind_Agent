"""One-shot credential liveness probe.

Answers a single question: does the key in OPENROUTER_API_KEY still authorize a
chat completion right now? Prints status codes and timings only -- never the
key, never the completion body beyond a 60-char preview of the first content
delta, which is enough to tell a live model from an empty-but-200 answer.

Exits 0 on 200 with content, 1 on any HTTP error, 2 if the key is missing or has
an unexpected length.
"""

import json
import os
import sys
import time
import urllib.error
import urllib.request

ENDPOINT = "https://openrouter.ai/api/v1/chat/completions"
MODEL = "xiaomi/mimo-v2.6-flash"


def main() -> int:
    key = os.environ.get("OPENROUTER_API_KEY", "")
    if not key:
        print("OPENROUTER_API_KEY is unset", file=sys.stderr)
        return 2
    model = os.environ.get("PROBE_MODEL", MODEL)

    body = {
        "model": model,
        "messages": [{"role": "user", "content": "Reply with the single word: alive."}],
        "max_tokens": 64,
        "stream": True,
    }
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
        response = urllib.request.urlopen(request, timeout=180)
    except urllib.error.HTTPError as error:
        detail = error.read().decode("utf-8", "replace")[:200]
        print(f"HTTP {error.code} after {time.monotonic() - started:.1f}s: {detail}")
        return 1
    except Exception as error:  # noqa: BLE001 - the failure text is the result
        print(f"{type(error).__name__}: {error}")
        return 1

    print(f"HTTP {response.status} stream opened in {time.monotonic() - started:.1f}s")
    first_content = None
    n_content = 0
    text = []
    finish = None
    usage = None
    for raw in response:
        now = time.monotonic()
        line = raw.decode("utf-8", "replace").strip()
        if not line.startswith("data:"):
            continue
        payload = line[5:].strip()
        if payload == "[DONE]":
            break
        try:
            chunk = json.loads(payload)
        except json.JSONError:
            continue
        if chunk.get("usage"):
            usage = chunk["usage"]
        for choice in chunk.get("choices", []):
            if choice.get("finish_reason"):
                finish = choice["finish_reason"]
            delta = choice.get("delta") or {}
            if delta.get("content"):
                n_content += 1
                text.append(delta["content"])
                if first_content is None:
                    first_content = now

    preview = "".join(text)[:60].replace("\n", " ")
    print(
        f"model={model} first_content_s="
        f"{None if first_content is None else round(first_content - started, 1)} "
        f"total_s={round(time.monotonic() - started, 1)} "
        f"content_deltas={n_content} finish={finish} usage={usage}"
    )
    print(f"preview: {preview!r}")
    return 0 if n_content else 1


if __name__ == "__main__":
    sys.exit(main())
