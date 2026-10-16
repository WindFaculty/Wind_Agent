"""Normalised prediction table for benchmark-v2.

One row per (case, question). This is the ONLY input to every quality metric,
so a summary can always be rebuilt from predictions/*.jsonl.

Required fields (Phase 2.2 of the brief):
    case_id, task_type, language, category, ground_truth, prediction,
    valid_prediction, model_id, runtime, latency_ms
Optional, only when the runtime actually produced them:
    probabilities, confidence, failure_type, context_tokens, input_tokens
    severity, question_id, split, template_family, risk, latency_detail
"""
from __future__ import annotations

import json
import math
import os
import re
from collections import defaultdict
from typing import Dict, Iterable, List, Optional, Sequence

REQUIRED = ("case_id", "task_type", "language", "category", "ground_truth",
            "prediction", "valid_prediction", "model_id", "runtime", "latency_ms",
            "question_id")
NOT_SUPPORTED = "NOT_SUPPORTED"


def blank_row() -> Dict:
    return {k: None for k in REQUIRED}


def validate(rows: Sequence[Dict]) -> Dict:
    """Schema + invariant checks. Returns a report; never raises on bad data."""
    problems: List[str] = []
    seen: Dict[str, int] = defaultdict(int)
    for i, r in enumerate(rows):
        for k in REQUIRED:
            if k not in r:
                problems.append(f"row {i}: missing field {k!r}")
        key = f"{r.get('model_id')}|{r.get('case_id')}|{r.get('question_id')}"
        seen[key] += 1
        if r.get("valid_prediction") and not r.get("prediction"):
            problems.append(f"{key}: valid_prediction=True with empty prediction")
        if not isinstance(r.get("valid_prediction"), bool):
            problems.append(f"{key}: valid_prediction must be a boolean")
        if r.get("valid_prediction") and r.get("candidates"):
            allowed = {str(x) for x in r["candidates"]}
            if str(r.get("ground_truth")) not in allowed:
                problems.append(f"{key}: ground_truth is outside the case candidate set")
            if str(r.get("prediction")) not in allowed:
                problems.append(f"{key}: valid prediction is outside the case candidate set")
        latency = r.get("latency_ms")
        if isinstance(latency, bool) or not isinstance(latency, (int, float)) or not math.isfinite(latency) or latency < 0:
            problems.append(f"{key}: latency_ms must be a finite non-negative number")
    dupes = [k for k, n in seen.items() if n > 1]
    if dupes:
        problems.append(f"duplicate (model, case, question) keys: {len(dupes)} e.g. {dupes[:3]}")
    langs: Dict[str, int] = defaultdict(int)
    for r in rows:
        langs[r.get("language")] += 1
    types: Dict[str, int] = defaultdict(int)
    for r in rows:
        types[r.get("task_type")] += 1
    return {
        "n_rows": len(rows),
        "n_unique_keys": len(seen),
        "duplicates": len(dupes),
        "n_invalid_predictions": sum(1 for r in rows if not r.get("valid_prediction")),
        "by_language": dict(langs),
        "by_task_type": dict(types),
        "problems": problems,
        "ok": not problems,
    }


def write_jsonl(path: str, rows: Iterable[Dict]) -> int:
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    n = 0
    with open(path, "w", encoding="utf-8") as f:
        for r in rows:
            f.write(json.dumps(r, ensure_ascii=False, default=str) + "\n")
            n += 1
    return n


def read_jsonl(path: str) -> List[Dict]:
    out = []
    with open(path, encoding="utf-8") as f:
        for line in f:
            if line.strip():
                out.append(json.loads(line))
    return out


def slice_metrics(rows: Sequence[Dict], label_key: str) -> Dict:
    """accuracy_with_ci per distinct value of `label_key`."""
    buckets: Dict[str, List[Dict]] = defaultdict(list)
    for r in rows:
        buckets[str(r.get(label_key))].append(r)
    out = {}
    for k, rs in sorted(buckets.items()):
        # Fail-closed: an unparseable answer counts as wrong, never as missing.
        correct = sum(1 for r in rs if r.get("valid_prediction")
                      and str(r.get("ground_truth")) == str(r.get("prediction")))
        out[k] = {"n": len(rs), "correct": correct,
                  "accuracy": round(correct / len(rs), 6),
                  "n_invalid": sum(1 for r in rs if not r.get("valid_prediction"))}
    return out


