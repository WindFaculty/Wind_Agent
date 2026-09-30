"""One-shot liveness for every candidate credential, current state as of
2026-09-30.

Prints length and HTTP status only. Never the key. 64 max_tokens, one call each.

THREE KiraAI env names are in circulation and they are NOT the same name:
  * `KIRAAI_API_KEY` -- the one that has ever actually worked
    (benchmark_runs/reports/PHASE_AC_LIVE_BENCH_20260926.md:99 records the
    key file 401 while "KIRAAI_API_KEY trong env mới là key dùng được").
  * `KIRA_API_KEY`   -- what `run_bench.ps1:32` defaults to. When it is unset
    the launcher silently loads the revoked key file (`:84-91`), so a run can
    look configured and still 401 on every trial.
  * `~/.windagent/model_gateway.key` -- 44 bytes, the revoked one
    (probed by `probe_kira_file.py`).
Probing one name and concluding "KiraAI is dead" is therefore not a safe
inference; all of them are probed here.
"""

import json
import os
import sys
import time
import urllib.error
import urllib.request

TARGETS = [
    ("OPENROUTER", "OPENROUTER_API_KEY", "https://openrouter.ai/api/v1/chat/completions",
     "xiaomi/mimo-v2.6-flash"),
    ("KIRAAI", "KIRAAI_API_KEY", "https://kiraai.vn/api/v1/chat/completions",
     "mimo-v2.6-flash"),
    ("KIRA", "KIRA_API_KEY", "https://kiraai.vn/api/v1/chat/completions",
     "mimo-v2.6-flash"),
]


def probe(label, env_name, endpoint, model):
    key = os.environ.get(env_name, "")
    print(f"{label:11} env {env_name:20} present={bool(key):5} length={len(key)}", end="  ")
    if not key:
        print("-> unset, skip")
        return None

    body = {
        "model": model,
        "messages": [{"role": "user", "content": "Reply with the single word: alive."}],
        "max_tokens": 64,
        "stream": True,
    }
    request = urllib.request.Request(
        endpoint,
        data=json.dumps(body).encode(),
        headers={"Content-Type": "application/json", "Authorization": f"Bearer {key}"},
    )

    started = time.monotonic()
    try:
        response = urllib.request.urlopen(request, timeout=180)
    except urllib.error.HTTPError as error:
        detail = error.read().decode("utf-8", "replace")[:120].replace("\n", " ")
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
    results = {}
    for args in TARGETS:
        results[args[0]] = probe(*args)
        print()
    print("=" * 72)
    for label, ok in results.items():
        state = "unset" if ok is None else ("ALIVE" if ok else "DEAD")
        print(f"{label:11} {state}")
    return 0 if any(v for v in results.values() if v is not None) else 1


if __name__ == "__main__":
    sys.exit(main())
