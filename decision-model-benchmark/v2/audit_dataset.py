"""Dataset integrity audit for benchmark-v2.

Answers, with evidence:
  * how many cases, and how many DISTINCT scenarios they actually contain;
  * duplicate ids, exact duplicates, near-duplicates;
  * label distribution, zero/low-support labels, per task type;
  * whether a case leaks its own answer in the prompt;
  * whether the calibration and test splits share templates/scenarios;
  * provenance of every label.

Writes results/benchmark-v2/dataset/dataset-audit.json.
"""
from __future__ import annotations

import hashlib
import argparse
import json
import os
import re
import sys
from collections import Counter, defaultdict

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, os.path.join(HERE, "lib"))
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

import records  # noqa: E402
from run_context import resolve_run_dir  # noqa: E402


def load(path):
    return [json.loads(l) for l in open(path, encoding="utf-8") if l.strip()]


def qtype(case):
    return next(iter(case["questions"].values()))["type"]


def qid_of(case):
    return next(iter(case["questions"].keys()))


def state_key(case):
    """Canonical key for 'is this the same scenario?' - ignores the filler length."""
    return json.dumps({"q": case["questions"], "s": case["state"]},
                      ensure_ascii=False, sort_keys=True)


def scenario_key(case):
    """Coarser: strip repeated filler so near-identical long-context cases collapse."""
    s = json.dumps(case["state"], ensure_ascii=False, sort_keys=True)
    s = re.sub(r"(.{40,}?)\1{2,}", r"\1", s)      # collapse 3+ repeats
    words = s.split()
    if len(words) > 60:                            # keep head + tail around the needle
        words = words[:20] + ["..."] + words[-25:]
    return "|".join(sorted(case["questions"].keys())) + "#" + " ".join(words)


def label_set(case):
    q = case["questions"][qid_of(case)]
    if q["type"] == "choice":
        return sorted(q["criteria"].keys())
    if q["type"] == "score":
        return [str(i) for i in range(len(q["criteria"]))]
    return ["false", "true"]


def leak_check(case):
    """Does the prompt text contain the gold label verbatim?

    Only meaningful for choice: an option KEY appearing in the state is a hint.
    We flag it, we do not fix it - removing a leak would change the dataset.
    """
    q = case["questions"][qid_of(case)]
    if q["type"] != "choice":
        return []
    blob = json.dumps(case["state"], ensure_ascii=False).lower()
    gold = str(next(iter(case["expected"].values())))
    hits = []
    if re.search(r"(?<![a-z0-9_])" + re.escape(gold.lower()) + r"(?![a-z0-9_])", blob):
        hits.append(gold)
    return hits


def mojibake_markers(case):
    """Detect common UTF-8-as-Windows-code-page artifacts without rewriting data."""
    text = json.dumps({"state": case.get("state"), "questions": case.get("questions")},
                      ensure_ascii=False)
    markers = ("Ã", "Â", "á»", "áº", "â€", "ðŸ", "\ufffd")
    return sorted({marker for marker in markers if marker in text})