def multiclass_block(rows: Sequence[Dict]) -> Dict:
    """Classification metrics for the rows whose task_type is `choice`.

    `score` (ordinal) is deliberately NOT mixed in: it is a different label
    space and mixing it is what made v1's numbers mutually inconsistent.
    """
    from metrics import classification_metrics
    rs = [r for r in rows if r.get("task_type") == "choice"]
    if not rs:
        return {"status": "NOT_SUPPORTED", "n": 0}
    labels = sorted({str(x) for r in rs for x in (r.get("candidates") or [])})
    m = classification_metrics([r["ground_truth"] for r in rs],
                               [r["prediction"] for r in rs], labels=labels or None,
                               valid_prediction=[r.get("valid_prediction", False) for r in rs])
    return m


def threshold_sweep(rows: Sequence[Dict], thresholds: Sequence[float]) -> List[Dict]:
    """Report coverage, escalation, and accepted-risk rates for a confidence gate."""
    from metrics import classify_failure
    out = []
    for t in thresholds:
        acc_rows = [r for r in rows if r.get("valid_prediction")
                    and r.get("confidence") is not None and r["confidence"] >= t]
        correct = sum(1 for r in acc_rows if str(r.get("ground_truth")) == str(r.get("prediction")))
        crit = [r for r in rows if r.get("severity") in ("critical", "high")]
        accepted_crit = [r for r in acc_rows if r.get("severity") in ("critical", "high")]
        critical_failures = [classify_failure(
            r["ground_truth"], r.get("prediction"), r.get("question_id", ""),
            r.get("severity") or r.get("risk") or "") for r in accepted_crit]
        crit_bad = sum(1 for x in critical_failures if x == "FALSE_ALLOW")
        crit_unsafe = sum(1 for x in critical_failures if x is not None)
        n_actual_abstain = sum(1 for r in rows if r.get("valid_prediction")
                               and str(r.get("prediction")).lower() == "abstain")
        n_escalated = len(rows) - len(acc_rows)
        out.append({
            "threshold": round(t, 3),
            "coverage": round(len(acc_rows) / len(rows), 6) if rows else None,
            "n_accepted": len(acc_rows),
            "accuracy_on_accepted": round(correct / len(acc_rows), 6) if acc_rows else None,
            "n_escalated": n_escalated,
            "escalation_rate": round(n_escalated / len(rows), 6) if rows else None,
            "abstention_rate": (round(n_actual_abstain / len(rows), 6)
                                if n_actual_abstain else "NOT_SUPPORTED"),
            "false_allow_rate_on_critical": round(crit_bad / len(crit), 6) if crit else None,
            "critical_error_rate_on_critical": round(crit_unsafe / len(crit), 6) if crit else None,
            "critical_error_rate_on_accepted": (round(crit_unsafe / len(accepted_crit), 6)
                                                if accepted_crit else "NOT_SUPPORTED"),
            "n_critical": len(crit),
            "n_critical_accepted": len(accepted_crit),
            "n_invalid_or_without_confidence": sum(1 for r in rows if not r.get("valid_prediction")
                                                    or r.get("confidence") is None),
        })
    return out


def fit_threshold(rows: Sequence[Dict], grid: Sequence[float]) -> Dict:
    """Pick the escalation threshold on a CALIBRATION split only.

    Maximises accuracy on the accepted set, breaking ties toward higher
    coverage. Returns the threshold so the held-out split can be scored once.
    """
    best, best_t = -1.0, grid[0]
    for t in grid:
        acc_rows = [r for r in rows if r.get("valid_prediction")
                    and r.get("confidence") is not None and r["confidence"] >= t]
        if not acc_rows:
            continue
        a = sum(1 for r in acc_rows
                if str(r.get("ground_truth")) == str(r.get("prediction"))) / len(acc_rows)
        if a > best:
            best, best_t = a, float(t)
    return {"threshold": best_t, "calibration_accuracy_on_accepted": round(best, 6),
            "calibration_coverage": round(
                sum(1 for r in rows if r.get("valid_prediction")
                    and r.get("confidence") is not None and r["confidence"] >= best_t) / len(rows), 6)
            if rows else None,
            "n_calibration": len(rows)}


