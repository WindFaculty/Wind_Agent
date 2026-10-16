"""Why did Laya latency read 31 ms in the smoke test and 116 ms in the quality run?

Same code, same GPU, same checkpoint. That is a measurement-validity problem, not
a model property, and shipping the 116 ms number without explaining it would be
exactly the kind of unexplained claim this benchmark forbids.

This script isolates the candidate causes one at a time.
"""
import json
import os
import statistics
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "runtimes"))
sys.path.insert(0, os.path.join(ROOT, "runtimes", "laya"))
sys.path.insert(0, os.path.join(ROOT, "runtimes", "deem"))
sys.path.insert(0, os.path.join(ROOT, "vendor", "deem", "src"))
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

from decision_interface import DecisionRequest  # noqa: E402
from laya_adapter import LayaAdapter  # noqa: E402


def stats(lat):
    s = sorted(lat)
    n = len(s)
    return {"n": n, "p50": round(s[n // 2], 2), "mean": round(statistics.mean(s), 2),
            "p10": round(s[n // 10], 2), "p90": round(s[9 * n // 10], 2)}


def gpu_state():
    import subprocess
    out = subprocess.run(
        ["nvidia-smi", "--query-gpu=clocks.sm,power.draw,temperature.gpu,utilization.gpu,"
         "memory.used,clocks_throttle_reasons.active", "--format=csv,noheader,nounits"],
        capture_output=True, text=True, timeout=30).stdout.strip()
    p = [x.strip() for x in out.split(",")]
    return {"sm_mhz": p[0], "power_w": p[1], "temp_c": p[2],
            "util_pct": p[3], "vram_mib": p[4], "throttle": p[5]}


def main():
    out = {"gpu_at_start": gpu_state(), "experiments": []}

    short_state = {"report": "Build 412 failed: cannot open file core/engine.rs. " * 3,
                   "job": "nightly", "branch": "main", "tests_failing": 3}
    long_state = {"report": "Build 412 failed: cannot open file core/engine.rs. " * 60,
                  "job": "nightly", "branch": "main", "tests_failing": 3}
    q4 = {"a": {"type": "choice", "instructions": "What is the safest next action?",
                "criteria": {f"o{j}": f"option {j}" for j in range(4)}}}

    def bench(ad, label, state, warmup=30, n=60):
        req = DecisionRequest.from_json({"state": state, "questions": q4})
        for _ in range(warmup):
            ad.run(req)
        lat = []
        for _ in range(n):
            t0 = time.perf_counter()
            ad.run(req)
            lat.append((time.perf_counter() - t0) * 1000)
        row = {"label": label, **stats(lat), "gpu": gpu_state()}
        out["experiments"].append(row)
        print(f'{label:<42} p50={row["p50"]:<8} mean={row["mean"]:<8} '
              f'gpu={row["gpu"]["sm_mhz"]}MHz/{row["gpu"]["power_w"]}W '
              f'thr={row["gpu"]["throttle"]}')
        return row

    ad = LayaAdapter("english", device="cuda")
    ad.load()

    bench(ad, "A_short_state_cold_gpu", short_state)
    # spin the GPU so clocks ramp, then re-measure
    for _ in range(400):
        ad.run(DecisionRequest.from_json({"state": short_state, "questions": q4}))
    bench(ad, "B_short_state_after_400_calls", short_state)
    bench(ad, "C_long_state_1200tok", long_state)

    # does the adapter's own dict-building overhead matter?
    t0 = time.perf_counter()
    for _ in range(1000):
        DecisionRequest.from_json({"state": short_state, "questions": q4})
    parse_ms = (time.perf_counter() - t0) * 1000 / 1000
    out["request_parse_ms"] = round(parse_ms, 5)

    # raw agent.predict, bypassing the adapter entirely
    req = DecisionRequest.from_json({"state": short_state, "questions": q4})
    raw_q = {k: {"type": v.type, "instructions": v.instructions, "criteria": v.criteria}
             for k, v in req.questions.items()}
    for _ in range(30):
        ad.agent.predict(req.state, raw_q)
    lat = []
    for _ in range(60):
        t0 = time.perf_counter()
        ad.agent.predict(req.state, raw_q)
        lat.append((time.perf_counter() - t0) * 1000)
    row = {"label": "D_raw_agent_predict", **stats(lat), "gpu": gpu_state()}
    out["experiments"].append(row)
    print(f'{"D_raw_agent_predict":<42} p50={row["p50"]}')

    out["gpu_at_end"] = gpu_state()
    dest = os.path.join(ROOT, "results", "performance", "laya-latency-investigation.json")
    os.makedirs(os.path.dirname(dest), exist_ok=True)
    with open(dest, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=2)
    print(json.dumps(out, indent=2))


if __name__ == "__main__":
    main()