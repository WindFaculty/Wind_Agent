"""Liveness of the KiraAI credential that `run_bench.ps1` ACTUALLY loads.

`probe_both_keys.py` only looked at the environment. `run_bench.ps1:84-91` falls
back to a key FILE when the env var is unset, so "Kira is dead" was never
established -- only "Kira is not in the environment".

This reads that file and probes it. Prints length and HTTP status only; the
secret is never printed, logged, or placed in an argv (a key in argv is visible
to every other process on the box via `wmic process`).
"""

import json
import os
import sys
import time
import urllib.error
import urllib.request

ENDPOINT = "https://kiraai.vn/api/v1/chat/completions"
MODEL = "mimo-v2.6-flash"

# Same resolution order as run_bench.ps1:80-83, first existing file wins.
CANDIDATES = [
    (os.path.join(os.environ.get("TEMP", ""), "opencode", "kira.key"), "TEMP opencode"),
    (os.path.join(os.environ.get("USERPROFILE", ""), ".windagent", "model_gateway.key"),
     "USERPROFILE model_gateway"),
]


def probe(label, path):
    if not os.path.isfile(path):
        print(f"{label:34} ABSENT   {path}")
        return None
    with open(path, "r", encoding="utf-8") as handle:
        key = handle.read().strip()
    print(f"{label:34} present  length={len(key)}", end="  ")
    if not key:
        print("-> file is empty, skip")
        return None

    body = {
        "model": MODEL,
        "messages": [{"role": "user", "content": "Reply with the single word: alive."}],
        "max_tokens": 64,
        "stream": True,
    }
    request = urllib.request.Request(
        ENDPOINT,
        data=json.dumps(body).encode(),
        headers={"Content-Type": "application/json", "Authorization": f"Bearer {key}"},
    )

    started = time.monotonic()
    try:
        response = urllib.request.urlopen(request, timeout=180)
    except urllib.error.HTTPError as error:
        detail = error.read().decode("utf-8", "replace")[:160].replace("\n", " ")
        print(f"-> HTTP {error.code} in {time.monotonic()-started:.1f}s: {detail}")
        return False
    except Exception as error:  # noqa: BLE001 - the failure text is the result
        print(f"-> {type(error).__name__}: {error}")
        return False

    first = None
    n_content = 0
    text = []
    finish = None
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
        for choice in chunk.get("choices", []):
            if choice.get("finish_reason"):
                finish = choice["finish_reason"]
            delta = choice.get("delta") or {}
            if delta.get("content"):
                n_content += 1
                text.append(delta["content"])
                if first is None:
                    first = now
    preview = "".join(text)[:40].replace("\n", " ")
    print(
        f"-> HTTP {response.status} first_content_s="
        f"{None if first is None else round(first-started, 1)} "
        f"total_s={round(time.monotonic()-started, 1)} "
        f"deltas={n_content} finish={finish} preview={preview!r}"
    )
    return n_content > 0


def main() -> int:
    print(f"model={MODEL}  endpoint={ENDPOINT}")
    print()
    results = {}
    for path, label in CANDIDATES:
        results[label] = probe(label, path)
        print()
    print("=" * 72)
    for label, ok in results.items():
        state = "no source" if ok is None else ("ALIVE" if ok else "DEAD")
        print(f"{label:34} {state}")
    return 0 if any(v for v in results.values() if v is not None) else 1


if __name__ == "__main__":
    sys.exit(main())