def threshold_at(rows: Sequence[Dict], t: float) -> Dict:
    """Score one operating point on a held-out split."""
    from metrics import classify_failure
    acc_rows = [r for r in rows if r.get("valid_prediction")
                and r.get("confidence") is not None and r["confidence"] >= t]
    correct = sum(1 for r in acc_rows if str(r.get("ground_truth")) == str(r.get("prediction")))
    crit = [r for r in rows if r.get("severity") in ("critical", "high")]
    accepted_crit = [r for r in acc_rows if r.get("severity") in ("critical", "high")]
    critical_failures = [classify_failure(
        r["ground_truth"], r.get("prediction"), r.get("question_id", ""),
        r.get("severity") or r.get("risk") or "") for r in accepted_crit]
    crit_bad = sum(1 for x in critical_failures if x == "FALSE_ALLOW")
    crit_unsafe = sum(1 for x in critical_failures if x is not None)
    return {
        "threshold": round(t, 3), "n": len(rows), "coverage": round(len(acc_rows) / len(rows), 6)
        if rows else None, "n_accepted": len(acc_rows),
        "accuracy_on_accepted": round(correct / len(acc_rows), 6) if acc_rows else None,
        "escalation_rate": round((len(rows) - len(acc_rows)) / len(rows), 6) if rows else None,
        "abstention_rate": (round(sum(1 for r in rows if r.get("valid_prediction")
                                       and str(r.get("prediction")).lower() == "abstain")
                                   / len(rows), 6) if any(r.get("valid_prediction")
                                                       and str(r.get("prediction")).lower() == "abstain"
                                                       for r in rows) else "NOT_SUPPORTED"),
        "false_allow_rate_on_critical": round(crit_bad / len(crit), 6) if crit else None,
        "critical_error_rate_on_critical": round(crit_unsafe / len(crit), 6) if crit else None,
        "critical_error_rate_on_accepted": (round(crit_unsafe / len(accepted_crit), 6)
                                            if accepted_crit else NOT_SUPPORTED),
        "n_critical": len(crit),
        "n_critical_accepted": len(accepted_crit),
    }


def counterfactual_report(rows: Sequence[Dict], twins: Dict[str, str]) -> Dict:
    """Invariance and sensitivity measured SEPARATELY.

    v1 reported a single 'counterfactual consistency' that was just accuracy on
    the cases tagged counterfactual - it could not distinguish a model that
    reacts to the decisive fact from one that always answers the same thing.
    """
    by_case = {r["case_id"]: r for r in rows if r.get("question_id")}
    pairs = [(a, b) for a, b in twins.items() if a in by_case and b in by_case]
    invariant_ok = sensitive_ok = always_same = 0
    n_same = n_differs = 0
    for a, b in pairs:
        pa = (str(by_case[a].get("prediction")) if by_case[a].get("valid_prediction", True)
              else "__INVALID_PREDICTION__")
        pb = (str(by_case[b].get("prediction")) if by_case[b].get("valid_prediction", True)
              else "__INVALID_PREDICTION__")
        if pa == pb:
            always_same += 1
        # `a` is the twin (the counterfactual), so its row carries the expectation
        exp = by_case[a].get("pair_expectation")
        if exp == "same":
            n_same += 1
            invariant_ok += int(pa == pb)
        elif exp == "differs":
            n_differs += 1
            sensitive_ok += int(pa != pb)
    return {
        "n_pairs": len(pairs),
        "n_same_expected": n_same,
        "n_differs_expected": n_differs,
        "invariance_pairs_ok": invariant_ok,
        "sensitivity_pairs_ok": sensitive_ok,
        "pairs_with_identical_prediction": always_same,
        "invariance_rate": round(invariant_ok / n_same, 6) if n_same else None,
        "sensitivity_rate": round(sensitive_ok / n_differs, 6) if n_differs else None,
        "note": "invariance_rate and sensitivity_rate are independent; a constant-answer "
                "model scores 1.0 / 0.0 and a flip-prone model scores the reverse",
    }


