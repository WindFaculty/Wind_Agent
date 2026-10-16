"""Turn a benchmark-v2 predictions/*.jsonl table into the full metric set.

Everything printed here is derived from the row table alone, so
validate_results.py can recompute it independently and diff.

Usage: python v2/compute_metrics.py [config_tag ...]
"""
from __future__ import annotations

import json
import os
import sys
import argparse
import math
import statistics

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, os.path.join(HERE, "lib"))
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

import metrics as M  # noqa: E402
import records as R  # noqa: E402
from run_context import resolve_run_dir  # noqa: E402

THRESHOLDS = [0.50, 0.60, 0.70, 0.80, 0.85, 0.90, 0.95]


def rows_of(tag, out_dir):
    return R.read_jsonl(os.path.join(out_dir, "predictions", f"{tag}.jsonl"))


def acc_block(rows):
    return M.accuracy_with_ci([r["ground_truth"] for r in rows], [r["prediction"] for r in rows],
                              [r.get("valid_prediction", False) for r in rows])


def normalise_gold(case, qid):
    """Same noul bool -> 'true'/'false' mapping the runner uses, so derived
    ground truths here are compared in the same alphabet as the rows."""
    exp = case["expected"][qid]
    qtype = case["questions"][qid]["type"]
    if qtype == "noul":
        return "true" if exp else "false"
    return str(exp) if qtype == "choice" else str(int(exp))


def bootstrap_accuracy(rows, n_boot=1000):
    fn = lambda rs: (sum(1 for r in rs if r.get("valid_prediction")
                         and str(r["ground_truth"]) == str(r["prediction"]))
                     / len(rs) if rs else None)
    groups = [r.get("template_family", r.get("case_id")) for r in rows]
    grouped = M.bootstrap_ci(fn, rows, groups, n_boot=n_boot)
    plain = M.bootstrap_ci(fn, rows, None, n_boot=n_boot)
    return {"by_template_family": grouped, "by_row": plain,
            "n_template_families": len(set(groups)),
            "warning": "row bootstrap is shown for reference; grouped bootstrap is the primary CI"}


def classification_bootstrap(rows, labels, n_boot=1000, seed=20261015):
    groups = [r.get("template_family", r.get("case_id")) for r in rows]
    def metric(rs, name):
        m = M.classification_metrics(
            [r["ground_truth"] for r in rs], [r["prediction"] for r in rs], labels,
            [r.get("valid_prediction", False) for r in rs])
        return m[name]
    return {
        "n_groups": len(set(groups)),
        "resample_unit": "template_family",
        "macro_f1": M.bootstrap_ci(lambda rs: metric(rs, "macro_f1"), rows, groups,
                                   n_boot=n_boot, seed=seed),
        "balanced_accuracy": M.bootstrap_ci(lambda rs: metric(rs, "balanced_accuracy"), rows,
                                            groups, n_boot=n_boot, seed=seed + 1),
    }


def percentile_nearest_rank(values, p):
    if not values:
        return None
    ordered = sorted(values)
    rank = max(1, math.ceil(p * len(ordered)))
    return round(ordered[rank - 1], 3)


