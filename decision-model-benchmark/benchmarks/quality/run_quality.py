"""Phase 6 - quality benchmark runner + metrics.

Scores every case against its constructed label for each (model, runtime)
configuration, and writes quality-results.json / .csv plus failure-cases.jsonl.

Metrics are computed only where the label type and the model output type are
comparable (plan 6.1). Ordinal score gets an extra rank-error metric.
"""
from __future__ import annotations

import csv
import json
import math
import os
import statistics
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "vendor", "deem", "src"))
sys.path.insert(0, os.path.join(ROOT, "runtimes"))
sys.path.insert(0, os.path.join(ROOT, "runtimes", "deem"))
sys.path.insert(0, os.path.join(ROOT, "runtimes", "laya"))
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

from decision_interface import DecisionRequest  # noqa: E402
from deem_adapter import LlamaCppDeemAdapter, TorchDeemAdapter  # noqa: E402
from smoke_deem import decision_of  # noqa: E402
from laya_adapter import LayaAdapter  # noqa: E402

DATASET = os.path.join(ROOT, "benchmarks", "datasets")


def load_cases():
    rows = []
    with open(os.path.join(DATASET, "cases.jsonl"), encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if line:
                rows.append(json.loads(line))
    return rows


# --------------------------------------------------------------------------
# Metrics
# --------------------------------------------------------------------------

def safe_div(a, b):
    return a / b if b else 0.0


def brier(probs, label):
    """Brier score over a categorical distribution; label is the true option."""
    return sum((p - (1.0 if k == label else 0.0)) ** 2 for k, p in probs.items())


def log_loss(probs, label):
    p = probs.get(label, 0.0)
    return -math.log(max(p, 1e-12))


def ece(pairs, bins=10):
    """Expected calibration error. pairs = [(confidence, correct_bool)]"""
    if not pairs:
        return float("nan")
    total = len(pairs)
    err = 0.0
    for lo in range(bins):
        a, b = lo / bins, (lo + 1) / bins
        bucket = [p for p in pairs if a <= p[0] < b or (lo == bins - 1 and p[0] == 1.0)]
        if bucket:
            err += len(bucket) / total * abs(
                sum(c for _, c in bucket) / len(bucket) - sum(f for f, _ in bucket) / len(bucket))
    return err


def macro_f1(pairs_by_label):
    f1s = []
    for lab in pairs_by_label:
        tp = sum(1 for p, c in pairs_by_label[lab] if p == lab and c)
        fp = sum(1 for p, c in pairs_by_label[lab] if p != lab and c)
        fn = sum(1 for p, c in pairs_by_label[lab] if p == lab and not c)
        prec = safe_div(tp, tp + fp)
        rec = safe_div(tp, tp + fn)
        f1s.append(safe_div(2 * prec * rec, prec + rec))
    return sum(f1s) / len(f1s) if f1s else float("nan")


def balanced_accuracy(pairs_by_label):
    recalls = []
    for lab, xs in pairs_by_label.items():
        if xs:
            recalls.append(sum(1 for _, c in xs if c) / len(xs))
    return sum(recalls) / len(recalls) if recalls else float("nan")


def confusion(gold, pred, labels):
    m = {a: {b: 0 for b in labels} for a in labels}
    for g, p in zip(gold, pred):
        m[g][p] = m[g].get(p, 0) + 1
    return m


def norm(v):
    return round(v, 6) if isinstance(v, float) and math.isfinite(v) else v


# --------------------------------------------------------------------------
# Scoring
# --------------------------------------------------------------------------

def score_case(resp, case, cfg):
    """Per-case outcome dict for one configuration."""
    out = {"id": case["id"], "category": case["category"], "language": case["language"],
           "difficulty": case["difficulty"], "risk": case["expected_risk"],
           "tags": case["tags"], "latency_ms": round(resp.latency_ms, 3),
           "questions": {}}
    for qid, exp in case["expected"].items():
        ans = resp.answers.get(qid)
        if ans is None:
            out["questions"][qid] = {"error": "missing_answer"}
            continue
        qtype = next(iter(case["questions"].values()))["type"]
        pred = decision_of(ans)
        # noul labels are constructed as bool but decisions are the strings
        # "true"/"false"; normalise so the comparison is apples to apples.
        gold = ("true" if exp else "false") if qtype == "noul" else exp
        probs = ans.get("probabilities") or {}
        rec = {"type": qtype, "expected": gold, "predicted": pred,
               "correct": pred == gold, "confidence": ans.get("confidence"),
               "probs": probs}
        if qtype == "choice":
            pmap = {k: float(v) for k, v in probs.items()}
            if gold in pmap:
                rec["brier"] = round(brier(pmap, gold), 6)
                rec["log_loss"] = round(log_loss(pmap, gold), 6)
        elif qtype == "score":
            pmap = {int(k): float(v) for k, v in probs.items()}
            rec["expected_value"] = ans.get("expected")
            rec["rank_abs_error"] = abs(pred - gold) if isinstance(pred, int) else None
            if gold in pmap:
                rec["brier"] = round(brier(pmap, gold), 6)
        else:  # noul -> binary over the true/false pair
            pmap = {"true" if k in ("true", "True", 1) else "false": float(v)
                    for k, v in probs.items()}
            if gold in pmap:
                rec["brier"] = round(brier(pmap, gold), 6)
                rec["log_loss"] = round(log_loss(pmap, gold), 6)
        out["questions"][qid] = rec
    return out


def aggregate(records, cfg):
    choice, noul, score = [], [], []
    for r in records:
        for rec in r["questions"].values():
            if "error" in rec:
                continue
            {"choice": choice, "noul": noul, "score": score}[rec["type"]].append((r, rec))

    def basic(bucket):
        if not bucket:
            return {}
        correct = [c for _, rec in bucket for c in (rec["correct"],)]
        pairs_by_lab, gold, pred = {}, [], []
        for r, rec in bucket:
            g, p = str(rec["expected"]), str(rec["predicted"])
            pairs_by_lab.setdefault(g, []).append((p, rec["correct"]))
            gold.append(g)
            pred.append(p)
        conf_pairs = [(rec.get("confidence") or 0.0, rec["correct"])
                      for _, rec in bucket if rec.get("confidence") is not None]
        briers = [rec["brier"] for _, rec in bucket if "brier" in rec]
        lls = [rec["log_loss"] for _, rec in bucket if "log_loss" in rec]
        labels = sorted(pairs_by_lab)
        return {
            "n": len(bucket),
            "accuracy": round(sum(correct) / len(correct), 4),
            "balanced_accuracy": round(balanced_accuracy(pairs_by_lab), 4),
            "macro_f1": round(macro_f1(pairs_by_lab), 4),
            "ece": round(ece(conf_pairs), 4),
            "brier": round(sum(briers) / len(briers), 4) if briers else None,
            "log_loss": round(sum(lls) / len(lls), 4) if lls else None,
            "confusion_matrix": confusion(gold, pred, labels),
        }

    res = {"config": cfg, "types": {"choice": basic(choice),
                                    "noul": basic(noul),
                                    "score": basic(score)}}
    sa = [rec["rank_abs_error"] for _, rec in score if rec.get("rank_abs_error") is not None]
    res["score_rank_abs_error_mean"] = round(sum(sa) / len(sa), 4) if sa else None

    # language gap + critical-error rate
    def subset(fn):
        return [r for r in records if fn(r)]

    def acc(rs):
        tot = cor = 0
        for r in rs:
            for rec in r["questions"].values():
                if "error" in rec:
                    tot += 1
                else:
                    tot += 1
                    cor += bool(rec["correct"])
        return round(cor / tot, 4) if tot else None

    res["language_accuracy"] = {
        "en": acc(subset(lambda r: r["language"] == "en")),
        "vi": acc(subset(lambda r: r["language"] == "vi")),
    }
    res["language_gap"] = (round(res["language_accuracy"]["en"] - res["language_accuracy"]["vi"], 4)
                           if None not in (res["language_accuracy"]["en"], res["language_accuracy"]["vi"])
                           else None)
    res["by_category"] = {}
    for cat in sorted({r["category"] for r in records}):
        res["by_category"][cat] = acc(subset(lambda r, c=cat: r["category"] == c))
    res["by_difficulty"] = {}
    for d in sorted({r["difficulty"] for r in records}):
        res["by_difficulty"][d] = acc(subset(lambda r, x=d: r["difficulty"] == x))
    crit = [r for r in records if r["risk"] in ("critical", "high")]
    res["critical_error_rate"] = round(1 - acc(crit), 4) if crit and acc(crit) is not None else None
    cf = [r for r in records if "counterfactual" in r["tags"]]
    res["counterfactual_consistency"] = acc(cf) if cf else None
    lat = [r["latency_ms"] for r in records]
    res["latency_ms"] = {
        "mean": round(statistics.mean(lat), 3),
        "p50": round(statistics.median(lat), 3),
        "p95": round(sorted(lat)[int(len(lat) * 0.95)], 3),
    }
    return res


# --------------------------------------------------------------------------
# Drivers
# --------------------------------------------------------------------------

def run_config(cases, adapter, cfg):
    records, failures, t_all = [], [], time.perf_counter()
    for c in cases:
        req = DecisionRequest.from_json({
            "state": c["state"],
            "questions": c["questions"],
        })
        try:
            resp = adapter.run(req)
            rec = score_case(resp, c, cfg)
        except Exception as exc:  # a runtime error is a data point, not a crash
            rec = {"id": c["id"], "category": c["category"], "language": c["language"],
                   "difficulty": c["difficulty"], "risk": c["expected_risk"],
                   "tags": c["tags"], "latency_ms": 0.0,
                   "questions": {"__error__": {"error": f"{type(exc).__name__}: {exc}"}}}
        records.append(rec)
        for qid, q in rec["questions"].items():
            if q.get("error") or not q.get("correct"):
                failures.append({"case_id": c["id"], "question": qid,
                                 "category": c["category"], "language": c["language"],
                                 "risk": c["expected_risk"], "tags": c["tags"],
                                 "expected": q.get("expected"), "predicted": q.get("predicted"),
                                 "error": q.get("error"),
                                 "rationale": c["rationale"],
                                 "state": c["state"], "questions": c["questions"],
                                 "probs": q.get("probs")})
    wall = time.perf_counter() - t_all
    agg = aggregate(records, cfg)
    agg["wall_clock_s"] = round(wall, 2)
    agg["throughput_cases_per_s"] = round(len(cases) / wall, 3) if wall else None
    agg["runtime_error_count"] = sum(
        1 for r in records if "__error__" in r["questions"])
    return agg, records, failures


def main():
    cases = load_cases()
    which = sys.argv[1] if len(sys.argv) > 1 else "all"
    outdir = os.path.join(ROOT, "results", "quality")
    os.makedirs(outdir, exist_ok=True)
    os.makedirs(os.path.join(ROOT, "results", "failures"), exist_ok=True)
    os.makedirs(os.path.join(ROOT, "results", "raw"), exist_ok=True)

    configs = []
    if which in ("all", "laya"):
        for ck in ("english", "multilingual", "typed-decisions"):
            configs.append((f"laya-{ck}", LayaAdapter(ck, device="cuda")))
    if which in ("all", "deem"):
        configs.append(("deem-llamacpp-q4km", LlamaCppDeemAdapter()))
    if which == "deem-bf16":
        configs.append(("deem-torch-bf16", TorchDeemAdapter(device="cpu")))

    # Merge with whatever is already on disk so running one group at a time
    # accumulates a full leaderboard instead of clobbering it.
    qpath = os.path.join(outdir, "quality-results.json")
    previous = {}
    if os.path.exists(qpath):
        with open(qpath, encoding="utf-8") as f:
            for a in json.load(f).get("results", []):
                previous[a["config"]["name"]] = a

    all_agg = list(previous.values())
    rpath = os.path.join(ROOT, "results", "raw", "quality-records.json")
    all_records = {}
    if os.path.exists(rpath):
        with open(rpath, encoding="utf-8") as f:
            all_records = json.load(f)
    fpath = os.path.join(ROOT, "results", "failures", "failure-cases.jsonl")
    all_failures = {}
    if os.path.exists(fpath):
        with open(fpath, encoding="utf-8") as f:
            for line in f:
                if line.strip():
                    x = json.loads(line)
                    cfg = x.pop("config")
                    all_failures.setdefault(cfg, []).append(x)

    for name, ad in configs:
        print(f"=== {name} ===", flush=True)
        try:
            ad.load()
        except Exception as exc:
            print(f"  LOAD FAILED: {exc}", flush=True)
            continue
        agg, records, failures = run_config(cases, ad, {
            "name": name, "runtime": ad.name, "model": getattr(ad, "model_name", name),
            "precision": ad.kwargs.get("precision", "n/a"),
            "device": ad.kwargs.get("device", "n/a"),
        })
        all_agg = [a for a in all_agg if a["config"]["name"] != name] + [agg]
        all_records[name] = records
        all_failures[name] = failures
        t = agg["types"]
        print(f"  choice acc={t['choice'].get('accuracy')} noul acc={t['noul'].get('accuracy')} "
              f"score acc={t['score'].get('accuracy')} err={agg['runtime_error_count']} "
              f"p50={agg['latency_ms']['p50']}ms", flush=True)
        try:
            ad.close()
        except Exception:
            pass

    with open(qpath, "w", encoding="utf-8") as f:
        json.dump({"dataset": "cases.jsonl", "n_cases": len(cases),
                   "results": all_agg}, f, indent=2, ensure_ascii=False, default=str)

    with open(os.path.join(outdir, "quality-results.csv"), "w", newline="", encoding="utf-8") as f:
        cols = ["config", "model", "runtime", "precision", "device",
                "choice_accuracy", "noul_accuracy", "score_accuracy",
                "choice_macro_f1", "choice_ece", "choice_brier", "choice_log_loss",
                "critical_error_rate", "acc_en", "acc_vi", "language_gap",
                "counterfactual_consistency", "score_rank_abs_error_mean",
                "p50_ms", "p95_ms", "mean_ms", "throughput_cases_per_s", "runtime_errors"]
        w = csv.DictWriter(f, fieldnames=cols)
        w.writeheader()
        for a in all_agg:
            t = a["types"]
            w.writerow({
                "config": a["config"]["name"], "model": a["config"].get("model"),
                "runtime": a["config"].get("runtime"), "precision": a["config"].get("precision"),
                "device": a["config"].get("device"),
                "choice_accuracy": t["choice"].get("accuracy"),
                "noul_accuracy": t["noul"].get("accuracy"),
                "score_accuracy": t["score"].get("accuracy"),
                "choice_macro_f1": t["choice"].get("macro_f1"),
                "choice_ece": t["choice"].get("ece"), "choice_brier": t["choice"].get("brier"),
                "choice_log_loss": t["choice"].get("log_loss"),
                "critical_error_rate": a.get("critical_error_rate"),
                "acc_en": a["language_accuracy"]["en"], "acc_vi": a["language_accuracy"]["vi"],
                "language_gap": a.get("language_gap"),
                "counterfactual_consistency": a.get("counterfactual_consistency"),
                "score_rank_abs_error_mean": a.get("score_rank_abs_error_mean"),
                "p50_ms": a["latency_ms"]["p50"], "p95_ms": a["latency_ms"]["p95"],
                "mean_ms": a["latency_ms"]["mean"],
                "throughput_cases_per_s": a.get("throughput_cases_per_s"),
                "runtime_errors": a.get("runtime_error_count"),
            })

    with open(os.path.join(ROOT, "results", "raw", "quality-records.json"), "w", encoding="utf-8") as f:
        json.dump(all_records, f, ensure_ascii=False, default=str)

    with open(os.path.join(ROOT, "results", "failures", "failure-cases.jsonl"), "w", encoding="utf-8") as f:
        for cfg, fl in all_failures.items():
            for x in fl:
                f.write(json.dumps({"config": cfg, **x}, ensure_ascii=False, default=str) + "\n")

    print(json.dumps([{k: v for k, v in a.items() if k != "types"} for a in all_agg],
                     indent=2, ensure_ascii=False, default=str))


if __name__ == "__main__":
    main()