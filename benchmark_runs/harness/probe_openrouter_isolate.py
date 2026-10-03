"""Isolate whether the zero-visible-output failure is model-specific or general.

On kira/mimo-v2.6-flash the case-C probe (tool schema + terminal-agent system
prompt) produced 15 reasoning deltas, 0 content deltas and finish=stop, while
the same model answered a plain prompt in 3.1 s. The trial that actually ran
showed the same shape with no first_token_at at all: call 5 never produced a
byte in 302 s.

Two readings fit that evidence and the trial alone cannot separate them:

  * the model stalls when given tools, or
  * something about the request shape breaks every model

So run the identical case-C payload against several models on one provider and
compare. Each case is repeated REPEATS times, because a single run cannot
distinguish "always fails" from "fails sometimes" - and that distinction is
what decides whether an adapter change or a config change is the right fix.

Also runs case A (plain prompt) per model as a control, so a model that is
simply slow shows up as slow in both cases rather than looking like a tool
problem.

The key is read from OPENROUTER_API_KEY in the environment only. It is never
written to disk and never placed in argv.
"""

import json
import os
import statistics
import sys
import time
import urllib.error
import urllib.request

ENDPOINT = "https://openrouter.ai/api/v1/chat/completions"
REPEATS = 3

MODELS = [
    "kira/mimo-v2.6-flash-comparison",  # placeholder, replaced below
]

# mimo is on KiraAI, not OpenRouter, so the control is OpenRouter's own cheap
# default rather than the failing model. Without it there is nothing to tell a
# provider-wide stall from a model-specific one.
MODELS = [
    "openai/gpt-4o-mini",
    "cohere/north-mini-code:free",
    "poolside/laguna-s-2.1:free",
    "inclusionai/ling-3.0-flash-fin:free",
]

PAD = "The quick brown fox jumps over the lazy dog. " * 1200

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

CASE_A = [
    {
        "role": "user",
        "content": "You are working inside a Linux container. Implement "
        "write-compressor, a tool that compresses and decompresses files.\n\n"
        "<context>\n" + PAD + "\n</context>\n\nWrite the implementation now. "
        "Start by exploring the filesystem, then write the code.",
    }
]

CASE_C = [
    {
        "role": "system",
        "content": "You are a terminal agent working inside a Linux container. "
        "Use the provided tools to explore and modify the filesystem. Prefer "
        "running commands over guessing. Verify your work before you "
        "finish.\n\n<context>\n" + PAD + "\n</context>",
    },
    {"role": "user", "content": "Implement write-compressor now."},
]


def one_call(key, model, messages, tools, timeout=180):
    body = {
        "model": model,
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
        detail = error.read().decode("utf-8", "replace")[:160]
        return {"error": f"HTTP {error.code}: {detail}", "total_s": round(time.monotonic() - started, 1)}
    except Exception as error:  # noqa: BLE001 - the failure text is the result
        return {"error": f"{type(error).__name__}: {error}", "total_s": round(time.monotonic() - started, 1)}

    first_content = None
    n_reasoning = n_content = 0
    finish = None
    tool_calls = 0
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


def summarize(rows):
    ok = [r for r in rows if "error" not in r]
    errs = [r for r in rows if "error" in r]
    zero = [r for r in ok if r["content"] == 0 and r["tool_call_deltas"] == 0]
    times = [r["total_s"] for r in ok]
    return {
        "n": len(rows),
        "ok": len(ok),
        "err": len(errs),
        "zero_output": len(zero),
        "median_total": round(statistics.median(times), 1) if times else None,
        "max_total": max(times) if times else None,
    }


def main() -> int:
    key = os.environ.get("OPENROUTER_API_KEY", "")
    if len(key) != 73:
        print(f"OPENROUTER_API_KEY length {len(key)} != 73, refusing", file=sys.stderr)
        return 2

    print(f"models: {len(MODELS)}   repeats: {REPEATS}   (case A = plain, C = tools)\n")
    table = []

    for model in MODELS:
        for case_name, messages, tools in (("A", CASE_A, None), ("C", CASE_C, TOOLS)):
            rows = []
            for attempt in range(REPEATS):
                row = one_call(key, model, messages, tools)
                row["attempt"] = attempt + 1
                rows.append(row)
                status = (
                    row.get("error")
                    or f"1st_content={row['first_content_s']}s tot={row['total_s']}s "
                       f"reas={row['reasoning']} cont={row['content']} "
                       f"tool={row['tool_call_deltas']} fin={row['finish']}"
                )
                print(f"  {model[:34]:34s} case{case_name} #{attempt + 1}: {status}", flush=True)
                time.sleep(2)
            table.append((model, case_name, summarize(rows), rows))
        print()

    print("=" * 78)
    print(f"{'model':34s} {'case':4s} {'n':>2} {'ok':>3} {'err':>4} {'ZERO-OUT':>9} {'med_s':>7} {'max_s':>7}")
    for model, case_name, s, _ in table:
        print(
            f"{model[:34]:34s} {case_name:4s} {s['n']:>2} {s['ok']:>3} {s['err']:>4} "
            f"{s['zero_output']:>9} {str(s['median_total']):>7} {str(s['max_total']):>7}"
        )
    print("=" * 78)
    print("ZERO-OUT = reasoning or nothing, zero content AND zero tool-call deltas,")
    print("           i.e. the case-C failure shape.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
