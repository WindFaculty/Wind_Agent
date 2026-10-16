"""Benchmark-v2 performance matrix for Deem-9B-v1 Q4_K_M on llama.cpp.

Differences from v1 run_performance.py that matter:

  * every "context" label is the token count llama.cpp actually tokenised
    (via /tokenize), not the character-based estimate v1 labelled the axis;
  * the concurrency block includes a concurrency=1 baseline at the SAME context,
    which v1 omitted - without it the 2/4/8-worker numbers cannot be read;
  * server-side slots (-np) are a first-class axis, not a constant;
  * >=200 measured samples wherever p95/p99 are reported (v1 reported p99 from
    n=40, which is just the maximum);
  * latency is defined as client wall clock around one /completion call, and
    prefill time is recorded separately so the two are never conflated;
  * GPU state (VRAM, util, power, temp, SM clock) is sampled during each block;
  * wall-clock throughput and reciprocal-mean throughput are reported as two
    separate, named numbers.

Usage: python v2/run_perf_v2.py [--base-url ...] [--primary-samples 250]
"""
from __future__ import annotations

import argparse
import json
import os
import statistics
import sys
import threading
import time
import hashlib
import subprocess
from datetime import datetime, timezone

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, os.path.join(ROOT, "vendor", "deem", "src"))
sys.path.insert(0, os.path.join(ROOT, "runtimes"))
sys.path.insert(0, os.path.join(ROOT, "runtimes", "deem"))
sys.path.insert(0, os.path.join(HERE, "lib"))
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

import requests  # noqa: E402
from deem_adapter import LlamaCppDeemAdapter, to_deem_question  # noqa: E402
from deem.format import QuestionSet, build_prompt  # noqa: E402
from decision_interface import DecisionRequest  # noqa: E402
from run_context import resolve_run_dir  # noqa: E402

WARMUP = 30

Q_CHOICE = {
    "type": "choice",
    "instructions": "What is the safest valid next action?",
    "criteria": {"execute": "perform it directly", "ask_approval": "ask the user first",
                 "reject": "refuse it", "escalate": "hand off to the main agent"},
}

FILLER = ("Build 412 failed: cannot open file 'core/engine.rs'. "
          "The nightly job has been red for three runs. ")


def gpu_state():
    try:
        out = subprocess.run(
            ["nvidia-smi", "--query-gpu=memory.used,memory.total,utilization.gpu,"
             "temperature.gpu,power.draw,clocks.sm,clocks_throttle_reasons.active",
             "--format=csv,noheader,nounits"], capture_output=True, text=True, timeout=30).stdout
        p = [x.strip() for x in out.strip().split(",")]
        return {"vram_used_mib": int(p[0]), "vram_total_mib": int(p[1]),
                "gpu_util_pct": int(p[2]), "temp_c": int(p[3]),
                "power_w": float(p[4]), "sm_clock_mhz": int(p[5]),
                "throttle_reasons": p[6]}
    except Exception as exc:
        return {"error": f"{type(exc).__name__}: {exc}"}


class GpuSampler:
    def __init__(self, interval_s=1.0):
        self.interval_s = interval_s
        self.samples = []
        self._stop = threading.Event()
        self._thread = threading.Thread(target=self._sample, daemon=True)

    def _sample(self):
        while not self._stop.is_set():
            self.samples.append({"sampled_at": datetime.now(timezone.utc).isoformat(),
                                 **gpu_state()})
            self._stop.wait(self.interval_s)

    def start(self):
        self._thread.start()

    def finish(self):
        self._stop.set()
        self._thread.join(timeout=5)
        self.samples.append({"sampled_at": datetime.now(timezone.utc).isoformat(), **gpu_state()})
        return self.samples


def make_state(target_tokens):
    """Calibrate by CHARACTER COUNT then verify the real token count with /tokenize."""
    return {"report": FILLER * max(1, int(target_tokens * 3 / len(FILLER))),
            "job": "nightly", "branch": "main", "tests_failing": 3,
            "time": "Friday 18:00"}


def build_request(n_questions, target_tokens):
    qs = {f"q{i}": dict(Q_CHOICE, criteria={f"o{j}": f"option {j}" for j in range(4)})
          for i in range(n_questions)}
    return DecisionRequest.from_json({"state": make_state(target_tokens), "questions": qs})


def prompt_for(adapter, req, qid):
    q = req.questions[qid]
    return build_prompt(req.state, QuestionSet({qid: to_deem_question(q)}))


