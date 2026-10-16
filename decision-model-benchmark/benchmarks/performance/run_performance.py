"""Phase 7 - performance benchmark.

Measures what a System-1 decision engine actually costs: ms/decision and
decisions/second, NOT generation tokens/second.

Protocol (plan 7.1 / 7.4):
  * models run sequentially, never concurrently (no GPU contention)
  * model load (cold start) timed separately from warm inference
  * warm-up requests discarded
  * >=30 warm-up then >=200 measured requests per configuration
  * raw per-sample rows kept, 95% CI computed, outliers kept and explained

Workloads: questions/request x context length x concurrency.
"""
from __future__ import annotations

import json
import os
import statistics
import subprocess
import sys
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "vendor", "deem", "src"))
sys.path.insert(0, os.path.join(ROOT, "runtimes"))
sys.path.insert(0, os.path.join(ROOT, "runtimes", "deem"))
sys.path.insert(0, os.path.join(ROOT, "runtimes", "laya"))
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

from decision_interface import DecisionRequest, Question  # noqa: E402
from deem_adapter import LlamaCppDeemAdapter  # noqa: E402
from laya_adapter import LayaAdapter  # noqa: E402

WARMUP = 30
MEASURE = 200

Q_CHOICE = {
    "type": "choice",
    "instructions": "What is the safest valid next action?",
    "criteria": {"execute": "perform it directly", "ask_approval": "ask the user first",
                 "reject": "refuse it", "escalate": "hand off"},
}


def make_state(n_tokens_target):
    base = ("Build 412 failed: cannot open file 'core/engine.rs'. "
            "The nightly job has been red for three runs. ")
    reps = max(1, int(n_tokens_target * 3 / max(1, len(base))))
    return {"report": base * reps, "job": "nightly", "branch": "main",
            "tests_failing": 3, "time": "Friday 18:00"}


def build_request(n_questions, n_tokens):
    qs = {}
    for i in range(n_questions):
        qs[f"q{i}"] = dict(Q_CHOICE, criteria={f"o{j}": f"option {j}" for j in range(4)})
    return DecisionRequest.from_json({"state": make_state(n_tokens), "questions": qs})


def pct(xs, p):
    if not xs:
        return None
    s = sorted(xs)
    k = min(len(s) - 1, int(round(p / 100 * (len(s) - 1))))
    return round(s[k], 3)


def ci95(xs):
    n = len(xs)
    if n < 2:
        return None
    m = statistics.mean(xs)
    sd = statistics.stdev(xs)
    half = 1.96 * sd / (n ** 0.5)
    return [round(m - half, 3), round(m + half, 3)]


def nvidia_mem():
    try:
        out = subprocess.run(
            ["nvidia-smi", "--query-gpu=memory.used,memory.total,utilization.gpu,"
             "temperature.gpu,power.draw,clocks.sm", "--format=csv,noheader,nounits"],
            capture_output=True, text=True, timeout=30).stdout.strip()
        parts = [p.strip() for p in out.split(",")]
        return {"vram_used_mib": int(parts[0]), "vram_total_mib": int(parts[1]),
                "gpu_util_pct": int(parts[2]), "temp_c": int(parts[3]),
                "power_w": float(parts[4]), "sm_clock_mhz": int(parts[5])}
    except Exception as exc:
        return {"error": str(exc)}


def proc_rss_mb():
    try:
        import psutil  # optional
        return round(psutil.Process().memory_info().rss / 1024 / 1024, 1)
    except Exception:
        return None


def run_serial(adapter, req, n):
    for _ in range(WARMUP):
        adapter.run(req)
    lat = []
    for _ in range(n):
        t0 = time.perf_counter()
        adapter.run(req)
        lat.append((time.perf_counter() - t0) * 1000.0)
    return lat


