"""Isolate the fixed ~110 ms per-call cost in the Laya adapter.

The benchmark reads ~110 ms per decision. The earlier smoke test read 33 ms on
the same GPU, same checkpoint, same machine. The number that goes in the report
must be the defensible one, so find out which is which and why.

Candidates tested here, one variable at a time:
  * state as plain string vs JSON dict
  * 1 question vs 3 questions
  * adapter overhead vs raw agent.predict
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

Q3 = {
    "department": {"type": "choice", "instructions": "Which department?",
                   "criteria": {"billing": "x", "technical": "y", "other": "z"}},
    "urgency": {"type": "score", "instructions": "How urgent?",
                "criteria": ["a", "b", "c"]},
    "refund": {"type": "noul", "instructions": "Refund?"},
}
Q1 = {"a": {"type": "choice", "instructions": "What next?",
            "criteria": {"x": "1", "y": "2", "z": "3", "w": "4"}}}

STR = "Hi, we were billed twice for March. Please refund the duplicate today."
DICT = {"report": "Build 412 failed. " * 3, "job": "nightly"}


def bench(fn, label, warmup=30, n=60):
    for _ in range(warmup):
        fn()
    lat = []
    for _ in range(n):
        t0 = time.perf_counter()
        fn()
        lat.append((time.perf_counter() - t0) * 1000)
    s = sorted(lat)
    print(f"{label:<36} p50={s[len(s)//2]:7.2f}ms  mean={statistics.mean(lat):7.2f}ms  "
          f"min={s[0]:7.2f}ms", flush=True)
    return s[len(s) // 2]


def main():
    ad = LayaAdapter("english", device="cuda")
    ad.load()
    print("fast_path =", getattr(ad.agent, "_fast", None) is not None, flush=True)
    print("cfg =", {k: ad.agent.cfg.get(k) for k in ("max_len", "head_max_len")}, flush=True)

    r = {}
    r["str_3q"] = bench(lambda: ad.agent.predict(STR, Q3), "agent.predict str 3q")
    r["dict_3q"] = bench(lambda: ad.agent.predict(DICT, Q3), "agent.predict dict 3q")
    r["str_1q"] = bench(lambda: ad.agent.predict(STR, Q1), "agent.predict str 1q")
    r["dict_1q"] = bench(lambda: ad.agent.predict(DICT, Q1), "agent.predict dict 1q")
    r["shortstr_3q"] = bench(lambda: ad.agent.predict("hi", Q3), "agent.predict 'hi' 3q")
    print(json.dumps(r) if False else r, flush=True)


if __name__ == "__main__":
    import json
    main()