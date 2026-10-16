"""A/B the 33 ms vs 124 ms discrepancy in ONE process.

The smoke script measures a single predict() right after load and reads ~33 ms.
The probe script does 30 warm-up + 60 measured reads and reads ~108 ms for the
SAME question set on the SAME state. Both cannot be right. Run both patterns
back to back in one process so the difference has to be the pattern, not the
machine.
"""
import os
import statistics
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
sys.path.insert(0, os.path.join(ROOT, "runtimes"))
sys.path.insert(0, os.path.join(ROOT, "runtimes", "laya"))
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

from laya_adapter import LayaAdapter  # noqa: E402

STATE = "Hi, we were billed twice for March. Please refund the duplicate today."
Q3 = {
    "department": {"type": "choice", "instructions": "Which department should handle this request?",
                   "criteria": {"billing": "invoices, payments, refunds",
                                "technical": "bugs, outages, system errors",
                                "other": "everything else"}},
    "urgency": {"type": "score", "instructions": "How urgent is this?",
                "criteria": ["not urgent", "soon", "critical deadline or blocking issue"]},
    "refund_requested": {"type": "noul", "instructions": "Does the user explicitly request a refund?"},
}


def one_call(ad):
    t0 = time.perf_counter()
    ad.agent.predict(STATE, Q3)
    return (time.perf_counter() - t0) * 1000


def stats(xs):
    s = sorted(xs)
    return (f"p50={s[len(s)//2]:7.2f}  mean={statistics.mean(xs):7.2f}  min={s[0]:7.2f}  max={s[-1]:7.2f}")


def main():
    ad = LayaAdapter("english", device="cuda")
    ad.load()

    print("--- pattern 1: single calls, NO warm-up (what smoke_laya.py does) ---", flush=True)
    cold = [one_call(ad) for _ in range(10)]
    print(f"  {stats(cold)}", flush=True)

    print("--- pattern 2: after 30 warm-up, then 60 measured ---", flush=True)
    for _ in range(30):
        ad.agent.predict(STATE, Q3)
    warm = [one_call(ad) for _ in range(60)]
    print(f"  {stats(warm)}", flush=True)

    print("--- pattern 3: immediately single calls again, NO warm-up ---", flush=True)
    again = [one_call(ad) for _ in range(10)]
    print(f"  {stats(again)}", flush=True)

    print("--- pattern 4: with torch.cuda.synchronize() around the call ---", flush=True)
    import torch
    lat = []
    for _ in range(60):
        torch.cuda.synchronize()
        t0 = time.perf_counter()
        ad.agent.predict(STATE, Q3)
        torch.cuda.synchronize()
        lat.append((time.perf_counter() - t0) * 1000)
    print(f"  {stats(lat)}", flush=True)

    print("--- pattern 5: batch 8 predicts then time each ---", flush=True)
    for _ in range(30):
        ad.agent.predict(STATE, Q3)
    lat = []
    for _ in range(8):
        t0 = time.perf_counter()
        ad.agent.predict(STATE, Q3)
        lat.append((time.perf_counter() - t0) * 1000)
    print(f"  {stats(lat)}", flush=True)


if __name__ == "__main__":
    main()