"""Repeat the case-C probe on kira/mimo-v2.6-flash so it can be compared to
the four OpenRouter models, none of which reproduced the zero-output shape.

The single mimo case-C sample (15 reasoning deltas, 0 content, finish=stop) is
one draw. This runs the same payload several times on both cases so the
comparison is rate against rate, not one sample against three.

Same payload builders as probe_openrouter_isolate.py; only the endpoint and
model differ, because the failing model is served by KiraAI, not OpenRouter.

The key is read from KIRA_API_KEY in the environment only, never from argv.
"""

import json
import os
import statistics
import sys
import time
import urllib.error
import urllib.request

ENDPOINT = "https://kiraai.vn/api/v1/chat/completions"
MODEL = "mimo-v2.6-flash"
REPEATS = 5

import probe_openrouter_isolate as base  # noqa: E402 - reuse the identical payloads


def one_call(key, messages, tools, timeout=180):
    body = {
        "model": MODEL,
        "stream": True,
        "max_tokens": 32768,
        "messages": messages,
    }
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
        response = urllib.request.urlopen(request, timeout=timeout)
    except urllib.error.HTTPError as error:
        return {
            "error": f"HTTP {error.code}: {error.read().decode('utf-8', 'replace')[:150]}",
            "total_s": round(time.monotonic() - started, 1),
        }
    except Exception as error:  # noqa: BLE001 - the failure text is the result
        return {
            "error": f"{type(error).__name__}: {error}",
            "total_s": round(time.monotonic() - started, 1),
        }

    first_content = None
    n_reasoning = n_content = tool_calls = 0
    finish = None
    last = started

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
        except json.JSONDecodeError:
            continue
        for choice in chunk.get("choices", []):
            if choice.get("finish_reason"):
                finish = choice["finish_reason"]
            delta = choice.get("delta") or {}
            if delta.get("reasoning_content") or delta.get("reasoning"):
                n_reasoning += 1
            if delta.get("content"):
                n_content += 1
                if first_content is None:
                    first_content = now
            if delta.get("tool_calls"):
                tool_calls += 1
        last = now

    return {
        "first_content_s": None if not first_content else round(first_content - started, 1),
        "total_s": round(last - started, 1),
        "reasoning": n_reasoning,
        "content": n_content,
        "tool_call_deltas": tool_calls,
        "finish": finish,
    }


def main() -> int:
    key = os.environ.get("KIRA_API_KEY", "")
    if len(key) != 37:
        print(f"KIRA_API_KEY length {len(key)} != 37, refusing", file=sys.stderr)
        return 2

    print(f"model: {MODEL}   endpoint: KiraAI   repeats: {REPEATS}\n")
    out = {}
    for case_name, messages, tools in (
        ("A", base.CASE_A, None),
        ("C", base.CASE_C, base.TOOLS),
    ):
        rows = []
        for attempt in range(REPEATS):
            row = one_call(key, messages, tools)
            rows.append(row)
            status = (
                row.get("error")
                or f"1st_content={row['first_content_s']}s tot={row['total_s']}s "
                   f"reas={row['reasoning']} cont={row['content']} "
                   f"tool={row['tool_call_deltas']} fin={row['finish']}"
            )
            print(f"  case{case_name} #{attempt + 1}: {status}", flush=True)
            time.sleep(3)
        out[case_name] = rows
        print()

    print("=" * 74)
    print(f"{'case':6s} {'n':>2} {'ok':>3} {'err':>4} {'ZERO-OUT':>9} {'med_s':>7} {'max_s':>7}")
    for case_name, rows in out.items():
        s = base.summarize(rows)
        print(
            f"{case_name:6s} {s['n']:>2} {s['ok']:>3} {s['err']:>4} "
            f"{s['zero_output']:>9} {str(s['median_total']):>7} {str(s['max_total']):>7}"
        )
    print("=" * 74)
    return 0


if __name__ == "__main__":
    sys.exit(main())
