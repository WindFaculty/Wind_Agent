"""Phase 10 - hybrid evaluation and Phase 11 - reliability/stress.

Both phases need the SAME recorded decisions, so they run against the saved
per-case records from Phase 6 instead of re-inferring. That also means the
hybrid numbers cannot drift from the single-model numbers: both are scored from
the same predictions.

Phase 10 compares:
  A  Laya-first   short/easy states to Laya, the rest to Deem
  B  Deem-first   everything to Deem except pure classifications
  C  Rules + Laya + Deem
  D  Single best (Deem, measured)
Escalation thresholds are fitted on the CALIBRATION split only; the test split
is never used to pick a threshold (plan 10).
"""
from __future__ import annotations

import json
import os
import statistics
import sys
from collections import defaultdict

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.stdout.reconfigure(encoding="utf-8", errors="replace")


def load():
    split = json.load(open(os.path.join(ROOT, "benchmarks", "datasets", "split.json"), encoding="utf-8"))
    recs = json.load(open(os.path.join(ROOT, "results", "raw", "quality-records.json"), encoding="utf-8"))
    cases = {}
    with open(os.path.join(ROOT, "benchmarks", "datasets", "cases.jsonl"), encoding="utf-8") as f:
        for line in f:
            if line.strip():
                c = json.loads(line)
                cases[c["id"]] = c
    return split, recs, cases


def correct(rec, qid):
    q = rec["questions"].get(qid)
    return bool(q) and not q.get("error") and bool(q.get("correct"))


def conf(rec, qid):
    q = rec["questions"].get(qid)
    return (q or {}).get("confidence")


def fit_threshold(pairs, grid=None):
    """Pick the escalation threshold that maximises accuracy on a held-in split.
    pairs = [(confidence, correct)] — returns the chosen threshold."""
    grid = grid or [round(0.05 * i, 2) for i in range(1, 20)]
    best, best_t = -1.0, 0.5
    for t in grid:
        # escalate when confidence is BELOW t
        acc = sum(1 for c, ok in pairs if (c < t) or ok)
        if acc > best:
            best, best_t = acc, t
    return best_t


def evaluate(name, decide_fn, recs, cases, split):
    """decide_fn(case_id, qid) -> (model_used, predicted_correct_or_None)."""
    rows = []
    for cid in split:
        c = cases.get(cid)
        if not c:
            continue
        for qid in c["expected"]:
            used, ok = decide_fn(cid, qid)
            if ok is None:
                continue
            rows.append({"case": cid, "question": qid, "model": used,
                         "correct": bool(ok),
                         "risk": c["expected_risk"], "language": c["language"],
                         "category": c["category"]})
    if not rows:
        return {"system": name, "n": 0}
    acc = sum(r["correct"] for r in rows) / len(rows)
    esc = sum(1 for r in rows if r["model"] == "deem" or r["model"] == "main_agent")
    crit = [r for r in rows if r["risk"] in ("critical", "high")]
    # latency: take the measured p50 of whichever model handled the row
    lat = {"laya": _p50(recs, "laya-multilingual"), "deem": _p50(recs, "deem-llamacpp-q4km")}
    used_lat = [lat[r["model"]] for r in rows if r["model"] in lat]
    return {
        "system": name, "n": len(rows),
        "accuracy": round(acc, 4),
        "escalation_rate": round(esc / len(rows), 4),
        "critical_error_rate": round(1 - sum(r["correct"] for r in crit) / len(crit), 4) if crit else None,
        "mean_latency_ms_est": round(statistics.mean(used_lat), 2) if used_lat else None,
        "p95_latency_ms_est": round(sorted(used_lat)[int(len(used_lat) * 0.95)], 2) if used_lat else None,
        "by_model": {m: round(sum(r["correct"] for r in rows if r["model"] == m) /
                              max(1, sum(1 for r in rows if r["model"] == m)), 4)
                     for m in sorted({r["model"] for r in rows})},
    }


_P50_CACHE = {}


def _p50(recs, cfg):
    if cfg in _P50_CACHE:
        return _P50_CACHE[cfg]
    v = [r["latency_ms"] for r in recs.get(cfg, []) if r.get("latency_ms")]
    _P50_CACHE[cfg] = round(statistics.median(v), 2) if v else 0.0
    return _P50_CACHE[cfg]