def compute(tag, cases, out_dir):
    rows = rows_of(tag, out_dir)
    cases_by_id = {c["id"]: c for c in cases}
    twins = R.counterfactual_twins(cases)
    # Derive what each pair SHOULD do from the constructed labels. The v1 dataset
    # does not record it, and guessing here would invent a ground truth.
    for r in rows:
        if r.get("pair_expectation") or not r.get("counterfactual_of"):
            continue
        base = cases_by_id.get(r["counterfactual_of"])
        if not base:
            continue
        bg = normalise_gold(base, next(iter(base["expected"].keys())))
        r["pair_expectation"] = "same" if bg == str(r["ground_truth"]) else "differs"

    out = {"config_tag": tag, "n_rows": len(rows), "schema": R.validate(rows)}

    out["overall"] = acc_block(rows)
    out["overall_bootstrap"] = bootstrap_accuracy(rows)
    out["invalid_output_rate"] = round(
        sum(1 for r in rows if not r.get("valid_prediction")) / len(rows), 6)
    actual_abstentions = sum(1 for r in rows if r.get("valid_prediction")
                             and str(r.get("prediction")).lower() == "abstain")
    out["abstention_rate"] = (round(actual_abstentions / len(rows), 6)
                              if actual_abstentions else M.NOT_SUPPORTED)
    out["abstention_note"] = (
        "no explicit abstain prediction was observed; missing or invalid parser output is "
        "reported separately and is not reclassified as abstention")

    choice = [r for r in rows if r["task_type"] == "choice"]
    noul = [r for r in rows if r["task_type"] == "noul"]
    score = [r for r in rows if r["task_type"] == "score"]

    out["by_task_type"] = {}
    for name, rs in (("choice", choice), ("noul", noul), ("score", score)):
        if not rs:
            out["by_task_type"][name] = {"status": M.NOT_SUPPORTED, "n": 0}
            continue
        block = acc_block(rs)
        block["labels_with_support_lt_5"] = {
            l: n for l, n in sorted(
                {k: sum(1 for r in rs if str(r["ground_truth"]) == k)
                 for k in {str(r["ground_truth"]) for r in rs}}.items()) if n < 5}
        block["single_label_task"] = len({str(r["ground_truth"]) for r in rs}) == 1
        out["by_task_type"][name] = block

    # classification metrics only where the label space is genuinely multiclass
    choice_labels = sorted({str(x) for r in choice for x in (r.get("candidates") or [])})
    cm_block = M.classification_metrics(
        [r["ground_truth"] for r in choice], [r["prediction"] for r in choice],
        labels=choice_labels or None,
        valid_prediction=[r.get("valid_prediction", False) for r in choice])
    cm_block["invariant_macro_f1_le_2ba_over_1_plus_ba"] = (
        cm_block["macro_f1"] <= cm_block["f1_upper_bound_from_ba"] + 1e-9)
    out["choice_classification"] = cm_block
    out["choice_classification_bootstrap_95"] = classification_bootstrap(choice, choice_labels)
    noul_block = M.classification_metrics(
        [r["ground_truth"] for r in noul], [r["prediction"] for r in noul],
        labels=["false", "true"],
        valid_prediction=[r.get("valid_prediction", False) for r in noul])
    out["noul_classification"] = noul_block

    out["by_language"] = {k: acc_block(v) for k, v in
                          {lang: [r for r in rows if r["language"] == lang]
                           for lang in sorted({r["language"] for r in rows})}.items()}
    out["by_category"] = {k: acc_block(v) for k, v in
                          {c: [r for r in rows if r["category"] == c]
                           for c in sorted({r["category"] for r in rows})}.items()}
    out["by_difficulty"] = {k: acc_block(v) for k, v in
                            {d: [r for r in rows if r.get("difficulty") == d]
                             for d in sorted({r.get("difficulty") for r in rows})}.items()}
    out["by_split"] = {k: acc_block(v) for k, v in
                       {s: [r for r in rows if r.get("split") == s]
                        for s in sorted({r.get("split") for r in rows})}.items()}

    # calibration / probability metrics
    prob_rows = [r for r in rows if r.get("probabilities")]
    out["calibration"] = M.probability_metrics(
        [(r["probabilities"], r["ground_truth"], r.get("prediction"),
          r.get("candidates") or []) for r in prob_rows])
    out["calibration_by_task_type"] = {
        t: M.probability_metrics(
            [(r["probabilities"], r["ground_truth"], r.get("prediction"),
              r.get("candidates") or []) for r in prob_rows if r.get("task_type") == t])
        for t in sorted({r.get("task_type") for r in prob_rows})}
    conf_pairs = [(r["confidence"], bool(r.get("valid_prediction"))
                   and str(r["ground_truth"]) == str(r["prediction"]))
                  for r in prob_rows if r.get("confidence") is not None]
    out["calibration"]["reliability"] = M.reliability_table(conf_pairs)
    out["calibration"]["confidence_definition"] = (
        "probability assigned to the normalized predicted class from the valid answer-slot "
        "distribution. v1 mixed "
        "|2p-1| for noul with (n*p-1)/(n-1) for choice and score inside one ECE.")
    out["confidence_reliability_bins"] = M.reliability_table(conf_pairs, 10)

    out["critical_errors"] = M.critical_error_report(rows)
    out["critical_errors_action_only"] = M.critical_error_report(
        [r for r in rows if r["task_type"] == "choice"])

    out["threshold_sweep"] = R.threshold_sweep([r for r in rows if r.get("confidence") is not None],
                                               THRESHOLDS)
    calib = [r for r in rows if r.get("split") == "calibration" and r.get("confidence") is not None]
    test = [r for r in rows if r.get("split") == "test" and r.get("confidence") is not None]
    out["threshold_fitted"] = {
        "method": "maximise accuracy_on_accepted on the CALIBRATION split only; the test "
                  "split is scored exactly once with the chosen value and is not re-tuned",
        "fit": R.fit_threshold(calib, THRESHOLDS) if calib else {"status": M.NOT_SUPPORTED},
        "test_at_fitted_threshold": (R.threshold_at(test, R.fit_threshold(calib, THRESHOLDS)["threshold"])
                                     if calib and test else {"status": M.NOT_SUPPORTED}),
    }
    out["threshold_sweep_note"] = (
        "thresholds are only meaningful if chosen on calibration; these are a sweep, "
        "not a fitted operating point")

    out["counterfactual"] = R.counterfactual_report(rows, twins)
    out["counterfactual"]["v1_definition"] = (
        "v1 reported a single 'counterfactual consistency' that was just accuracy on the "
        "23 cases tagged counterfactual; it cannot distinguish invariance from sensitivity")

    lat = [float(r["latency_ms"]) for r in rows if r.get("latency_ms") is not None
           and float(r["latency_ms"]) > 0]
    if lat:
        out["latency_ms_quality_workload"] = {
            "n": len(lat), "mean": round(statistics.mean(lat), 3),
            "p50": percentile_nearest_rank(lat, .50), "p90": percentile_nearest_rank(lat, .90),
            "p95": percentile_nearest_rank(lat, .95), "p99": percentile_nearest_rank(lat, .99),
            "min": percentile_nearest_rank(lat, 0.0),
            "max": percentile_nearest_rank(lat, 1.0),
            "stdev": round(statistics.stdev(lat), 3)
            if len(lat) > 1 else None,
            "percentile_method": "nearest-rank, rank=ceil(p*n)",
            "definition": "client-side wall clock of one HTTP /completion request; one "
                          "request per case (every case has exactly one question)",
        }
    manifest_path = os.path.join(out_dir, "configs", f"{tag}.manifest.json")
    if os.path.isfile(manifest_path):
        with open(manifest_path, encoding="utf-8") as f:
            run_manifest = json.load(f)
        wall = run_manifest.get("wall_clock_s")
        out["throughput_cases_per_s_wall"] = {
            "n_cases": run_manifest.get("n_cases"), "wall_clock_s": wall,
            "cases_per_s": (round(run_manifest["n_cases"] / wall, 6)
                            if wall and run_manifest.get("n_cases") else None),
            "definition": "distinct cases divided by measured benchmark wall clock",
        }
    else:
        out["throughput_cases_per_s_wall"] = {"status": M.NOT_SUPPORTED,
                                              "reason": "run manifest missing"}
    toks = [r["input_tokens"] for r in rows if r.get("input_tokens")]
    if toks:
        out["input_tokens"] = {"n": len(toks), "min": min(toks),
                               "median": sorted(toks)[len(toks) // 2], "max": max(toks),
                               "source": "llama.cpp tokens_evaluated, not a character estimate"}
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("tags", nargs="*", help="prediction tags; default is every JSONL in the run")
    ap.add_argument("--run-dir", default=None)
    args = ap.parse_args()
    out_dir = resolve_run_dir(ROOT, args.run_dir)
    pred_dir = os.path.join(out_dir, "predictions")
    if not os.path.isdir(pred_dir):
        raise SystemExit(f"prediction directory missing: {pred_dir}")
    tags = args.tags or sorted(f[:-6] for f in os.listdir(pred_dir) if f.endswith(".jsonl"))
    dest = os.path.join(out_dir, "metrics", "metrics.json")
    if os.path.exists(dest):
        raise SystemExit(f"refusing to overwrite existing metrics artifact: {dest}")
    ddir = os.path.join(ROOT, "benchmarks", "datasets")
    with open(os.path.join(ddir, "cases.jsonl"), encoding="utf-8") as f:
        cases = [json.loads(l) for l in f if l.strip()]
    extra = os.path.join(ddir, "cases-v2.jsonl")
    if os.path.exists(extra):
        with open(extra, encoding="utf-8") as f:
            cases = cases + [json.loads(l) for l in f if l.strip()]
    results = {}
    for tag in tags:
        results[tag] = compute(tag, cases, out_dir)
        print(f"=== {tag} ===")
        print(json.dumps({k: v for k, v in results[tag].items()
                          if k not in ("choice_classification", "noul_classification",
                                       "by_category", "by_difficulty", "by_split",
                                       "threshold_sweep", "calibration",
                                       "confidence_reliability_bins",
                                       "overall_bootstrap", "schema")},
                         indent=2, ensure_ascii=False, default=str))
    os.makedirs(os.path.dirname(dest), exist_ok=True)
    with open(dest, "w", encoding="utf-8") as f:
        json.dump(results, f, indent=2, ensure_ascii=False, default=str)
    print("wrote " + dest)


if __name__ == "__main__":
    main()
