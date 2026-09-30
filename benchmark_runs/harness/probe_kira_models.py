"""List the models the KiraAI account can actually reach, with the free flag.

The catalog is the thing that decides whether a run can start at all:
`gateway.rs:216-219` resolves the model BEFORE any network call, and
`unknown_model_policy = "deny"`, so a name absent from
`static_catalog.rs` dies with InvalidRequest having sent nothing. That makes
the catalog a whitelist, not a cache -- so before switching a benchmark to a
model named by hand, check what the provider actually offers and how the
catalog classifies it.

Prints model ids and flags only. Never the key.

Writes the full listing to the path given by `--out` (or alongside this file)
as UTF-8: the cp1252 console cannot encode the provider's own display names
(`UnicodeEncodeError: 'charmap' codec ... 'ạ'`), and the Windows-encoding
trap applies to any `>` redirect as well.

Usage:
    .venv\\Scripts\\python.exe benchmark_runs\\harness\\probe_kira_models.py
    .venv\\Scripts\\python.exe benchmark_runs\\harness\\probe_kira_models.py --filter qwen
    .venv\\Scripts\\python.exe benchmark_runs\\harness\\probe_kira_models.py --check-tools mimo-v2.6-flash-free
"""

import argparse
import io
import json
import os
import sys
import time
import urllib.error
import urllib.request

ENDPOINT = "https://kiraai.vn/api/v1/models"
# Derive rather than restate: appending "/chat/completions" to ENDPOINT yields
# /api/v1/models/chat/completions, which the provider answers 404.
CHAT_ENDPOINT = ENDPOINT[: -len("/models")] + "/chat/completions"
ENV_NAME = "KIRAAI_API_KEY"


# Keys observed across providers' /models payloads, best-effort. A missing key
# is reported as "?" rather than as False, so an unrecognised payload cannot
# read as "this model is not free".
ID_KEYS = ("id", "name", "model", "model_id")
FREE_KEYS = ("is_free", "free", "isFree")
CONTEXT_KEYS = ("context_length", "context_window", "max_input_tokens", "input_limit")
OUTPUT_KEYS = ("max_output_tokens", "max_completion_tokens", "output_limit")


def pick(entry: dict, keys) -> object:
    for key in keys:
        if key in entry:
            return entry[key]
    return None


def fetch(api_key: str) -> object:
    request = urllib.request.Request(
        ENDPOINT,
        headers={"Authorization": f"Bearer {api_key}", "Accept": "application/json"},
    )
    try:
        with urllib.request.urlopen(request, timeout=120) as response:
            return json.loads(response.read().decode("utf-8", "replace"))
    except urllib.error.HTTPError as error:
        detail = error.read().decode("utf-8", "replace")[:200].replace("\n", " ")
        print(f"HTTP {error.code}: {detail}")
        return None
    except Exception as error:  # noqa: BLE001 - the failure text is the result
        print(f"{type(error).__name__}: {error}")
        return None


def entries(payload: object) -> list:
    if isinstance(payload, list):
        return [e for e in payload if isinstance(e, dict)]
    if isinstance(payload, dict):
        for key in ("data", "models", "result"):
            value = payload.get(key)
            if isinstance(value, list):
                return [e for e in value if isinstance(e, dict)]
    return []


TOOLS = [
    {
        "type": "function",
        "function": {
            "name": "read_file",
            "description": "Read a workspace file with byte range, hash and truncation metadata.",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Workspace-relative path."}
                },
                "required": ["path"],
            },
        },
    }
]


def _post(api_key: str, body: dict, stream: bool):
    request = urllib.request.Request(
        CHAT_ENDPOINT,
        data=json.dumps(body).encode(),
        headers={"Content-Type": "application/json", "Authorization": f"Bearer {api_key}"},
    )
    return urllib.request.urlopen(request, timeout=300)


