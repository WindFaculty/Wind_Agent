"""Join the parity arms and attribute every BF16-vs-Q4 disagreement.

Attribution is evidence-based, in this order:

  TOKENIZATION_MISMATCH      the two engines saw different token counts for the
                             same case, so they answered different questions
  SCORING_MISMATCH            a probability vector was invalid on one side
  PARSER_ERROR                a decision string outside the candidate set
  RUNTIME_NUMERICAL_DIFFERENCE  q4cuda and q4cpu disagree with each other, i.e.
                             the flip tracks the backend, not the precision
  QUANTIZATION_SENSITIVITY    both Q4 backends agree with each other and both
                             disagree with BF16, and the decision margin is
                             small enough that the probability gap explains it
  UNRESOLVED                  none of the above is provable from what we measured

Without the q4cpu arm a flip cannot be separated into "4-bit weights" vs
"CUDA-vs-CPU numerics"; the report says so instead of guessing.
"""
from __future__ import annotations

import json
import argparse
import os
import statistics
import sys
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "lib"))
from run_context import resolve_run_dir  # noqa: E402
import metrics as M  # noqa: E402
import records as R  # noqa: E402

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)


def load(arm, parity_dir):
    p = os.path.join(parity_dir, f"arm-{arm}.json")
    if not os.path.exists(p):
        return None
    with open(p, encoding="utf-8") as f:
        return json.load(f)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--run-dir", default=None)
    ap.add_argument("--out", default=None)
    args = ap.parse_args()
    parity_dir = os.path.join(resolve_run_dir(ROOT, args.run_dir), "parity")
    arms = {a: load(a, parity_dir) for a in ("bf16", "q4cuda", "q4cpu")}
    present = {k: v for k, v in arms.items() if v}
    incomplete = [a for a, v in present.items()
                  if v.get("partial") or len(v.get("rows", [])) != v.get("n_cases")]
    if incomplete:
        print("incomplete parity arms cannot be merged:", incomplete)
        return 3
    if "bf16" not in present or "q4cuda" not in present:
        print("need at least bf16 + q4cuda arms; have:", list(present))
        print(json.dumps({a: (v or {}).get("n_cases") for a, v in arms.items()}, indent=2))
        return 2

    idx = {a: {r["case_id"]: r for r in v["rows"]} for a, v in present.items()}
    case_id_lists = {a: [r["case_id"] for r in v["rows"]] for a, v in present.items()}
    if (any(len(ids) != len(set(ids)) for ids in case_id_lists.values())
            or len({tuple(ids) for ids in case_id_lists.values()}) != 1):
        check_path = os.path.join(parity_dir, "parity-arm-join-validation.json")
        if os.path.exists(check_path):
            raise SystemExit(f"refusing to overwrite parity join validation: {check_path}")
        with open(check_path, "w", encoding="utf-8") as f:
            json.dump({"status": "FAIL", "reason": "arms do not contain the same ordered unique case IDs",
                       "case_ids_by_arm": case_id_lists}, f, indent=2, ensure_ascii=False)
        print("parity arms do not share the same ordered unique case IDs; see", check_path)
        return 3
    common = sorted(set(idx["bf16"]) & set(idx["q4cuda"]) & set(idx.get("q4cpu", {})) if "q4cpu" in idx
                    else sorted(set(idx["bf16"]) & set(idx["q4cuda"])))

    rows, flips = [], []
    for cid in common:
        b, q = idx["bf16"][cid], idx["q4cuda"][cid]
        c = idx.get("q4cpu", {}).get(cid)
        flip = b["decision"] != q["decision"]
        shared = sorted(set(b["probs"]) & set(q["probs"]))
        diffs = [abs(float(b["probs"][k]) - float(q["probs"][k])) for k in shared]
        row = {
            "case_id": cid, "category": b["category"], "language": b["language"],
            "risk": b["risk"], "task_type": b["task_type"],
            "bf16_decision": b["decision"], "q4cuda_decision": q["decision"],
            "q4cpu_decision": (c or {}).get("decision"),
            "bf16_valid_prediction": b.get("valid_prediction", False),
            "q4cuda_valid_prediction": q.get("valid_prediction", False),
            "q4cpu_valid_prediction": (c or {}).get("valid_prediction", False),
            "bf16_dist_ok": b.get("dist_ok", False),
            "q4cuda_dist_ok": q.get("dist_ok", False),
            "q4cpu_dist_ok": (c or {}).get("dist_ok", False),
            "inference_errors": {a: r.get("inference_error") for a, r in
                                 (("bf16", b), ("q4cuda", q), ("q4cpu", c)) if r},
            "flip": flip,
            "critical": b["risk"] in ("critical", "high"),
            "bf16_margin": b["margin"], "q4cuda_margin": q["margin"],
            "q4cpu_margin": (c or {}).get("margin"),
            "max_abs_prob_diff": round(max(diffs), 6) if diffs else None,
            "median_abs_prob_diff": round(statistics.median(diffs), 6) if diffs else None,
            "input_tokens_bf16": b["input_tokens"], "input_tokens_q4cuda": q["input_tokens"],
            "input_tokens_q4cpu": (c or {}).get("input_tokens"),
            "token_ids_sha256_bf16": b.get("token_ids_sha256"),
            "token_ids_sha256_q4cuda": q.get("token_ids_sha256"),
            "token_ids_sha256_q4cpu": (c or {}).get("token_ids_sha256"),
            "bf16_probs": b["probs"], "q4cuda_probs": q["probs"],
            "expected": b.get("expected"),
            "bf16_correct": b.get("valid_prediction", False) and b.get("decision") == b.get("expected"),
            "q4cuda_correct": q.get("valid_prediction", False) and q.get("decision") == q.get("expected"),
            "q4cpu_correct": ((c or {}).get("valid_prediction", False)
                              and (c or {}).get("decision") == (c or {}).get("expected")),
        }
        if flip:
            row["cause"] = classify(row, c)
            flips.append(row)
        rows.append(row)

    n = len(rows)
    critical_n = sum(1 for r in rows if r["critical"])
    diffs = [r["max_abs_prob_diff"] for r in rows if r["max_abs_prob_diff"] is not None]
    causes = {}
    for f in flips:
        causes[f["cause"]] = causes.get(f["cause"], 0) + 1
    token_exact = all(
        bool(r.get("token_ids_sha256_bf16") and r.get("token_ids_sha256_q4cuda")
             and r["token_ids_sha256_bf16"] == r["token_ids_sha256_q4cuda"])
        and (r.get("token_ids_sha256_q4cpu") is None
             or r["token_ids_sha256_bf16"] == r["token_ids_sha256_q4cpu"])
        for r in rows)
    distributions_valid = all(v.get("n_invalid_dist") == 0 for v in present.values())
    if n < 200:
        parity_status = "PARTIAL_INDEPENDENT_SAMPLE_SHORTFALL"
    elif "q4cpu" not in present:
        parity_status = "PARTIAL_ATTRIBUTION"
    elif not token_exact:
        parity_status = "TOKENIZATION_MISMATCH"
    elif not distributions_valid:
        parity_status = "INVALID_PROBABILITY_VECTORS"
    else:
        parity_status = "PASS"
    accuracy_pairs = [{"bf16_correct": r["bf16_correct"],
                       "q4cuda_correct": r["q4cuda_correct"],
                       "group": next((x.get("template_family") for x in arms["bf16"]["rows"]
                                      if x["case_id"] == r["case_id"]), r["case_id"])}
                      for r in rows]
    out = {
        "n_cases": n,
        "minimum_required": 200,
        "available_independent_groups": present["bf16"].get("available_independent_groups"),
        "minimum_sample_met": n >= 200,
        "status": parity_status,
        "arms_present": sorted(present),
        "sampling": present["bf16"]["sampling"],
        "reference": present["bf16"]["engine"],
        "candidates": {a: present[a]["engine"] for a in present if a != "bf16"},
        "argmax_agreements": n - len(flips),
        "argmax_parity_rate": round((n - len(flips)) / n, 6) if n else None,
        "critical_flips": sum(1 for f in flips if f["critical"]),
        "n_critical_cases": critical_n,
        "critical_flip_rate": (round(sum(1 for f in flips if f["critical"]) / critical_n, 6)
                               if critical_n else None),
        "max_abs_prob_diff": round(max(diffs), 6) if diffs else None,
        "median_abs_prob_diff": round(statistics.median(diffs), 6) if diffs else None,
        "flip_causes": causes,
        "tokenization": {
            "n_exact_digest_agreements": sum(1 for r in rows
                if r["token_ids_sha256_bf16"] and r["token_ids_sha256_q4cuda"]
                and r["token_ids_sha256_bf16"] == r["token_ids_sha256_q4cuda"]
                and (r["token_ids_sha256_q4cpu"] is None
                     or r["token_ids_sha256_bf16"] == r["token_ids_sha256_q4cpu"])),
            "n_cases": n,
            "all_exact_digests_match": token_exact,
        },
        "attribution_complete": "q4cpu" in present,
        "attribution_note": (
            "with the q4cpu arm present a flip can be attributed to the backend or to "
            "the precision; without it every flip stays UNRESOLVED between those two"
            if "q4cpu" not in present else
            "three arms joined on case_id; tokenizer and prompt template are shared by "
            "construction (deem.format.build_prompt) and token counts are compared anyway"),
        "flips": flips,
        "rows": rows,
    }
    if rows:
        out["paired_test"] = M.mcnemar([True] * n,
                                      [r["bf16_correct"] for r in rows],
                                      [r["q4cuda_correct"] for r in rows])
        grouped = [r["group"] for r in accuracy_pairs]
        def delta(sample):
            if not sample:
                return None
            return sum(int(x["q4cuda_correct"]) - int(x["bf16_correct"]) for x in sample) / len(sample)
        out["paired_accuracy_difference_bootstrap_95"] = M.bootstrap_ci(
            delta, accuracy_pairs, grouped, n_boot=2000, seed=20261015)
        out["paired_accuracy"] = {
            "n": n,
            "bf16_correct": sum(r["bf16_correct"] for r in rows),
            "q4cuda_correct": sum(r["q4cuda_correct"] for r in rows),
            "bf16_accuracy": round(sum(r["bf16_correct"] for r in rows) / n, 6),
            "q4cuda_accuracy": round(sum(r["q4cuda_correct"] for r in rows) / n, 6),
        }
    if "q4cpu" in present:
        ccommon = sorted(set(idx["q4cuda"]) & set(idx["q4cpu"]))
        agree = sum(1 for cid in ccommon
                    if idx["q4cuda"][cid]["decision"] == idx["q4cpu"][cid]["decision"])
        out["q4_cuda_vs_cpu"] = {
            "n_cases": len(ccommon), "agreements": agree,
            "agreement_rate": round(agree / len(ccommon), 6) if ccommon else None,
            "disagreements": [cid for cid in ccommon
                              if idx["q4cuda"][cid]["decision"] != idx["q4cpu"][cid]["decision"]],
        }
    dest = os.path.abspath(args.out) if args.out else os.path.join(parity_dir, "parity-bf16-vs-q4km.json")
    if os.path.exists(dest):
        raise SystemExit(f"refusing to overwrite existing parity merge: {dest}")
    with open(dest, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=2, ensure_ascii=False)
    print(json.dumps({k: v for k, v in out.items() if k not in ("flips", "rows")},
                     indent=2, ensure_ascii=False))
    print("wrote " + dest)
    return 0 if out["status"] == "PASS" else 2


