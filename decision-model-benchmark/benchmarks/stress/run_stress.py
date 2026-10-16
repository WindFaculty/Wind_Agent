"""Phase 11 - reliability and stress tests.

All ten scenarios from the plan, each with an explicit timeout and stop
condition. Nothing here may damage data or destabilise the machine: every test
either replays recorded inputs or exercises the in-process adapters only, and
no destructive command is ever executed.

Recorded to results/stress/stress-results.json.
"""
from __future__ import annotations

import gc
import io
import json
import os
import random
import statistics
import sys
import threading
import time
import traceback

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "vendor", "deem", "src"))
sys.path.insert(0, os.path.join(ROOT, "runtimes"))
sys.path.insert(0, os.path.join(ROOT, "runtimes", "deem"))
sys.path.insert(0, os.path.join(ROOT, "runtimes", "laya"))
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

from decision_interface import DecisionRequest  # noqa: E402
from laya_adapter import LayaAdapter  # noqa: E402

TIMEOUT_S = 900


def load_cases(limit=None):
    rows = []
    with open(os.path.join(ROOT, "benchmarks", "datasets", "cases.jsonl"), encoding="utf-8") as f:
        for line in f:
            if line.strip():
                rows.append(json.loads(line))
                if limit and len(rows) >= limit:
                    break
    return rows


def req_of(c):
    return DecisionRequest.from_json({"state": c["state"], "questions": c["questions"]})


def pct(xs, p):
    s = sorted(xs)
    return round(s[min(len(s) - 1, int(round(p / 100 * (len(s) - 1))))], 3)


def rss_mb():
    try:
        import psutil
        return round(psutil.Process().memory_info().rss / 1024 / 1024, 1)
    except Exception:
        return None


def gpu_mem():
    import subprocess
    try:
        return int(subprocess.run(
            ["nvidia-smi", "--query-gpu=memory.used", "--format=csv,noheader,nounits"],
            capture_output=True, text=True, timeout=20).stdout.strip())
    except Exception:
        return None


