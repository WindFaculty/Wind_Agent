"""Reproduce the v1 metric defects from the UNMODIFIED raw records.

Reads results/raw/quality-records.json (v1 output, never overwritten) and
recomputes, side by side:
  * v1 macro_f1  - the formula actually used by benchmarks/quality/run_quality.py
  * a correct macro F1 from the same pairs
  * v1 balanced accuracy and the 2BA/(1+BA) bound it must satisfy
  * the denominator each v1 metric actually used
Writes results/benchmark-v2/verification/v1-metric-repro.json.
"""
from __future__ import annotations

import json
import argparse
import os
import sys
from collections import defaultdict

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "lib"))
from run_context import resolve_run_dir  # noqa: E402
RAW = os.path.join(ROOT, "results", "raw", "quality-records.json")
OUT = os.path.join(ROOT, "results", "benchmark-v2", "verification", "v1-metric-repro.json")


def safe_div(a, b):
    return a / b if b else 0.0


def v1_macro_f1(pairs_by_label):
    """VERBATIM copy of run_quality.py:78-87 (the defect under investigation)."""
    f1s = []
    for lab in pairs_by_label:
        tp = sum(1 for p, c in pairs_by_label[lab] if p == lab and c)
        fp = sum(1 for p, c in pairs_by_label[lab] if p != lab and c)
        fn = sum(1 for p, c in pairs_by_label[lab] if p == lab and not c)
        prec = safe_div(tp, tp + fp)
        rec = safe_div(tp, tp + fn)
        f1s.append(safe_div(2 * prec * rec, prec + rec))
    return sum(f1s) / len(f1s) if f1s else None


def true_macro_f1(gold, pred):
    labs = sorted(set(gold))
    f1s = []
    for lab in labs:
        tp = sum(1 for g, p in zip(gold, pred) if g == lab and p == lab)
        fp = sum(1 for g, p in zip(gold, pred) if g != lab and p == lab)
        fn = sum(1 for g, p in zip(gold, pred) if g == lab and p != lab)
        prec, rec = safe_div(tp, tp + fp), safe_div(tp, tp + fn)
        f1s.append(safe_div(2 * prec * rec, prec + rec))
    return sum(f1s) / len(f1s) if f1s else None


def balanced_accuracy(gold, pred):
    labs = sorted(set(gold))
    recalls = [sum(1 for g, p in zip(gold, pred) if g == lab and p == lab)
               / max(1, sum(1 for g in gold if g == lab)) for lab in labs]
    return sum(recalls) / len(recalls) if recalls else None


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--run-dir", default=None)
    ap.add_argument("--out", default=None)
    args = ap.parse_args()
    out_path = args.out or os.path.join(resolve_run_dir(ROOT, args.run_dir),
                                        "verification", "v1-metric-repro.json")
    if os.path.exists(out_path):
        raise SystemExit(f"refusing to overwrite existing reproduction artifact: {out_path}")
    with open(RAW, encoding="utf-8") as fh:
        raw = json.load(fh)

    out = {"source": os.path.relpath(RAW, ROOT), "configs": {}, "findings": []}
    for config, records in raw.items():
        per_type = defaultdict(lambda: {"gold": [], "pred": []})
        n_error_rows = 0
        n_error_pairs = 0
        for r in records:
            for qid, rec in r["questions"].items():
                if "error" in rec:
                    n_error_pairs += 1
                    continue
                per_type[rec["type"]]["gold"].append(str(rec["expected"]))
                per_type[rec["type"]]["pred"].append(str(rec["predicted"]))
            if "__error__" in r["questions"]:
                n_error_rows += 1

        cfg = {"runtime_error_rows": n_error_rows, "unparsable_question_rows": n_error_pairs,
               "types": {}}
        for qtype, d in sorted(per_type.items()):
            gold, pred = d["gold"], d["pred"]
            pairs_by_lab = defaultdict(list)
            for g, p in zip(gold, pred):
                pairs_by_lab[g].append((p, g == p))
            ba = balanced_accuracy(gold, pred)
            bound = None if ba is None else 2 * ba / (1 + ba)
            v1f1 = v1_macro_f1(pairs_by_lab)
            tf1 = true_macro_f1(gold, pred)
            cfg["types"][qtype] = {
                "n_scored": len(gold),
                "v1_macro_f1": round(v1f1, 6) if v1f1 is not None else None,
                "true_macro_f1": round(tf1, 6) if tf1 is not None else None,
                "balanced_accuracy": round(ba, 6) if ba is not None else None,
                "f1_upper_bound_2BA_over_1_plus_BA": round(bound, 6),
                "v1_violates_bound": None if v1f1 is None else bool(v1f1 > bound + 1e-9),
                "true_macro_f1_within_bound": None if tf1 is None else bool(tf1 <= bound + 1e-9),
                "v1_macro_f1_minus_true": (round(v1f1 - tf1, 6)
                                           if None not in (v1f1, tf1) else None),
            }
        out["configs"][config] = cfg

    d = out["configs"].get("deem-llamacpp-q4km", {})
    for qtype, t in d.get("types", {}).items():
        if t["v1_violates_bound"]:
            out["findings"].append({
                "id": "F1-BOUND-VIOLATION",
                "config": "deem-llamacpp-q4km", "question_type": qtype,
                "detail": (f"v1 macro_f1={t['v1_macro_f1']} exceeds the mathematical "
                           f"ceiling 2*BA/(1+BA)={t['f1_upper_bound_2BA_over_1_plus_BA']} "
                           f"for BA={t['balanced_accuracy']}"),
            })
        if t["true_macro_f1_within_bound"]:
            out["findings"].append({
                "id": "BOUND-RESTORED-AFTER-FIX",
                "config": "deem-llamacpp-q4km", "question_type": qtype,
                "detail": (f"correct macro F1={t['true_macro_f1']} <= ceiling "
                           f"{t['f1_upper_bound_2BA_over_1_plus_BA']}"),
            })
    if d.get("unparsable_question_rows"):
        out["findings"].append({
            "id": "DENOMINATOR-DROP",
            "config": "deem-llamacpp-q4km",
            "detail": (f"{d['unparsable_question_rows']} unparsable question rows were "
                       f"excluded from v1 macro_f1/BA but included in v1 accuracy "
                       f"(`acc()` counts errors, `basic()` skips them)"),
        })

    os.makedirs(os.path.dirname(out_path), exist_ok=True)
    with open(out_path, "w", encoding="utf-8") as fh:
        json.dump(out, fh, indent=2, ensure_ascii=False)
    print(json.dumps(out["configs"]["deem-llamacpp-q4km"], indent=2))
    print("findings:", len(out["findings"]))
    print("wrote", out_path)
    return 0


if __name__ == "__main__":
    sys.exit(main())