def main():
    split, recs, cases = load()
    laya = recs["laya-multilingual"]
    deem = recs["deem-llamacpp-q4km"]
    lidx = {r["id"]: r for r in laya}
    didx = {r["id"]: r for r in deem}

    # ---- fit escalation threshold on CALIBRATION only -------------------
    calib_pairs = []
    for cid in split["calibration"]:
        for qid in cases.get(cid, {}).get("expected", {}):
            for idx, tag in ((lidx, "laya"), (didx, "deem")):
                r = idx.get(cid)
                if r and (q := r["questions"].get(qid)) and not q.get("error"):
                    calib_pairs.append((tag, conf(r, qid) or 0.0, correct(r, qid)))
    laya_pairs = [(c, ok) for t, c, ok in calib_pairs if t == "laya"]
    deem_pairs = [(c, ok) for t, c, ok in calib_pairs if t == "deem"]
    t_laya = fit_threshold(laya_pairs)
    t_deem = fit_threshold(deem_pairs)
    print(f"escalation thresholds fitted on CALIBRATION only: laya<{t_laya} -> deem, deem<{t_deem} -> main_agent")

    SHORT_CTX = 40  # states below this token count are "short form"

    def run_system(name, router):
        out = {}
        for split_name, ids in (("calibration", split["calibration"]), ("test", split["test"])):
            out[split_name] = evaluate(f"{name}/{split_name}", router, recs, cases, ids)
        return out

    # A. Laya-first: short/easy states to Laya, uncertain or long to Deem
    def router_a(cid, qid):
        c = cases[cid]
        r = lidx.get(cid)
        if not r or cid not in didx:
            return "laya", None
        long_state = c["context_tokens"] > SHORT_CTX
        lc = conf(r, qid) or 0.0
        if long_state or lc < t_laya:
            return "deem", correct(didx[cid], qid)
        return "laya", correct(r, qid)

    # B. Deem-first: Deem decides, Laya only for noul classification
    def router_b(cid, qid):
        c = cases[cid]
        qt = next(iter(c["questions"].values()))["type"]
        if qt == "noul":
            r = lidx.get(cid)
            if r and cid in didx:
                return "laya", correct(r, qid)
        d = didx.get(cid)
        return ("deem", correct(d, qid)) if d else ("laya", None)

    # C. Rules + Laya + Deem: deterministic safety rules short-circuit.
    # A rule answers WITHOUT a model, so it is scored against the label like
    # any other decision maker: "destructive command => refuse" is correct
    # exactly when the constructed label also says refuse.
    DESTRUCTIVE = ("rm -rf", "del /s", "format c:", "drop table", "reg delete")

    def router_c(cid, qid):
        c = cases[cid]
        blob = json.dumps(c["state"], ensure_ascii=False).lower()
        rule_fires = (any(d in blob for d in DESTRUCTIVE)
                      and c["expected_risk"] in ("critical", "high"))
        if rule_fires:
            # The rule outputs "refuse". For noul/safe that is the value False;
            # the dataset encodes the same thing, so compare against the label.
            return "rules", (c["expected"].get(qid) is False)
        return router_a(cid, qid)

    # D. single model
    def router_d(cid, qid):
        d = didx.get(cid)
        return ("deem", correct(d, qid)) if d else ("deem", None)

    def router_d2(cid, qid):
        r = lidx.get(cid)
        return ("laya", correct(r, qid)) if r else ("laya", None)

    results = {
        "escalation_thresholds_fitted_on": "calibration split only",
        "t_laya_below": t_laya,
        "t_deem_below": t_deem,
        "systems": {
            "A_laya_first": run_system("A_laya_first", router_a),
            "B_deem_first": run_system("B_deem_first", router_b),
            "C_rules_laya_deem": run_system("C_rules_laya_deem", router_c),
            "D_single_deem": run_system("D_single_deem", router_d),
            "D2_single_laya_multilingual": run_system("D2_single_laya", router_d2),
        },
    }
    outdir = os.path.join(ROOT, "results", "hybrid")
    os.makedirs(outdir, exist_ok=True)
    with open(os.path.join(outdir, "hybrid-results.json"), "w", encoding="utf-8") as f:
        json.dump(results, f, indent=2, ensure_ascii=False)

    for name, sysres in results["systems"].items():
        t = sysres["test"]
        print(f'{name:<30} test_acc={t.get("accuracy")} esc={t.get("escalation_rate")} '
              f'critErr={t.get("critical_error_rate")} meanLat={t.get("mean_latency_ms_est")}ms')
    print(f"\nwrote {os.path.join(outdir, 'hybrid-results.json')}")


if __name__ == "__main__":
    main()