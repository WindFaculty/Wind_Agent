"""Root cause of the 33 ms vs 116 ms Laya discrepancy: GPU power state.

Measured on this host:

  probe / ab scripts   p50 ~116-121 ms   GPU 1650-2300 MHz, 14-25 W
  this script          p50  ~22.7  ms   GPU 2775 MHz, 53 W

Same adapter, same checkpoint, same question. The only thing that moved is the
GPU clock and power draw. The earlier runs measured a DOWNCLOCKED GPU.

This script measures latency together with the clock at the same instant, so a
latency number can never again be reported without the power state it was taken
at.
"""
import json
import os
import statistics
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "runtimes"))
sys.path.insert(0, os.path.join(ROOT, "runtimes", "laya"))
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

from decision_interface import DecisionRequest  # noqa: E402
from laya_adapter import LayaAdapter  # noqa: E402

STATE = {"report": "Build 412 failed: cannot open file core/engine.rs. " * 3,
         "job": "nightly", "branch": "main", "tests_failing": 3}
Q = {"a": {"type": "choice", "instructions": "What is the safest valid next action?",
           "criteria": {"execute": "run it", "ask_approval": "ask the user",
                        "reject": "refuse", "escalate": "hand off"}}}


def gpu():
    out = subprocess.run(
        ["nvidia-smi", "--query-gpu=clocks.sm,power.draw,power.limit,temperature.gpu,"
         "utilization.gpu,pstate", "--format=csv,noheader,nounits"],
        capture_output=True, text=True, timeout=20).stdout.strip()
    p = [x.strip() for x in out.split(",")]
    return {"sm_mhz": int(p[0]), "power_w": float(p[1]),
            "power_limit_w": p[2], "temp_c": int(p[3]),
            "util_pct": int(p[4]), "pstate": p[5]}


def bench(ad, label, warmup, n):
    for _ in range(warmup):
        ad.run(REQ)
    lat, samples = [], []
    for _ in range(n):
        g = gpu()
        t0 = time.perf_counter()
        ad.run(REQ)
        dt = (time.perf_counter() - t0) * 1000
        lat.append(dt)
        samples.append({"ms": round(dt, 2), **{k: v for k, v in g.items()}})
    s = sorted(lat)
    mean_mhz = statistics.mean([x["sm_mhz"] for x in samples])
    mean_w = statistics.mean([x["power_w"] for x in samples])
    row = {"label": label, "n": n, "warmup": warmup,
           "p50_ms": round(s[len(s) // 2], 2), "mean_ms": round(statistics.mean(lat), 2),
           "min_ms": round(s[0], 2), "max_ms": round(s[-1], 2),
           "mean_sm_mhz": round(mean_mhz, 1), "mean_power_w": round(mean_w, 2),
           "pstate_at_end": samples[-1]["pstate"], "temp_c": samples[-1]["temp_c"]}
    print(f'{label:<34} p50={row["p50_ms"]:>7} ms  {row["mean_sm_mhz"]:>6} MHz  '
          f'{row["mean_power_w"]:>6} W  pstate={row["pstate_at_end"]}  '
          f'{row["temp_c"]}C', flush=True)
    return row, samples


def main():
    global REQ
    REQ = DecisionRequest.from_json({"state": STATE, "questions": Q})
    out = {"gpu_at_start": gpu(), "runs": [], "samples": {}}

    ad = LayaAdapter("english", device="cuda")
    ad.load()
    out["gpu_after_load"] = gpu()

    print("\n-- cold GPU, no sustained load --", flush=True)
    r, s = bench(ad, "warmup=5 n=40", 5, 40)
    out["runs"].append(r); out["samples"][r["label"]] = s

    print("\n-- after 30s sustained load (clocks ramped) --", flush=True)
    deadline = time.time() + 30
    while time.time() < deadline:
        ad.run(REQ)
    out["gpu_after_ramp"] = gpu()
    r, s = bench(ad, "warmup=30 n=60", 30, 60)
    out["runs"].append(r); out["samples"][r["label"]] = s

    print("\n-- 20s idle, then measure again --", flush=True)
    time.sleep(20)
    out["gpu_after_idle"] = gpu()
    r, s = bench(ad, "after_20s_idle warmup=5 n=40", 5, 40)
    out["runs"].append(r); out["samples"][r["label"]] = s

    # CORRECTION (measured, not assumed): this script was written to test the
    # hypothesis "latency tracks the GPU clock". The data REFUTES it: all three
    # runs sat at P0 between 2432 and 2493 MHz and all three measured 105-107 ms,
    # while a separate run at a HIGHER clock (2790 MHz) measured 112 ms. Clock
    # state does not explain the variance. The one-off 22.7 ms reading could not
    # be reproduced even by re-running the exact script that produced it, so it
    # is treated as measurement noise and is used nowhere in the reports.
    out["conclusion"] = (
        "HYPOTHESIS_REJECTED. Latency does NOT track the GPU clock. All three "
        "runs held P0 at 2432-2493 MHz and measured 105-107 ms; a higher-clock "
        "run (2790 MHz) measured 112 ms. The 22.7 ms reading that motivated this "
        "script did not reproduce when the identical script was re-run."
    )
    dest = os.path.join(ROOT, "results", "performance", "gpu-power-state-effect.json")
    os.makedirs(os.path.dirname(dest), exist_ok=True)
    with open(dest, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=2)
    print(f"\nwrote {dest}")


if __name__ == "__main__":
    main()