def audit(cases, split):
    ids = [c["id"] for c in cases]
    dup_ids = [k for k, n in Counter(ids).items() if n > 1]

    by_scen, by_state = defaultdict(list), defaultdict(list)
    for c in cases:
        by_scen[scenario_key(c)].append(c["id"])
        by_state[state_key(c)].append(c["id"])

    langs = Counter(c["language"] for c in cases)
    cats = Counter(c["category"] for c in cases)
    types = Counter(qtype(c) for c in cases)
    qids = Counter(qid_of(c) for c in cases)
    risks = Counter(c.get("expected_risk") for c in cases)

    labels_by_qtype = defaultdict(Counter)
    for c in cases:
        e = next(iter(c["expected"].values()))
        gold = ("true" if e else "false") if qtype(c) == "noul" else str(e)
        labels_by_qtype[qtype(c)][gold] += 1

    # label availability: a gold label that the option set does not contain
    impossible = [c["id"] for c in cases
                  if str(next(iter(c["expected"].values()))) not in
                  [str(x) for x in label_set(c)] and qtype(c) != "noul"]

    provenance = Counter(c.get("rule_source", "MISSING") for c in cases)
    no_rationale = [c["id"] for c in cases if not c.get("rationale")]

    leaks = {c["id"]: leak_check(c) for c in cases}
    leaks = {k: v for k, v in leaks.items() if v}
    encoding_artifacts = {c["id"]: mojibake_markers(c) for c in cases}
    encoding_artifacts = {k: v for k, v in encoding_artifacts.items() if v}

    # split leakage: do calibration and test share a scenario?
    calib, test = set(split.get("calibration", [])), set(split.get("test", []))
    scen_owner = defaultdict(set)
    for c in cases:
        scen_owner[scenario_key(c)].add("calibration" if c["id"] in calib
                                        else ("test" if c["id"] in test else "unassigned"))
    shared = {k: sorted(v) for k, v in scen_owner.items() if len(v) > 1}
    scen_to_ids = {k: v for k, v in by_scen.items()}
    template_groups = records.template_groups(cases)
    template_group_splits = defaultdict(set)
    for c in cases:
        cid = c["id"]
        owner = "calibration" if cid in calib else ("test" if cid in test else "unassigned")
        template_group_splits[template_groups[cid]].add(owner)
    shared_template_groups = {g: sorted(owners) for g, owners in template_group_splits.items()
                              if "calibration" in owners and "test" in owners}

    # confidence in the label
    review = []
    for c in cases:
        t, q = qtype(c), qid_of(c)
        if t == "choice" and len(label_set(c)) == 2 and len(cats) == 0:
            review.append({"case_id": c["id"], "reason": "binary choice"})
        if t == "noul" and q == "ok":
            review.append({"case_id": c["id"], "qid": "ok",
                           "reason": "policy_ok asks 'does the policy allow this action?' "
                                     "but the state names no action"})
    low_support = {t: {l: n for l, n in sorted(cnt.items()) if n < 5}
                   for t, cnt in labels_by_qtype.items()}

    return {
        "n_cases": len(cases),
        "n_unique_ids": len(set(ids)),
        "duplicate_ids": dup_ids,
        "n_distinct_states": len(by_state),
        "n_distinct_scenarios": len(by_scen),
        "n_template_groups": len(set(template_groups.values())),
        "duplication_factor": round(len(cases) / max(1, len(by_scen)), 3),
        "by_language": dict(langs),
        "by_category": dict(cats),
        "by_task_type": dict(types),
        "by_question_id": dict(qids),
        "by_risk": dict(risks),
        "label_distribution": {t: dict(sorted(c.items())) for t, c in labels_by_qtype.items()},
        "labels_with_support_lt_5": low_support,
        "labels_outside_option_set": impossible,
        "rule_source_distribution": dict(provenance),
        "cases_without_rationale": no_rationale,
        "prompt_leaks_gold_label": leaks,
        "n_prompt_leaks": len(leaks),
        "encoding_artifacts": encoding_artifacts,
        "n_encoding_artifacts": len(encoding_artifacts),
        "split": {"calibration": len(calib), "test": len(test),
                  "scenarios_shared_between_splits": len(shared),
                  "shared_examples": [scen_to_ids[k][:4] for k in list(shared)[:10]],
                  "template_groups_shared_between_splits": len(shared_template_groups),
                  "template_group_examples": [
                      [cid for cid in template_groups if template_groups[cid] == group][:6]
                      for group in list(shared_template_groups)[:10]]},
        "cases_needing_review": review,
        "interpretation": (
            f"{len(cases)} cases collapse to {len(by_scen)} distinct scenarios. Cases are "
            "generated by cycling a small rule table, so per-case sample size overstates "
            "independent evidence. Confidence intervals must be grouped by scenario."),
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--dataset", default=os.path.join(ROOT, "benchmarks", "datasets", "cases.jsonl"))
    ap.add_argument("--dataset-name", default="original_623")
    ap.add_argument("--split", default=os.path.join(ROOT, "benchmarks", "datasets", "split.json"))
    ap.add_argument("--run-dir", default=None)
    ap.add_argument("--out", default=None)
    args = ap.parse_args()
    cases_path = os.path.abspath(args.dataset)
    cases = load(cases_path)
    split = {}
    if args.split and os.path.isfile(args.split):
        with open(args.split, encoding="utf-8") as f:
            split = json.load(f)
    rep = audit(cases, split)
    with open(cases_path, "rb") as f:
        rep["cases_sha256"] = hashlib.sha256(f.read()).hexdigest()
    rep["dataset_name"] = args.dataset_name
    rep["source_path"] = cases_path
    out = args.out or os.path.join(resolve_run_dir(ROOT, args.run_dir), "dataset",
                                   f"dataset-audit-{args.dataset_name}.json")
    if os.path.exists(out):
        raise SystemExit(f"refusing to overwrite existing dataset audit: {out}")
    os.makedirs(os.path.dirname(out), exist_ok=True)
    with open(out, "w", encoding="utf-8") as f:
        json.dump(rep, f, indent=2, ensure_ascii=False)
    print(json.dumps(rep, indent=2, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