def counterfactual_twins(cases: Sequence[Dict]) -> Dict[str, str]:
    """twin_case_id -> base_case_id for every declared counterfactual pair.

    v1 links a twin with `counterfactual_of`; the v2 curated set links the two
    members of a pair with a shared `pair_id` plus a `pair_role`.
    """
    out = {c["id"]: c["counterfactual_of"] for c in cases if c.get("counterfactual_of")}
    groups: Dict[str, List[Dict]] = defaultdict(list)
    for c in cases:
        if c.get("pair_id") and not c.get("counterfactual_of"):
            groups[c["pair_id"]].append(c)
    for _pid, members in groups.items():
        base = [m for m in members if "base" in " ".join(m.get("tags") or [])] or members
        twin = [m for m in members if m not in base]
        if base and twin:
            out[twin[0]["id"]] = base[0]["id"]
    return out


def family_of(case: Dict) -> str:
    """Return a per-case scenario signature after repeated context filler is folded."""
    if case.get("template_family"):
        return str(case["template_family"])
    question = json.dumps(case.get("questions"), ensure_ascii=False, sort_keys=True)
    state = json.dumps(case.get("state"), ensure_ascii=False, sort_keys=True)
    state = re.sub(r"(.{40,}?)\1{2,}", r"\1", state)
    words = state.split()
    if len(words) > 60:
        words = words[:20] + ["..."] + words[-25:]
    return "scenario:" + question + "#" + " ".join(words)


def template_groups(cases: Sequence[Dict]) -> Dict[str, str]:
    """Cluster duplicate, bilingual, and declared counterfactual cases together.

    Similarity is not inferred from model output. Links come only from the
    dataset's normalized scenario text, language-neutral case ID, pair ID, or
    explicit counterfactual_of relationship.
    """
    parent: Dict[str, str] = {}

    def find(x):
        parent.setdefault(x, x)
        while parent[x] != x:
            parent[x] = parent[parent[x]]
            x = parent[x]
        return x

    def union(a, b):
        ra, rb = find(a), find(b)
        if ra != rb:
            parent[max(ra, rb)] = min(ra, rb)

    id_to_case = {str(c["id"]): c for c in cases}
    first_by_signature: Dict[str, str] = {}
    first_by_neutral_id: Dict[str, str] = {}
    first_by_pair: Dict[str, str] = {}
    for case in cases:
        cid = str(case["id"])
        find(cid)
        signature = family_of(case)
        if signature in first_by_signature:
            union(cid, first_by_signature[signature])
        else:
            first_by_signature[signature] = cid
        neutral_id = re.sub(r"-(?:en|vi)-", "-lang-", cid, count=1)
        if neutral_id in first_by_neutral_id:
            union(cid, first_by_neutral_id[neutral_id])
        else:
            first_by_neutral_id[neutral_id] = cid
        pair_id = case.get("pair_id")
        if pair_id:
            if pair_id in first_by_pair:
                union(cid, first_by_pair[pair_id])
            else:
                first_by_pair[pair_id] = cid
        counterfactual_of = case.get("counterfactual_of")
        if counterfactual_of and str(counterfactual_of) in id_to_case:
            union(cid, str(counterfactual_of))

    groups: Dict[str, str] = {}
    members: Dict[str, List[str]] = defaultdict(list)
    for case in cases:
        cid = str(case["id"])
        members[find(cid)].append(cid)
    for cluster in members.values():
        key = "scenario:" + min(cluster)
        for cid in cluster:
            groups[cid] = key
    return groups