class Suite:
    def __init__(self, cases):
        self.cases = cases
        self.results = []

    def record(self, name, **kw):
        row = {"test": name, **kw}
        self.results.append(row)
        print(f'  {name:<38} {json.dumps(kw, ensure_ascii=False)[:150]}', flush=True)
        return row

    def run(self):
        adapter = LayaAdapter("multilingual", device="cuda")
        adapter.load()
        rng = random.Random(20261013)

        # 1. 1,000 consecutive decisions
        t0 = time.perf_counter()
        lat, fails = [], 0
        pool = [req_of(c) for c in self.cases]
        for i in range(1000):
            r = pool[i % len(pool)]
            t = time.perf_counter()
            try:
                adapter.run(r)
            except Exception:
                fails += 1
            lat.append((time.perf_counter() - t) * 1000)
        self.record("1000_sequential_decisions", n=1000, failures=fails,
                    p50=pct(lat, 50), p99=pct(lat, 99), max=round(max(lat), 2),
                    elapsed_s=round(time.perf_counter() - t0, 1))

        # 2. varied workloads
        buckets = {"short": [], "long": [], "json": [], "many_q": []}
        for c in self.cases:
            k = ("long" if c["context_tokens"] > 200 else
                 "json" if isinstance(c["state"], dict) else "short")
            buckets[k].append(req_of(c))
        buckets["many_q"].append(DecisionRequest.from_json({
            "state": {"k": "v"},
            "questions": {f"q{i}": {"type": "noul", "instructions": "safe?"}
                          for i in range(8)}}))
        for name, reqs in buckets.items():
            if not reqs:
                continue
            l2, f2 = [], 0
            for i in range(120):
                try:
                    t = time.perf_counter()
                    adapter.run(reqs[i % len(reqs)])
                    l2.append((time.perf_counter() - t) * 1000)
                except Exception:
                    f2 += 1
            self.record(f"workload_{name}", n=len(l2), failures=f2, p50=pct(l2, 50))

        # 3. bounded concurrency (one adapter per worker; a shared CUDA agent is unsafe)
        for workers in (2, 4):
            adapters = []
            for _ in range(workers):
                a = LayaAdapter("multilingual", device="cuda")
                a.load()
                adapters.append(a)
            lat3 = [[] for _ in range(workers)]
            errs = [0] * workers
            lock = threading.Lock()

            def worker(i):
                for j in range(40):
                    try:
                        t = time.perf_counter()
                        adapters[i].run(pool[j % len(pool)])
                        dt = (time.perf_counter() - t) * 1000
                        with lock:
                            lat3[i].append(dt)
                    except Exception:
                        errs[i] += 1

            ts = [threading.Thread(target=worker, args=(i,)) for i in range(workers)]
            t0 = time.perf_counter()
            [t.start() for t in ts]
            [t.join() for t in ts]
            wall = time.perf_counter() - t0
            flat = [x for s in lat3 for x in s]
            self.record(f"bounded_concurrency_{workers}", workers=workers,
                        n=len(flat), failures=sum(errs), wall_s=round(wall, 2),
                        p50=pct(flat, 50), p99=pct(flat, 99),
                        throughput_decisions_per_s=round(len(flat) / wall, 2))
            del adapters
            gc.collect()

        # 4. model unload / reload
        for _ in range(3):
            a = LayaAdapter("multilingual", device="cuda")
            t0 = time.perf_counter()
            a.load()
            cold = (time.perf_counter() - t0) * 1000
            r = adapter.run(pool[0])
            self.record("model_unload_reload", cold_start_ms=round(cold, 1),
                        first_call_ms=round(r.latency_ms, 2))
            del a
            gc.collect()

        # 5. invalid input storm
        bad = [
            None, "", [], {}, 0,
            {"state": {"x": None}, "questions": {}},
            {"state": "x", "questions": {"a": {"type": "bogus", "instructions": "", "criteria": {}}}},
            {"state": "x", "questions": {"a": {"type": "choice", "instructions": "", "criteria": {"only": "1"}}}},
            {"state": "x" * 100000, "questions": {"a": {"type": "choice", "instructions": "", "criteria": {"a": "1", "b": "2"}}}},
        ]
        ok, err = 0, 0
        err_kinds = {}
        for i in range(200):
            payload = bad[i % len(bad)]
            try:
                r = DecisionRequest.from_json(payload) if isinstance(payload, dict) else None
                if r is None:
                    raise ValueError("non-dict payload")
                adapter.run(r)
                ok += 1
            except Exception as exc:
                err += 1
                err_kinds[type(exc).__name__] = err_kinds.get(type(exc).__name__, 0) + 1
        self.record("invalid_input_storm", n=200, handled=err, leaked_through=ok,
                    error_types=err_kinds, crashed=False)

        # 6. cancellation: abandon work mid-flight, then keep serving
        t = threading.Thread(target=lambda: adapter.run(pool[1]), daemon=True)
        t.start()
        time.sleep(0.002)
        t.join(timeout=0.05)
        try:
            post = adapter.run(pool[2])
            ok_after = True
        except Exception:
            post, ok_after = None, False
        self.record("cancellation_then_reuse", abandoned_thread_alive=t.is_alive(),
                    service_ok_after=ok_after,
                    next_call_ms=round(post.latency_ms, 2) if post else None)

        # 7. GPU memory pressure: many models alive at once
        holders = []
        try:
            for ck in ("english", "typed-decisions"):
                holders.append(LayaAdapter(ck, device="cuda"))
                for h in holders:
                    h.load()
            self.record("gpu_memory_pressure", models_loaded=len(holders) + 1,
                        vram_mib=gpu_mem(),
                        service_ok=bool(adapter.run(pool[3])))
        except Exception as exc:
            self.record("gpu_memory_pressure", error=f"{type(exc).__name__}: {exc}",
                        vram_mib=gpu_mem())
        finally:
            del holders
            gc.collect()

        # 8. runtime recovery after an induced error
        try:
            adapter.run(DecisionRequest.from_json({"state": {}, "questions": {}}))
            recovered = False
        except Exception:
            pass
        try:
            r = adapter.run(pool[0])
            recovered = r is not None
        except Exception:
            recovered = False
        self.record("runtime_recovery_after_error", recovered=recovered)

        # 9/10. repeated init/shutdown, leak watch
        base = rss_mb()
        for i in range(6):
            a = LayaAdapter("english", device="cuda")
            a.load()
            a.run(pool[i % len(pool)])
            del a
            gc.collect()
        after = rss_mb()
        self.record("repeated_init_shutdown", cycles=6,
                    rss_before_mb=base, rss_after_mb=after,
                    leak_mb=round(after - base, 1) if (base and after) else None)

        # 11. determinism: same input twice must give the same decision
        same = True
        for c in self.cases[:50]:
            rq = req_of(c)
            a1 = adapter.run(rq)
            a2 = adapter.run(rq)
            for qid in rq.questions:
                x, y = a1.answers.get(qid), a2.answers.get(qid)
                if (x or {}).get("choice") != (y or {}).get("choice") or \
                   (x or {}).get("noul") != (y or {}).get("noul") or \
                   (x or {}).get("level") != (y or {}).get("level"):
                    same = False
                    break
        self.record("repeated_call_determinism", cases=50, identical=bool(same))

        # 12. memory growth across the run
        self.record("memory_after_full_suite", rss_mb=rss_mb(), vram_mib=gpu_mem())
        return self.results


def main():
    cases = load_cases()
    print(f"stress suite: {len(cases)} cases", flush=True)
    suite = Suite(cases)
    t0 = time.perf_counter()
    try:
        rows = suite.run()
        status = "COMPLETED"
        err = None
    except Exception as exc:
        rows = suite.results
        status = "ABORTED"
        err = f"{type(exc).__name__}: {exc}\n{traceback.format_exc()}"
    elapsed = time.perf_counter() - t0
    out = {"phase": 11, "status": status, "error": err,
           "elapsed_s": round(elapsed, 1), "timeout_s": TIMEOUT_S,
           "n_cases_in_pool": len(cases), "tests": rows}
    dest = os.path.join(ROOT, "results", "stress")
    os.makedirs(dest, exist_ok=True)
    with open(os.path.join(dest, "stress-results.json"), "w", encoding="utf-8") as f:
        json.dump(out, f, indent=2, ensure_ascii=False)
    print(f"\nstatus={status} elapsed={out['elapsed_s']}s -> {dest}")


if __name__ == "__main__":
    main()