def classify(row, cpu_row):
    """Only claims the measurements support."""
    b, q, c = (row.get("token_ids_sha256_bf16"), row.get("token_ids_sha256_q4cuda"),
               row.get("token_ids_sha256_q4cpu"))
    if not b or not q or (cpu_row is not None and not c):
        return "UNRESOLVED_TOKENIZATION_EVIDENCE"
    if b != q or row["input_tokens_bf16"] != row["input_tokens_q4cuda"] or (c and c != q):
        return "TOKENIZATION_MISMATCH"
    inference_errors = row.get("inference_errors")
    if ((isinstance(inference_errors, dict) and any(inference_errors.values()))
            or (inference_errors is not None and not isinstance(inference_errors, dict)
                and bool(inference_errors))):
        return "RUNTIME_ERROR"
    if not row.get("bf16_dist_ok") or not row.get("q4cuda_dist_ok"):
        return "SCORING_MISMATCH"
    if not row.get("bf16_valid_prediction") or not row.get("q4cuda_valid_prediction"):
        return "PARSER_ERROR"
    if cpu_row is None:
        return "UNRESOLVED"
    if not row.get("q4cpu_dist_ok") or not row.get("q4cpu_valid_prediction"):
        return "SCORING_MISMATCH" if not row.get("q4cpu_dist_ok") else "PARSER_ERROR"
    backend_split = row["q4cuda_decision"] != row["q4cpu_decision"]
    if backend_split:
        return "RUNTIME_NUMERICAL_DIFFERENCE"
    diff = row.get("max_abs_prob_diff")
    margins = [row.get("bf16_margin"), row.get("q4cuda_margin")]
    if diff is None or any(m is None for m in margins):
        return "UNRESOLVED_SCORING_EVIDENCE"
    if min(abs(float(m)) for m in margins) <= 2 * float(diff):
        return "QUANTIZATION_SENSITIVITY"
    return "UNRESOLVED"


if __name__ == "__main__":
    sys.exit(main())