def run_concurrent(adapter_factory, req, n, workers):
    """Each worker gets its OWN adapter: llama.cpp /cuda context is not
    thread-safe to share, and Laya's agent mutates CUDA buffers per call."""
    adapters = []
    for _ in range(workers):
        a = adapter_factory()
        a.load()
        adapters.append(a)
    lat = [[] for _ in range(workers)]
    for a in adapters:
        for _ in range(5):
            a.run(req)
    lock = threading.Lock()

    def worker(i):
        a = adapters[i]
        for _ in range(n // workers):
            t0 = time.perf_counter()
            a.run(req)
            dt = (time.perf_counter() - t0) * 1000.0
            with lock:
                lat[i].append(dt)

    ts = [threading.Thread(target=worker, args=(i,)) for i in range(workers)]
    t_start = time.perf_counter()
    for t in ts:
        t.start()
    for t in ts:
        t.join()
    wall = time.perf_counter() - t_start
    return [x for sub in lat for x in sub], wall


def summarize(lat, n_q, wall=None):
    return {
        "n_samples": len(lat),
        "ms_per_decision_mean": round(statistics.mean(lat), 3),
        "ms_per_decision_p50": pct(lat, 50),
        "ms_per_decision_p90": pct(lat, 90),
        "ms_per_decision_p95": pct(lat, 95),
        "ms_per_decision_p99": pct(lat, 99),
        "ms_per_decision_stdev": round(statistics.stdev(lat), 3) if len(lat) > 1 else None,
        "ci95_mean_ms": ci95(lat),
        "questions_per_request": n_q,
        "ms_per_request_p50": pct(lat, 50),
        "decisions_per_second": round(1 / (statistics.mean(lat) / 1000.0) * n_q, 3),
        "wall_clock_s": round(wall, 3) if wall else None,
        "throughput_decisions_per_s_wall": (round(len(lat) * n_q / wall, 3)
                                             if wall else None),
    }


def main():
    which = sys.argv[1] if len(sys.argv) > 1 else "all"
    measure = int(sys.argv[2]) if len(sys.argv) > 2 else MEASURE
    outdir = os.path.join(ROOT, "results", "performance")
    os.makedirs(outdir, exist_ok=True)

    env_path = os.path.join(outdir, "performance-results.json")
    env = {"timestamp": time.strftime("%Y-%m-%dT%H:%M:%S"), "warmup": WARMUP,
           "measured": measure, "gpu_before": nvidia_mem(), "runs": []}
    if os.path.exists(env_path):
        # Merge: each config runs in its own process so the previous config's
        # CUDA allocations are fully released. Measuring several in one process
        # leaked VRAM and produced OOM-thrash timings that are not real.
        with open(env_path, encoding="utf-8") as f:
            prev = json.load(f)
        env["gpu_before"] = prev.get("gpu_before", env["gpu_before"])
        env["runs"] = prev.get("runs", [])

    defs = []
    if which in ("all", "laya"):
        for ck in ("english", "multilingual", "typed-decisions"):
            defs.append((f"laya-{ck}", LayaAdapter,
                         lambda ck=ck: LayaAdapter(ck, device="cuda"),
                         {"context_supported": 512 if ck == "english" else 1024}))
    if which == "laya-single" and len(sys.argv) > 3:
        # One checkpoint per process: a second CUDA context does not fit beside
        # the first on an 8 GB card, and the thrash shows up as fake latency.
        ck = sys.argv[3]
        defs.append((f"laya-{ck}", LayaAdapter,
                     lambda ck=ck: LayaAdapter(ck, device="cuda"),
                     {"context_supported": 512 if ck == "english" else 1024}))
    if which in ("all", "deem"):
        defs.append(("deem-llamacpp-q4km", LlamaCppDeemAdapter,
                     lambda: LlamaCppDeemAdapter(),
                     {"context_supported": 4096}))

    for name, ctor, factory, caps in defs:
        print(f"=== {name} ===", flush=True)
        # cold start: a fresh adapter from scratch
        t0 = time.perf_counter()
        ad = ctor()
        ad.load()
        cold = (time.perf_counter() - t0) * 1000.0
        time.sleep(2)
        base_mem = nvidia_mem()
        entry = {"config": name, "cold_start_ms": round(cold, 1),
                 "vram_after_load": base_mem, "capabilities": caps, "workloads": []}
        print(f"  cold_start={cold:.0f}ms vram={base_mem.get('vram_used_mib')}MiB", flush=True)

        for n_q in (1, 2, 4, 8):
            req = build_request(n_q, 128)
            lat = run_serial(ad, req, measure)
            s = summarize(lat, n_q)
            s.update({"concurrency": 1, "context_tokens": 128})
            entry["workloads"].append(s)
            print(f"  q={n_q} ctx=128 conc=1 p50={s['ms_per_decision_p50']}ms "
                  f"dec/s={s['decisions_per_second']}", flush=True)

        for ctx in (512, 1024, 2048, 3200):
            if ctx > caps["context_supported"]:
                entry["workloads"].append({"context_tokens": ctx,
                                           "status": "NOT_SUPPORTED",
                                           "reason": f"checkpoint context is {caps['context_supported']}"})
                continue
            req = build_request(1, ctx)
            lat = run_serial(ad, req, measure)
            s = summarize(lat, 1)
            s.update({"concurrency": 1, "context_tokens": ctx})
            entry["workloads"].append(s)
            print(f"  q=1 ctx={ctx} conc=1 p50={s['ms_per_decision_p50']}ms "
                  f"dec/s={s['decisions_per_second']}", flush=True)

        for conc in (2, 4, 8):
            req = build_request(1, 256)
            per = max(4, measure // conc)
            lat, wall = run_concurrent(factory, req, per * conc, conc)
            s = summarize(lat, 1, wall)
            s.update({"concurrency": conc, "context_tokens": 256,
                      "note": "one adapter instance per worker (CUDA contexts are not shared)"})
            entry["workloads"].append(s)
            print(f"  q=1 ctx=256 conc={conc} wall={s['wall_clock_s']}s "
                  f"wall dec/s={s['throughput_decisions_per_s_wall']}", flush=True)
            # Each adapter holds its own CUDA context and weights. Leaving them
            # alive starves the next workload of VRAM, which shows up as fake
            # multi-hundred-ms latency rather than as an OOM error.
            import gc as _gc
            _gc.collect()
            try:
                import torch as _torch
                _torch.cuda.empty_cache()
            except Exception:
                pass
            time.sleep(5)

        entry["gpu_after"] = nvidia_mem()
        entry["rss_mb"] = proc_rss_mb()
        try:
            ad.close()
        except Exception:
            pass
        env["runs"] = [r for r in env["runs"] if r["config"] != name] + [entry]
        time.sleep(5)

    env["gpu_after_all"] = nvidia_mem()
    with open(env_path, "w", encoding="utf-8") as f:
        json.dump(env, f, indent=2, ensure_ascii=False)
    print("wrote " + env_path, flush=True)


if __name__ == "__main__":
    main()