def check_tools(api_key: str, model: str) -> int:
    """Declare `ModelCapability::Tools` for `model` only if this passes.

    The catalog convention is explicit about this: a record that claims TOOLS
    must be backed by a live request that actually came back with
    `finish_reason = tool_calls` and the expected name/arguments -- a name
    suffix, a free tier, or a benchmark run that happened to work is not
    evidence. Two things are checked because they are two separate
    capabilities: Tools (the model must emit a call) and Streaming (the first
    visible content event must arrive, which is what `first_token_at` records
    and therefore what `ttft_coverage` measures).
    """
    print(f"== tool call, non-streaming: {model}")
    started = time.monotonic()
    try:
        with _post(
            api_key,
            {
                "model": model,
                "messages": [
                    {"role": "user", "content": "Read the file notes.md using the tool."}
                ],
                "tools": TOOLS,
                "tool_choice": "auto",
                "max_tokens": 512,
                "stream": False,
            },
            stream=False,
        ) as response:
            payload = json.loads(response.read().decode("utf-8", "replace"))
    except urllib.error.HTTPError as error:
        detail = error.read().decode("utf-8", "replace")[:200].replace("\n", " ")
        print(f"   HTTP {error.code}: {detail}")
        return 1
    except Exception as error:  # noqa: BLE001
        print(f"   {type(error).__name__}: {error}")
        return 1

    choice = (payload.get("choices") or [{}])[0]
    finish = choice.get("finish_reason")
    calls = choice.get("message", {}).get("tool_calls") or []
    name = calls[0]["function"]["name"] if calls else None
    args_raw = calls[0]["function"].get("arguments") if calls else None
    print(
        f"   finish_reason={finish} tool_calls={len(calls)} name={name!r} "
        f"arguments={args_raw!r} in {time.monotonic()-started:.1f}s"
    )
    tools_ok = finish == "tool_calls" and bool(calls) and name == "read_file"
    if tools_ok:
        try:
            parsed = json.loads(args_raw or "{}")
        except json.JSONError:
            parsed = None
        tools_ok = isinstance(parsed, dict) and "path" in parsed
        print(f"   arguments parse and carry a path: {tools_ok}")
    print(f"   -> TOOLS {'VERIFIED' if tools_ok else 'NOT VERIFIED'}")

    print(f"\n== streaming, first visible content event: {model}")
    started = time.monotonic()
    first = None
    finish = None
    try:
        with _post(
            api_key,
            {
                "model": model,
                "messages": [{"role": "user", "content": "Reply with the single word: alive."}],
                "max_tokens": 64,
                "stream": True,
            },
            stream=True,
        ) as response:
            for raw in response:
                line = raw.decode("utf-8", "replace").strip()
                if not line.startswith("data:"):
                    continue
                chunk_text = line[5:].strip()
                if chunk_text == "[DONE]":
                    break
                try:
                    chunk = json.loads(chunk_text)
                except json.JSONError:
                    continue
                for entry in chunk.get("choices", []):
                    if entry.get("finish_reason"):
                        finish = entry["finish_reason"]
                    delta = entry.get("delta") or {}
                    if (delta.get("content") or delta.get("tool_calls")) and first is None:
                        first = time.monotonic() - started
    except urllib.error.HTTPError as error:
        detail = error.read().decode("utf-8", "replace")[:200].replace("\n", " ")
        print(f"   HTTP {error.code}: {detail}")
        return 1
    except Exception as error:  # noqa: BLE001
        print(f"   {type(error).__name__}: {error}")
        return 1
    stream_ok = first is not None
    print(
        f"   first_visible_s={None if first is None else round(first, 1)} "
        f"finish={finish} total_s={round(time.monotonic()-started, 1)}"
    )
    print(f"   -> STREAMING {'VERIFIED' if stream_ok else 'NOT VERIFIED'}")

    print(
        f"\nVERDICT {model}: "
        + ("declare Text+Streaming+Tools" if tools_ok and stream_ok else "do NOT declare Tools yet")
    )
    return 0 if (tools_ok and stream_ok) else 1


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--filter", default="", help="only print ids containing this")
    parser.add_argument("--out", default="", help="write the full listing here as UTF-8")
    parser.add_argument(
        "--check-tools",
        default="",
        metavar="MODEL",
        help="verify TOOLS + streaming against a live model before the catalog "
        "declares ModelCapability::Tools for it",
    )
    args = parser.parse_args()

    api_key = os.environ.get(ENV_NAME, "")
    print(f"env {ENV_NAME} present={bool(api_key)} length={len(api_key)}")
    if not api_key:
        print("-> unset. Pass -CredentialEnv KIRAAI_API_KEY semantics, or set it here.")
        return 1

    if args.check_tools:
        return check_tools(api_key, args.check_tools)

    payload = fetch(api_key)
    if payload is None:
        return 1

    rows = entries(payload)
    print(f"-> {len(rows)} model entries from {ENDPOINT}\n")
    out_path = args.out or os.path.join(
        os.path.dirname(os.path.abspath(__file__)), "kira_models.json"
    )

    listing = []
    for entry in rows:
        model_id = pick(entry, ID_KEYS)
        if not isinstance(model_id, str):
            continue
        listing.append(
            {
                "id": model_id,
                "is_free": pick(entry, FREE_KEYS),
                "context": pick(entry, CONTEXT_KEYS),
                "max_output": pick(entry, OUTPUT_KEYS),
            }
        )

    with io.open(out_path, "w", encoding="utf-8") as handle:
        json.dump(listing, handle, ensure_ascii=False, indent=1)
    print(f"full listing -> {out_path}\n")

    needle = args.filter.lower()
    free_count = 0
    for row in listing:
        if row["is_free"] is True:
            free_count += 1
        if needle and needle not in row["id"].lower():
            continue
        print(
            f"  {row['id']:44} free={str(row['is_free']):5} "
            f"ctx={row['context']} out={row['max_output']}"
        )
    print(f"\nfree flagged: {free_count}/{len(listing)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
