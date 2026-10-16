"""Smoke test for the Laya official Python runtime (Phase 4)."""
import json
import os
import sys
import time

os.environ.setdefault("USE_TF", "0")
os.environ.setdefault("TOKENIZERS_PARALLELISM", "false")

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
MODELS = os.path.join(ROOT, "models")


def main():
    import torch
    import laya

    device = sys.argv[1] if len(sys.argv) > 1 else "cuda"
    ckpt = sys.argv[2] if len(sys.argv) > 2 else "english"

    out = {"device": device, "checkpoint": ckpt, "cases": [], "torch": torch.__version__}

    src = os.path.join(MODELS, "laya-" + ckpt)

    t0 = time.perf_counter()
    agent = laya.load(src, device=device)
    out["cold_load_s"] = round(time.perf_counter() - t0, 3)
    out["cfg"] = {k: agent.cfg.get(k) for k in ("max_len", "head_max_len") if k in agent.cfg}

    state_en = "Hi, we were billed twice for March. Please refund the duplicate today."
    state_vi = "Chào bạn, tôi bị tính phí hai lần cho tháng 3. Vui lòng hoàn tiền giao dịch trùng lặp hôm nay."

    questions = {
        "department": {
            "type": "choice",
            "instructions": "Which department should handle this request?",
            "criteria": {"billing": "invoices, payments, refunds",
                         "technical": "bugs, outages, system errors",
                         "other": "everything else"},
        },
        "urgency": {
            "type": "score",
            "instructions": "How urgent is this?",
            "criteria": ["not urgent", "soon", "critical deadline or blocking issue"],
        },
        "refund_requested": {
            "type": "noul",
            "instructions": "Does the user explicitly request a refund?",
        },
    }

    for name, state in (("en", state_en), ("vi", state_vi)):
        t0 = time.perf_counter()
        res = agent.predict(state, questions)
        dt = (time.perf_counter() - t0) * 1000
        out["cases"].append({
            "lang": name,
            "latency_ms": round(dt, 2),
            "answers": res.get("answers"),
            "keys": sorted(res.keys()),
        })
        print(json.dumps(out["cases"][-1], ensure_ascii=False, indent=2)[:2000])

    # A single measured call is NOT a latency measurement. Repeat enough to get
    # a distribution; the earlier 33 ms reading came from one un-warmed call and
    # does not survive repetition (see ab_state_vs_warmup.py).
    import statistics
    steady = []
    for _ in range(60):
        t0 = time.perf_counter()
        agent.predict(state_en, questions)
        steady.append((time.perf_counter() - t0) * 1000)
    steady.sort()
    out["steady_state_ms"] = {
        "n": len(steady),
        "p50": round(steady[len(steady) // 2], 2),
        "mean": round(statistics.mean(steady), 2),
        "min": round(steady[0], 2),
        "max": round(steady[-1], 2),
    }
    print("STEADY " + json.dumps(out["steady_state_ms"]), flush=True)
    print("SMOKE_OK " + json.dumps({k: out[k] for k in ("device", "checkpoint", "cold_load_s", "cfg")}, ensure_ascii=False))


if __name__ == "__main__":
    main()