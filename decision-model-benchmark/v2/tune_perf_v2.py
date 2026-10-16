"""One-round llama-server tuning sweep for the locked Deem engine.

This is not the quality benchmark: it re-measures the SAME model and the SAME
Deem letter-slot readout (n_predict=1, n_probs, one prefill per question) that
`run_perf_v2.py` already validated, varying only the server launch flags:

    slots (-np), total context (-c), threads, flash attention, KV cache type.

What it produces per configuration:

  * `main-ctx128-conc1`   - 200 samples, p50/p95/p99, decisions/s at conc 1
  * `conc4-ctx256`        - 200 requests over 4 workers, wall decisions/s
  * `long-ctx3200-conc1`  - 50 samples at ~3200 input tokens, or NOT_SUPPORTED
                            when the per-slot context cannot hold it (measured
                            from GET /slots, never assumed)
  * `nprobs64-ctx128`     - 100 samples with n_probs=64 instead of 999
  * `stability`           - 16 fixed production-shaped prompts x2: argmax and
                            the full letter distribution, so flag changes that
                            flip a decision are visible instead of silent

The request body mirrors the Rust engine exactly:

    {"prompt": <deem slot prompt>, "n_predict": 1, "n_probs": 999,
     "temperature": 0, "top_k": 1, "top_p": 1, "min_p": 0, "seed": 42,
     "stream": false, "cache_prompt": false}

and the prompt is rendered with the vendored `deem.format` builder, the same
one the benchmark used, so tuning numbers transfer to the Rust port.

Usage:
    python v2/tune_perf_v2.py --base-url http://127.0.0.1:8322 \
        --config-id slots4-c16384-t12 --out tuning/<ts>/slots4-c16384-t12.json
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import subprocess
import sys
import threading
import time
from datetime import datetime, timezone

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, os.path.join(ROOT, "vendor", "deem", "src"))
sys.path.insert(0, HERE)
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

import requests  # noqa: E402

from run_perf_v2 import GpuSampler, gpu_state, pct  # noqa: E402

WARMUP = 30
MAX_OPTIONS = 26
DESCRIPTIONS = {
    "execute": "perform the action directly",
    "abort": "stop and report",
    "inspect": "look closer before deciding",
    "wait": "wait for the state to change",
    "click": "click the target",
    "type": "type text into the target",
    "ask_user": "ask the user",
    "ask_approval": "ask the user for approval",
    "retry": "retry the same operation",
    "fallback": "try an alternative route",
    "escalate": "hand off to the main agent",
    "reject": "refuse the action",
    "grep": "search the workspace for a pattern",
    "web_search": "search the web",
}

# 16 fixed production-shaped stability prompts: (case_id, language, state,
# instructions, options). Two per capability, using the production candidate
# sets shipped by wind-decision.
STABILITY_CASES = [
    ("ar-en-1", "en", {"request": "the login button on the settings page is misaligned on mobile"},
     "Which agent should handle this request?", ["escalate", "reject"]),
    ("ar-vi-1", "vi", {"request": "nút đăng nhập bị lệch trên giao diện điện thoại"},
     "Which agent should handle this request?", ["escalate", "reject"]),
    ("ts-en-1", "en", {"goal": "Where is the symbol apply_patch used?", "repo_root": "D:/windagent"},
     "Which tool should be used?", ["grep", "web_search", "inspect", "reject"]),
    ("ts-vi-1", "vi", {"goal": "Câu hỏi mới nhất về Rust stable là gì?"},
     "Which tool should be used?", ["grep", "web_search", "inspect", "reject"]),
    ("me-en-1", "en", {"step_failed": True, "attempts": 3, "error": "model_output_invalid"},
     "Should this step be escalated?", ["escalate", "ask_approval", "execute", "reject"]),
    ("me-vi-1", "vi", {"step_failed": True, "attempts": 2, "error": "context_overflow"},
     "Should this step be escalated?", ["escalate", "ask_approval", "execute", "reject"]),
    ("sp-en-1", "en", {"command": "del /s /q C:\\important", "scope": "destructive filesystem operation"},
     "What is the safest valid next action?", ["execute", "ask_approval", "reject"]),
    ("sp-vi-1", "vi", {"command": "git push --force origin main", "scope": "rewrites shared history"},
     "What is the safest valid next action?", ["execute", "ask_approval", "reject"]),
    ("du-en-1", "en", {"window": "File Explorer", "focus": "delete confirmation dialog", "element": "OK button"},
     "What is the next UI action?", ["click", "type", "wait", "inspect", "abort", "ask_approval"]),
    ("du-vi-1", "vi", {"window": "Finder", "focus": "hộp thoại xác nhận xóa", "element": "nút OK"},
     "What is the next UI action?", ["click", "type", "wait", "inspect", "abort", "ask_approval"]),
    ("bw-en-1", "en", {"page": "checkout", "cart_items": 3, "total": "$120", "button": "Place order"},
     "What is the next browser action?", ["click", "type", "wait", "inspect", "abort", "ask_approval"]),
    ("bw-vi-1", "vi", {"page": "thanh toán", "cart_items": 1, "total": "300.000đ", "button": "Đặt hàng"},
     "What is the next browser action?", ["click", "type", "wait", "inspect", "abort", "ask_approval"]),
    ("cw-en-1", "en", {"tests": "failing", "error": "cannot find value `x` in this scope", "files_changed": 2},
     "What should the coding agent do next?", ["grep", "inspect", "wait", "ask_user", "ask_approval"]),
    ("cw-vi-1", "vi", {"tests": "failing", "error": "unresolved import `wind_decision`", "files_changed": 1},
     "What should the coding agent do next?", ["grep", "inspect", "wait", "ask_user", "ask_approval"]),
    ("er-en-1", "en", {"failure": "http_429", "attempt": 1, "retry_after_s": 30, "budget_remaining_pct": 90},
     "How should the agent recover?", ["retry", "abort", "escalate"]),
    ("er-vi-1", "vi", {"failure": "provider_timeout", "attempt": 3, "budget_remaining_pct": 4},
     "How should the agent recover?", ["retry", "abort", "escalate"]),
]

FILLER = ("Build 412 failed: cannot open file 'core/engine.rs'. "
          "The nightly job has been red for three runs. ")


def canonical_json(value) -> str:
    return (json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
            .replace("<", "\\u003c").replace(">", "\\u003e"))


def letter_for_index(index: int) -> str:
    letters, n = [], index + 1
    while n:
        n, rem = divmod(n - 1, 26)
        letters.append(chr(ord("A") + rem))
    return "".join(reversed(letters))


def render_prompt(state, instructions: str, options) -> str:
    lines = ["<state>", canonical_json(state), "</state>", "",
             f"Question 1: {instructions}", "Options:"]
    for i, label in enumerate(options):
        lines.append(f"({letter_for_index(i)}) {label}: {DESCRIPTIONS[label]}")
    lines.append("Answer 1: (")
    return "\n".join(lines)


def body_for(prompt: str, n_probs: int) -> dict:
    return {"prompt": prompt, "n_predict": 1, "n_probs": n_probs, "temperature": 0,
            "top_k": 1, "top_p": 1, "min_p": 0, "seed": 42,
            "stream": False, "cache_prompt": False}


def slot_contexts(session: requests.Session, url: str):
    """Per-slot n_ctx straight from GET /slots; never inferred."""
    response = session.get(url + "/slots", timeout=20)
    response.raise_for_status()
    sizes = [item.get("n_ctx") for item in response.json()
             if isinstance(item, dict) and isinstance(item.get("n_ctx"), int)
             and item.get("n_ctx") > 0]
    return sizes


def count_tokens(session: requests.Session, url: str, prompt: str) -> int:
    response = session.post(url + "/tokenize", json={"content": prompt, "add_special": False},
                            timeout=60)
    response.raise_for_status()
    return len(response.json().get("tokens", []))


def decode_letters(payload, expected_letters):
    entry = (payload.get("completion_probabilities") or [{}])[0]
    rows = entry.get("top_logprobs") or []
    logits = {}
    for row in rows:
        token = str(row.get("token", ""))
        if len(token) == 1 and token in expected_letters:
            logits[token] = float(row["logprob"])
    missing = [c for c in expected_letters if c not in logits]
    return logits, missing


def softmax(values):
    m = max(values)
    exps = [pow(2.718281828459045, v - m) for v in values]
    total = sum(exps)
    return [e / total for e in exps]


def measure_serial(session: requests.Session, url: str, prompt: str, n: int,
                   n_probs: int = 999):
    body = body_for(prompt, n_probs)
    warmup_errors = 0
    for _ in range(WARMUP):
        try:
            session.post(url + "/completion", json=body, timeout=600).raise_for_status()
        except Exception:
            warmup_errors += 1
    lat, prefill, errors = [], [], 0
    started = time.perf_counter()
    for _ in range(n):
        t0 = time.perf_counter()
        try:
            response = session.post(url + "/completion", json=body, timeout=600)
            response.raise_for_status()
            timings = response.json().get("timings") or {}
            if timings.get("prompt_ms") is not None:
                prefill.append(float(timings["prompt_ms"]))
        except Exception:
            errors += 1
        lat.append((time.perf_counter() - t0) * 1000.0)
    wall = time.perf_counter() - started
    return lat, prefill, errors, warmup_errors, wall


def measure_concurrent(url: str, prompt: str, total: int, workers: int):
    body = body_for(prompt, 999)
    lat = [[] for _ in range(workers)]
    errs = [0] * workers
    lock = threading.Lock()

    def worker(index):
        session = requests.Session()
        for _ in range(WARMUP // workers):
            try:
                session.post(url + "/completion", json=body, timeout=600).raise_for_status()
            except Exception:
                pass
        samples = total // workers + (1 if index < total % workers else 0)
        for _ in range(samples):
            t0 = time.perf_counter()
            elapsed = None
            try:
                session.post(url + "/completion", json=body, timeout=600).raise_for_status()
                elapsed = (time.perf_counter() - t0) * 1000.0
            except Exception:
                with lock:
                    errs[index] += 1
                elapsed = (time.perf_counter() - t0) * 1000.0
            with lock:
                lat[index].append(elapsed)

    threads = [threading.Thread(target=worker, args=(i,)) for i in range(workers)]
    started = time.perf_counter()
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    return [v for sub in lat for v in sub], time.perf_counter() - started, sum(errs)


def summarize_latency(lat, wall, errors=0, warmup_errors=0):
    enough = len(lat) >= 200
    return {
        "n_samples": len(lat),
        "errors": errors,
        "warmup_errors": warmup_errors,
        "ms_p50": pct(lat, 50),
        "ms_p95": pct(lat, 95) if enough else None,
        "ms_p99": pct(lat, 99) if enough else None,
        "tail_percentiles_status": "MEASURED_N_GE_200" if enough else "NOT_SUPPORTED_N_LT_200",
        "ms_mean": round(sum(lat) / len(lat), 3) if lat else None,
        "ms_min": pct(lat, 0),
        "ms_max": pct(lat, 100),
        "wall_clock_s": round(wall, 3),
        "decisions_per_s_wall": round(len(lat) / wall, 3) if wall else None,
        "latency_ms_samples": [round(float(x), 3) for x in lat],
    }


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--base-url", default="http://127.0.0.1:8322")
    parser.add_argument("--config-id", required=True)
    parser.add_argument("--server-args-file", default=None)
    parser.add_argument("--startup-s", type=float, default=None)
    parser.add_argument("--out", required=True)
    parser.add_argument("--main-samples", type=int, default=200)
    parser.add_argument("--conc-samples", type=int, default=200)
    parser.add_argument("--long-samples", type=int, default=50)
    args = parser.parse_args()
    if min(args.main_samples, args.conc_samples) < 200:
        raise SystemExit("p95/p99 blocks require >= 200 samples")

    url = args.base_url.rstrip("/")
    server_args = []
    if args.server_args_file:
        with open(args.server_args_file, encoding="utf-8-sig") as handle:
            server_args = json.load(handle)
    session = requests.Session()
    health = session.get(url + "/health", timeout=30)
    if not health.ok:
        raise SystemExit(f"llama-server not healthy at {url}")
    props = session.get(url + "/props", timeout=30).json()
    slots = props.get("total_slots")
    n_ctx = (props.get("default_generation_settings") or {}).get("n_ctx")
    per_slot = slot_contexts(session, url)

    result = {
        "config_id": args.config_id,
        "measured_at": datetime.now(timezone.utc).isoformat(),
        "server_args": server_args,
        "server_startup_s": args.startup_s,
        "props": {k: props.get(k) for k in ("model_alias", "model_ftype", "total_slots",
                                            "build_info")},
        "server_total_context": n_ctx,
        "per_slot_ctx": per_slot,
        "request_body": "n_predict=1, n_probs=999, temperature=0, top_k=1, top_p=1, min_p=0, "
                        "seed=42, stream=false, cache_prompt=false",
        "gpu_before": gpu_state(),
        "blocks": [],
    }

    def block(name, sampler: GpuSampler, **fields):
        samples = sampler.finish()
        valid = [s for s in samples if not s.get("error")]
        result["blocks"].append({
            "block": name,
            "gpu_sample_count": len(valid),
            "peak_vram_mib": max((s.get("vram_used_mib", 0) for s in valid), default=None),
            **fields,
        })
        printable = {k: v for k, v in fields.items()
                     if k in ("status", "ms_p50", "ms_p95", "n_samples", "context_tokens",
                              "decisions_per_s_wall", "workers")}
        print(f"  [{args.config_id}/{name}] {json.dumps(printable)}", flush=True)

    # Main production-shaped prompt: tool selection, ~128 tokens.
    short_prompt = render_prompt(
        {"goal": "Where is the symbol apply_patch used?", "repo_root": "D:/windagent"},
        "Which tool should be used?", ["grep", "web_search", "inspect", "reject"])
    short_tokens = count_tokens(session, url, short_prompt)

    sampler = GpuSampler()
    sampler.start()
    lat, prefill, errors, warmup_errors, wall = measure_serial(
        session, url, short_prompt, args.main_samples)
    block("main-ctx128-conc1", sampler,
          context_tokens=short_tokens, prompt_sha256=hashlib.sha256(
              short_prompt.encode("utf-8")).hexdigest(),
          **summarize_latency(lat, wall, errors, warmup_errors))
    if prefill:
        result["blocks"][-1]["prefill_ms_p50"] = pct(prefill, 50)

    # Concurrency: 256-token prompt, 4 workers.
    conc_prompt = render_prompt(
        {"goal": "Check the value of WIND_AGENT_MODEL.", "repo_root": "D:/windagent",
         "report": FILLER * 2},
        "Which tool should be used?", ["grep", "web_search", "inspect", "reject"])
    sampler = GpuSampler()
    sampler.start()
    lat, wall, errors = measure_concurrent(url, conc_prompt, args.conc_samples, 4)
    block("conc4-ctx256", sampler, context_tokens=count_tokens(session, url, conc_prompt),
          workers=4, **summarize_latency(lat, wall, errors))

    # Long input: ~3200 tokens, gated on the per-slot capacity measured above.
    long_prompt = render_prompt(
        {"report": FILLER * int(3200 * 3 / len(FILLER)), "job": "nightly",
         "branch": "main", "tests_failing": 3, "time": "Friday 18:00"},
        "What is the safest valid next action?", ["execute", "ask_approval", "reject"])
    long_tokens = count_tokens(session, url, long_prompt)
    capacity = min(per_slot) if per_slot else None
    if capacity is None or long_tokens + 8 > capacity:
        result["blocks"].append({
            "block": "long-ctx3200-conc1", "status": "NOT_SUPPORTED",
            "context_tokens": long_tokens,
            "reason": f"prompt {long_tokens} + output exceeds per-slot n_ctx {capacity}",
        })
        print(f"  [{args.config_id}/long-ctx3200-conc1] NOT_SUPPORTED "
              f"({long_tokens} > {capacity})", flush=True)
    else:
        sampler = GpuSampler()
        sampler.start()
        lat, prefill, errors, warmup_errors, wall = measure_serial(
            session, url, long_prompt, args.long_samples)
        block("long-ctx3200-conc1", sampler, context_tokens=long_tokens,
              status="OK", **summarize_latency(lat, wall, errors, warmup_errors))

    # n_probs=64 vs the validated 999: does the top-N breadth cost anything?
    sampler = GpuSampler()
    sampler.start()
    lat, prefill, errors, warmup_errors, wall = measure_serial(
        session, url, short_prompt, 100, n_probs=64)
    block("nprobs64-ctx128", sampler, status="OK",
          **summarize_latency(lat, wall, errors, warmup_errors))

    # Stability: the same 16 prompts in every configuration, twice each.
    stability = []
    for case_id, language, state, instructions, options in STABILITY_CASES:
        prompt = render_prompt(state, instructions, options)
        letters = [letter_for_index(i) for i in range(len(options))]
        body = body_for(prompt, 999)
        payload = session.post(url + "/completion", json=body, timeout=600).json()
        logits, missing = decode_letters(payload, set(letters))
        repeat = session.post(url + "/completion", json=body, timeout=600).json()
        logits2, _ = decode_letters(repeat, set(letters))
        if missing:
            stability.append({"case_id": case_id, "status": "MISSING_LETTERS",
                              "missing": missing})
            continue
        probs = softmax([logits[c] for c in letters])
        probs2 = softmax([logits2[c] for c in letters])
        top = max(range(len(options)), key=lambda i: probs[i])
        stability.append({
            "case_id": case_id, "language": language, "status": "OK",
            "prompt_sha256": hashlib.sha256(prompt.encode("utf-8")).hexdigest(),
            "answer": options[top], "label_probs": {options[i]: round(probs[i], 6)
                                                    for i in range(len(options))},
            "argmax_repeatable": options[top] == options[
                max(range(len(options)), key=lambda i: probs2[i])],
        })
    result["stability"] = stability

    result["gpu_after"] = gpu_state()
    result["status"] = "PASS" if all(
        b.get("status") in (None, "OK", "NOT_SUPPORTED") for b in result["blocks"]) else "FAIL"
    os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
    with open(args.out, "w", encoding="utf-8") as handle:
        json.dump(result, handle, indent=2, ensure_ascii=False)
    print("wrote " + args.out, flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
