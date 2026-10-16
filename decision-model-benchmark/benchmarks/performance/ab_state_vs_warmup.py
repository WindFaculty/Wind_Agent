"""Resolve the 37 ms vs 120 ms discrepancy: is it the STATE or the CALL COUNT?

smoke_laya.py reports 37 ms on its SECOND call (Vietnamese state, after one
English call). ab_laya_latency.py reports ~120 ms steady-state on repeated
English calls. This interleaves both states in one process, with and without
warm-up, so the variable is isolated rather than guessed at.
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

EN = "Hi, we were billed twice for March. Please refund the duplicate today."
VI = "Chào bạn, tôi bị tính phí hai lần cho tháng 3. Vui lòng hoàn tiền giao dịch trùng lặp hôm nay."
SHORT = "hi"

Q = {
    "department": {"type": "choice", "instructions": "Which department should handle this request?",
                   "criteria": {"billing": "invoices, payments, refunds",
                                "technical": "bugs, outages, system errors",
                                "other": "everything else"}},
    "urgency": {"type": "score", "instructions": "How urgent is this?",
                "criteria": ["not urgent", "soon", "critical deadline or blocking issue"]},
    "refund_requested": {"type": "noul", "instructions": "Does the user explicitly request a refund?"},
}


def gpu():
    import subprocess
    return subprocess.run(
        ["nvidia-smi", "--query-gpu=clocks.sm,power.draw,temperature.gpu",
         "--format=csv,noheader,nounits"],
        capture_output=True, text=True, timeout=20).stdout.strip()


def run(ad, state, n):
    lat = []
    for _ in range(n):
        t0 = time.perf_counter()
        ad.agent.predict(state, Q)
        lat.append((time.perf_counter() - t0) * 1000)
    return lat


def show(label, lat):
    s = sorted(lat)
    print(f"{label:<44} p50={s[len(s)//2]:7.2f}  mean={statistics.mean(lat):7.2f}  "
          f"min={s[0]:7.2f}  max={s[-1]:7.2f}   [{gpu()}]", flush=True)


def main():
    ad = LayaAdapter("english", device="cuda")
    ad.load()
    print(f"gpu at load: {gpu()}", flush=True)

    print("\n--- interleaved, 1 call each, no warm-up (smoke pattern) ---", flush=True)
    for i in range(4):
        show(f"round{i} EN", run(ad, EN, 1))
        show(f"round{i} VI", run(ad, VI, 1))

    print("\n--- 40 calls each, fully warm ---", flush=True)
    run(ad, EN, 40)
    run(ad, VI, 40)
    show("EN steady-state", run(ad, EN, 60))
    show("VI steady-state", run(ad, VI, 60))
    show("SHORT steady-state", run(ad, SHORT, 60))
    show("EN steady-state (again)", run(ad, EN, 60))

    print("\n--- pinned to max performance? ---", flush=True)
    print(f"gpu now: {gpu()}", flush=True)


if __name__ == "__main__":
    main()