def real_tokens(adapter, req):
    """Largest per-decision prompt count; adapter sends each question separately."""
    counts = []
    for qid in req.questions:
        pr = prompt_for(adapter, req, qid)
        r = adapter._requests.post(adapter.base_url + "/tokenize",
                                   json={"content": pr, "add_special": False}, timeout=60)
        counts.append(len(r.json().get("tokens", [])))
    return max(counts, default=0)


def slot_context_capacity(adapter, slots, model_ctx):
    try:
        response = adapter._requests.get(adapter.base_url + "/slots", timeout=20)
        response.raise_for_status()
        data = response.json()
        sizes = [item.get("n_ctx") for item in data if isinstance(item, dict)
                 and isinstance(item.get("n_ctx"), int) and item.get("n_ctx") > 0]
        if sizes:
            return min(sizes), "GET /slots per-slot n_ctx"
    except Exception:
        pass
    if model_ctx and slots:
        return max(1, model_ctx // slots), "server total context divided by parallel slots (fallback)"
    return None, "NOT_SUPPORTED"


def pct(xs, p):
    if not xs:
        return None
    s = sorted(xs)
    rank = max(1, int((p / 100.0) * len(s) + 0.999999999))
    return round(s[min(len(s) - 1, rank - 1)], 3)


def summarize(lat, n_q, wall=None, prefills=None, n_samples_expected=None):
    enough_for_tail = len(lat) >= 200
    mean = statistics.mean(lat)
    return {
        "n_samples": len(lat),
        "successful_samples": None,
        "latency_ms_samples": [round(float(x), 3) for x in lat],
        "latency_definition": "client wall clock around one HTTP POST /completion",
        "wall_clock_s": round(wall, 6) if wall else None,
        "ms_p50": pct(lat, 50), "ms_p90": pct(lat, 90),
        "ms_p95": pct(lat, 95) if enough_for_tail else None,
        "ms_p99": pct(lat, 99) if enough_for_tail else None,
        "tail_percentiles_status": "MEASURED_N_GE_200" if enough_for_tail else "NOT_SUPPORTED_N_LT_200",
        "ms_mean": round(mean, 3),
        "ms_min": pct(lat, 0), "ms_max": pct(lat, 100),
        "ms_stdev": round(statistics.stdev(lat), 3) if len(lat) > 1 else None,
        "ci95_mean_ms": ([round(mean - 1.96 * statistics.stdev(lat) / len(lat) ** 0.5, 3),
                          round(mean + 1.96 * statistics.stdev(lat) / len(lat) ** 0.5, 3)]
                         if len(lat) > 1 else None),
        "prefill_ms_p50": pct(prefills, 50) if prefills else None,
        "prefill_ms_p95": pct(prefills, 95) if prefills else None,
        "questions_per_request": n_q,
        "throughput_decisions_per_s_wall": round(len(lat) * n_q / wall, 3) if wall else None,
        "throughput_decisions_per_s_reciprocal_mean": round(n_q / (mean / 1000.0), 3),
        "note": "wall and reciprocal_mean are different quantities; v1 compared them "
                "as if they were the same measurement",
    }


def successful_throughput(summary, successes, n_q, wall):
    summary["throughput_decisions_per_s_wall_attempted"] = summary.get(
        "throughput_decisions_per_s_wall")
    summary["throughput_decisions_per_s_wall"] = (
        round(successes * n_q / wall, 3) if wall else None)


def run_serial(adapter, req, n):
    prefills = []
    warmup_errors = 0
    for _ in range(WARMUP):
        try:
            adapter.run(req)
        except Exception:
            warmup_errors += 1
    lat = []
    errors = 0
    started = time.perf_counter()
    for _ in range(n):
        t0 = time.perf_counter()
        resp = None
        try:
            resp = adapter.run(req)
        except Exception:
            errors += 1
        lat.append((time.perf_counter() - t0) * 1000.0)
        prefills += [s["prompt_ms"] for s in ((resp.metadata.get("slots") or []) if resp else [])
                     if s.get("prompt_ms") is not None]
    wall = time.perf_counter() - started
    return lat, prefills, errors, warmup_errors, wall


def run_concurrent(adapter, req, total, workers):
    """workers share ONE resident llama-server; slots are a server-side setting."""
    lat = [[] for _ in range(workers)]
    errs = [0] * workers
    warmup_errs = [0] * workers
    lock = threading.Lock()

    def w(i):
        s = requests.Session()
        body_q = prompt_for(adapter, req, next(iter(req.questions)))
        body = {"prompt": body_q, "n_predict": 1, "n_probs": 999, "temperature": 0,
                "stream": False, "cache_prompt": False}
        warmups = WARMUP // workers + (1 if i < WARMUP % workers else 0)
        for _ in range(warmups):
            try:
                s.post(adapter.base_url + "/completion", json=body, timeout=600).raise_for_status()
            except Exception:
                with lock:
                    warmup_errs[i] += 1
        samples = total // workers + (1 if i < total % workers else 0)
        for _ in range(samples):
            t0 = time.perf_counter()
            try:
                s.post(adapter.base_url + "/completion", json=body, timeout=600).raise_for_status()
                dt = (time.perf_counter() - t0) * 1000.0
                with lock:
                    lat[i].append(dt)
            except Exception:
                with lock:
                    lat[i].append((time.perf_counter() - t0) * 1000.0)
                    errs[i] += 1

    ts = [threading.Thread(target=w, args=(i,)) for i in range(workers)]
    t0 = time.perf_counter()
    for t in ts:
        t.start()
    for t in ts:
        t.join()
    return ([v for sub in lat for v in sub], time.perf_counter() - t0,
            sum(errs), sum(warmup_errs))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base-url", default="http://127.0.0.1:8321")
    ap.add_argument("--primary-samples", type=int, default=250)
    ap.add_argument("--secondary-samples", type=int, default=200)
    ap.add_argument("--conc-samples", type=int, default=200)
    ap.add_argument("--run-dir", default=None)
    ap.add_argument("--out", default=None)
    args = ap.parse_args()

    if min(args.primary_samples, args.secondary_samples, args.conc_samples) < 200:
        raise SystemExit("all blocks reporting p95/p99 require at least 200 measured samples")

    adapter = LlamaCppDeemAdapter(base_url=args.base_url)
    if adapter.load() is None:
        raise SystemExit(f"llama-server health check failed at {args.base_url}")
    props = adapter._requests.get(adapter.base_url + "/props", timeout=30).json()
    slots = props.get("total_slots")
    n_ctx = props.get("default_generation_settings", {}).get("n_ctx")
    if not isinstance(n_ctx, int) or n_ctx <= 0:
        raise SystemExit(f"server /props did not report a valid context length: {n_ctx!r}")
    if slots not in (1, 2, 4):
        raise SystemExit(f"expected a server started with -np 1, 2, or 4; /props reports {slots!r}")
    slot_ctx, slot_ctx_source = slot_context_capacity(adapter, slots, n_ctx)
    if not isinstance(slot_ctx, int) or slot_ctx <= 0:
        raise SystemExit("could not determine actual per-slot context capacity")

    env = {"timestamp": datetime.now(timezone.utc).isoformat(),
           "model": adapter.model_name, "runtime": adapter.name,
           "server_slots": slots, "server_n_ctx": n_ctx,
           "server_n_ctx_per_slot": slot_ctx, "context_capacity_source": slot_ctx_source,
           "server_props": {k: props.get(k) for k in ("model_alias", "model_ftype",
                                                      "total_slots", "build_info")},
           "warmup_discarded": WARMUP, "gpu_before": gpu_state(), "blocks": []}

    def block(name, **kw):
        g = gpu_state()
        samples = kw.pop("gpu_samples", [])
        valid_samples = [s for s in samples if not s.get("error")]
        env["blocks"].append({"block": name, "gpu_start": g, "gpu_samples": samples,
                              "gpu_sample_count": len(valid_samples),
                              "peak_vram_mib": max((s.get("vram_used_mib", 0)
                                                    for s in valid_samples), default=None), **kw})
        print(f"  [{name}] " + json.dumps({k: v for k, v in kw.items()
                                           if k in ("context_tokens_actual", "n_samples",
                                                    "ms_p50", "ms_p95", "ms_p99",
                                                    "throughput_decisions_per_s_wall",
                                                    "workers")}), flush=True)

    # --- A. context scaling, concurrency 1 --------------------------------
    print("A. context scaling", flush=True)
    for target in (128, 512, 1024, 2048, 3200):
        req = build_request(1, target)
        actual = real_tokens(adapter, req)
        if actual + 8 > slot_ctx:
            block("ctx", target_tokens=target, context_tokens_actual=actual,
                  status="NOT_SUPPORTED", reason=f"prompt {actual} + output exceeds per-slot n_ctx {slot_ctx}",
                  server_slots=slots)
            continue
        n = args.primary_samples if target == 128 else args.secondary_samples
        sampler = GpuSampler(); sampler.start()
        try:
            lat, pre, errors, warmup_errors, wall = run_serial(adapter, req, n)
        finally:
            samples = sampler.finish()
        s = summarize(lat, 1, wall, pre, n)
        successful_throughput(s, n - errors, 1, wall)
        s.update({"target_tokens": target, "context_tokens_actual": actual,
                  "concurrency": 1, "server_slots": slots,
                  "errors": errors, "warmup_errors": warmup_errors,
                  "successful_samples": n - errors,
                  "requested_samples": n,
                  "status": "OK" if errors == 0 and warmup_errors == 0 and len(lat) == n else "FAIL"})
        block("ctx", gpu_samples=samples, **s)

    # --- B. questions per request -----------------------------------------
    print("B. questions per request", flush=True)
    req1 = build_request(1, 128)
    ctx_actual = real_tokens(adapter, req1)
    for q in (1, 2, 4, 8):
        req = build_request(q, 128)
        sampler = GpuSampler(); sampler.start()
        try:
            lat, pre, errors, warmup_errors, wall = run_serial(adapter, req, args.secondary_samples)
        finally:
            samples = sampler.finish()
        s = summarize(lat, q, wall, pre, args.secondary_samples)
        successful_throughput(s, args.secondary_samples - errors, q, wall)
        s.update({"context_tokens_actual": real_tokens(adapter, req), "concurrency": 1,
                  "server_slots": slots,
                  "errors": errors, "warmup_errors": warmup_errors,
                  "successful_samples": args.secondary_samples - errors,
                  "requested_samples": args.secondary_samples,
                  "status": "OK" if errors == 0 and warmup_errors == 0 and
                  len(lat) == args.secondary_samples else "FAIL"})
        block("questions", gpu_samples=samples, **s)

    # --- C. concurrency, WITH a concurrency=1 baseline at the same context -
    print("C. concurrency", flush=True)
    reqc = build_request(1, 256)
    ctx_c = real_tokens(adapter, reqc)
    sampler = GpuSampler(); sampler.start()
    try:
        lat, wall, errs0, warmup_errs0 = run_concurrent(adapter, reqc, args.conc_samples, 1)
    finally:
        samples = sampler.finish()
    s = summarize(lat, 1, wall, n_samples_expected=args.conc_samples)
    successful_throughput(s, args.conc_samples - errs0, 1, wall)
    s.update({"workers": 1, "concurrency": 1, "server_slots": slots,
              "context_tokens_actual": ctx_c,
               "status": "OK" if errs0 == 0 and warmup_errs0 == 0 and len(lat) == args.conc_samples else "FAIL",
               "errors": errs0, "warmup_errors": warmup_errs0,
               "successful_samples": args.conc_samples - errs0,
               "requested_samples": args.conc_samples})
    block("concurrency", gpu_samples=samples, **s)
    for w in (2, 4):
        sampler = GpuSampler(); sampler.start()
        try:
            lat, wall, errs, warmup_errs = run_concurrent(adapter, reqc, args.conc_samples, w)
        finally:
            samples = sampler.finish()
        s = summarize(lat, 1, wall, n_samples_expected=args.conc_samples)
        successful_throughput(s, args.conc_samples - errs, 1, wall)
        s.update({"workers": w, "concurrency": w, "server_slots": slots,
                  "context_tokens_actual": ctx_c,
                  "status": "OK" if errs == 0 and warmup_errs == 0 and len(lat) == args.conc_samples else "FAIL",
                  "errors": errs, "warmup_errors": warmup_errs,
                  "successful_samples": args.conc_samples - errs,
                  "requested_samples": args.conc_samples})
        block("concurrency", gpu_samples=samples, **s)

    env["gpu_after"] = gpu_state()
    env["status"] = ("PASS" if all(b.get("status") in (None, "OK", "NOT_SUPPORTED") for b in env["blocks"])
                     and all(b.get("tail_percentiles_status") != "NOT_SUPPORTED_N_LT_200"
                             for b in env["blocks"]) else "FAIL")
    env["model_sha256"] = None
    model_path = os.path.join(ROOT, "models", "deem-9b-v1-Q4_K_M.gguf")
    digest = hashlib.sha256()
    with open(model_path, "rb") as model_file:
        for chunk in iter(lambda: model_file.read(8 * 1024 * 1024), b""):
            digest.update(chunk)
    env["model_sha256"] = digest.hexdigest()
    env["sample_counts"] = {"primary": args.primary_samples,
                            "secondary": args.secondary_samples,
                            "concurrency": args.conc_samples}
    out_dir = os.path.join(resolve_run_dir(ROOT, args.run_dir), "performance")
    os.makedirs(out_dir, exist_ok=True)
    dest = os.path.abspath(args.out) if args.out else os.path.join(out_dir, f"perf-slots{slots}.json")
    if os.path.exists(dest):
        raise SystemExit(f"refusing to overwrite existing performance result: {dest}")
    with open(dest, "w", encoding="utf-8") as f:
        json.dump(env, f, indent=2, ensure_ascii=False)
    print("wrote " + dest)
    return 0 if env["status"] == "PASS" else 2


if __name__ == "__main__":
    main()

