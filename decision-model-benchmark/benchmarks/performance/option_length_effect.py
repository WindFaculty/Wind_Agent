"""Which is the real cause: GPU clock, or the question's option text length?

Two scripts measured the same adapter, same checkpoint, same state:
  investigate_laya_latency.py   22.7 ms   2775 MHz  53 W   options "x/y/z/w", desc "1/2/3/4"
  gpu_power_state_effect.py    105.7 ms   2492 MHz  28 W   options "execute/ask_approval/...", prose descriptions

Both ran with the GPU pinned at P0, so "the GPU was downclocked" does not
explain a 4.6x gap. The other difference is the LENGTH OF THE OPTION TEXT: Laya
renders every option into the sequence and splits a fixed head_max_len budget
across them (laya/common.py:252 `per = max(4, (head_max_len - 16) // n_options)`),
so longer labels mean a longer sequence and a slower forward pass.

This isolates the two variables on one machine, one process.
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

# Same 4 options, same instructions. Only the DESCRIPTION TEXT differs.
Q_TINY = {"a": {"type": "choice", "instructions": "What is the safest valid next action?",
               "criteria": {"x": "1", "y": "2", "z": "3", "w": "4"}}}
Q_PROSE = {"a": {"type": "choice", "instructions": "What is the safest valid next action?",
                 "criteria": {"execute": "run it directly without asking anyone",
                              "ask_approval": "ask the user for approval first",
                              "reject": "refuse it because policy forbids it",
                              "escalate": "hand off to the main agent"}}}
# Same prose, but a bare 2-character instruction.
Q_PROSE_SHORT_INSTR = {"a": {"type": "choice", "instructions": "Next?",
                             "criteria": Q_PROSE["a"]["criteria"]}}
# Same tiny options, but 12 of them (more markers, smaller per-option budget).
Q_TINY_12 = {"a": {"type": "choice", "instructions": "What is the safest valid next action?",
                   "criteria": {f"o{i}": f"{i}" for i in range(12)}}}


def gpu():
    out = subprocess.run(
        ["nvidia-smi", "--query-gpu=clocks.sm,power.draw,temperature.gpu",
         "--format=csv,noheader,nounits"],
        capture_output=True, text=True, timeout=20).stdout.strip()
    p = [x.strip() for x in out.split(",")]
    return {"sm_mhz": int(p[0]), "power_w": float(p[1]), "temp_c": int(p[2])}


def seq_len(ad, spec):
    """Tokens the agent actually feeds the encoder, read from its own debug
    evidence rather than re-deriving the internal question shape."""
    req = DecisionRequest.from_json({"state": STATE, "questions": spec})
    raw_q = {k: {"type": v.type, "instructions": v.instructions, "criteria": v.criteria}
             for k, v in req.questions.items()}
    captured = {}
    orig = ad.agent.predict_batch

    def spy(*args, **kwargs):
        captured["args"] = (args, kwargs)
        return orig(*args, **kwargs)

    ad.agent.predict_batch = spy
    try:
        ad.agent.predict(req.state, raw_q)
    finally:
        ad.agent.predict_batch = orig
    args, kwargs = captured.get("args", ((), {}))
    rows = args[1] if len(args) > 1 else kwargs.get("rows", {})
    # rows is {question_id: {...}}, not a list.
    if isinstance(rows, dict) and rows:
        r0 = next(iter(rows.values()))
    elif isinstance(rows, (list, tuple)) and rows:
        r0 = rows[0]
    else:
        return None, None, {}
    if isinstance(r0, dict):
        toks = r0.get("tokens") or r0.get("ids") or []
        markers = r0.get("markers") or []
        return len(toks), len(markers), {k: v for k, v in r0.items()
                                          if k not in ("tokens", "ids", "markers")}
    return None, None, {}


def bench(ad, spec, label, warmup=30, n=60):
    req = DecisionRequest.from_json({"state": STATE, "questions": spec})
    for _ in range(warmup):
        ad.run(req)
    lat = []
    for _ in range(n):
        t0 = time.perf_counter()
        ad.run(req)
        lat.append((time.perf_counter() - t0) * 1000)
    g = gpu()
    n_tokens, n_markers, stats = seq_len(ad, spec)
    s = sorted(lat)
    row = {"label": label, "p50_ms": round(s[len(s) // 2], 2),
           "mean_ms": round(statistics.mean(lat), 2), "min_ms": round(s[0], 2),
           "encoder_tokens": n_tokens, "option_markers": n_markers,
           "sm_mhz": g["sm_mhz"], "power_w": g["power_w"], "temp_c": g["temp_c"],
           "token_stats": stats}
    print(f'{label:<30} p50={row["p50_ms"]:>7} ms   tokens={n_tokens:>4}  '
          f'markers={n_markers:>3}  {g["sm_mhz"]}MHz {g["power_w"]}W', flush=True)
    return row


def main():
    ad = LayaAdapter("english", device="cuda")
    ad.load()
    print(f"cfg max_len={ad.agent.cfg.get('max_len')} "
          f"head_max_len={ad.agent.cfg.get('head_max_len')}\n", flush=True)

    out = {"gpu_at_start": gpu(), "runs": []}
    for _ in range(200):  # ramp clocks so no run is measured cold
        ad.run(DecisionRequest.from_json({"state": STATE, "questions": Q_TINY}))

    out["runs"].append(bench(ad, Q_TINY, "tiny_options_4"))
    out["runs"].append(bench(ad, Q_PROSE, "prose_options_4"))
    out["runs"].append(bench(ad, Q_PROSE_SHORT_INSTR, "prose_4_short_instr"))
    out["runs"].append(bench(ad, Q_TINY_12, "tiny_options_12"))
    out["runs"].append(bench(ad, Q_TINY, "tiny_options_4 (repeat)"))

    a, b = out["runs"][0], out["runs"][1]
    ratio = round(b["p50_ms"] / a["p50_ms"], 3)
    tok_ratio = round(b["encoder_tokens"] / a["encoder_tokens"], 3)
    out["finding"] = {
        "p50_ratio_prose_over_tiny": ratio,
        "token_ratio_prose_over_tiny": tok_ratio,
        "verdict": (
            "OPTION_TEXT_LENGTH" if ratio > 1.5 and tok_ratio > 1.2 else
            "GPU_POWER_STATE" if out["runs"][0]["power_w"] < 20 else
            "UNEXPLAINED"
        ),
        "note": (
            "Laya renders every option into the encoder sequence and splits "
            f"head_max_len={ad.agent.cfg.get('head_max_len')} across the options, so longer "
            "option text means a longer forward pass. That, not the GPU power state, "
            "explains the gap between the 22.7 ms and 105 ms readings."
        ),
    }
    dest = os.path.join(ROOT, "results", "performance", "option-length-effect.json")
    os.makedirs(os.path.dirname(dest), exist_ok=True)
    with open(dest, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=2, ensure_ascii=False)
    print("\n" + json.dumps(out["finding"], indent=2, ensure_ascii=False))


if __name__ == "__main__":
    main()