#!/usr/bin/env python3
"""Phase 7 parity protocol: modes A/B/C on top of the existing harness.

WHAT THIS MODULE IS, AND WHAT IT DELIBERATELY IS NOT

    It is an extension of the P1 harness, not a second harness. It loads tasks
    with `run_bench.load_tasks`, admits them with `admission.admit`, provisions
    with `runtime_runner.provision`, grades with `runtime_runner.grade` against
    the host-owned `source_qa` contract, and builds run manifests with the
    existing `manifest` module. It defines no dataset of its own and no scorer
    of its own: a second scorer would be a second, weaker opinion about what
    counts as solved, and the roadmap's failure mode ("đo sai rồi tin") starts
    exactly there.

    It adds four things the P1 harness does not produce, and only these four:
    the mode split (A harness / B product / C cost-normalized), the agent
    failure taxonomy with a primary partition and overlapping secondary tags
    (P7.2), paired per-task deltas under a method registered before the run
    (P7.3), and the minimum-evidence gate that decides whether any parity word
    may be used at all.

THE THREE RULES THIS FILE ENFORCES MECHANICALLY

    1. Modes are never pooled. A verdict names the mode that earned it. Mode B
       is a product result and must never be reported as harness parity; mode A
       measures orchestration and must never be reported as a product result.

    2. A raw numerator/denominator travels with every rate, and every rate is
       an interval. "The Claude CLI solved 3 of 10" and "22% solved" are not the
       same claim; only one of them survives contact with a repeat.

    3. Missing evidence is UNKNOWN, never zero. Missing cost produces no
       cost-normalized score (not a score of 0). An unknown failure cause is
       the explicit `UNKNOWN` primary (not silently attributed to the model).
       An unmatched manifest field is NOT_COMPARABLE (not "assumed equal").

Stdlib only, like every other module under `evaluation/bench`.
"""

from __future__ import annotations

import json
import math
from pathlib import Path
from typing import Any, Iterable, Sequence

import manifest as manifest_mod

PROTOCOL_VERSION = "parity-protocol-v1"
OPENCODE_PROTOCOL_VERSION = "parity-protocol-v2-opencode"
REPO = Path(__file__).resolve().parent.parent.parent
DEFAULT_PROTOCOL = REPO / "evaluation" / "datasets" / "parity-protocol.json"

Z_95 = 1.959963984540054

SOLVED = "solved"
FAILED = "failed"
UNKNOWN_VERDICT = "unknown"

PRIMARY_MODEL = "model"
PRIMARY_TOOL = "tool"
PRIMARY_CONTEXT = "context"
PRIMARY_VERIFICATION = "verification"
PRIMARY_HARNESS = "harness"
PRIMARY_EXTERNAL = "external"
PRIMARY_UNKNOWN = "UNKNOWN"

# Every secondary tag this module recognises. Mirrors
# failure_taxonomy.secondary in the pinned protocol; a tag outside this set is
# reported as `unrecognised_tags` rather than being quietly accepted, because an
# unrecognised tag is either taxonomy drift or evidence nobody classified.
SECONDARY_TAGS: tuple[str, ...] = (
    "timeout", "rate_limited", "provider_error", "provider_5xx", "timeout_provider",
    "empty_provider_response", "connection_reset", "empty_output", "refused",
    "budget_exhausted", "context_truncated", "context_overflow", "wrong_answer",
    "incomplete_answer", "verification_failed", "tool_error", "missing_tool",
    "unreadable_source", "harness_crash", "malformed_report", "not_configured",
    "approval_blocked", "unscoped_answer",
)

# Evidence that a failure came from the OTHER side of the wire. Booked as
# `external`, never as `model`: an outage or a rate limit is not a capability
# result, and P7.2 explicitly forbids assigning an external failure to the model.
EXTERNAL_EVIDENCE = (
    "rate_limited", "provider_error", "provider_5xx", "timeout_provider",
    "empty_provider_response", "connection_reset",
)
MODEL_EVIDENCE = ("wrong_answer", "incomplete_answer", "empty_output")
HARNESS_EVIDENCE = ("harness_crash", "malformed_report", "not_configured", "approval_blocked")
TOOL_EVIDENCE = ("tool_error", "missing_tool", "unreadable_source")
CONTEXT_EVIDENCE = ("context_truncated", "context_overflow")
VERIFICATION_EVIDENCE = ("verification_failed", "unscoped_answer")

VERDICT_PARITY = "PARITY"
VERDICT_NOT_PARITY = "NOT_PARITY"
VERDICT_PRELIMINARY = "PRELIMINARY"
VERDICT_INCONCLUSIVE = "INCONCLUSIVE"
VERDICT_NOT_COMPARABLE = "NOT_COMPARABLE"

# A verdict may only be a registered result when the operator ALSO registered the
# equivalence bound before the run. Absent one, an even perfect comparison stays
# PRELIMINARY: "the other arm lost" is not "the two are equivalent", and only a
# pre-declared bound turns the first into the second.
EQUIVALENCE_BOUND_P = 0.05


class ProtocolError(ValueError):
    """The protocol file is missing something a verdict would have to invent."""


# --------------------------------------------------------------------------
# protocol loading and validation
# --------------------------------------------------------------------------


def load_protocol(path: Path | str | None = None) -> dict[str, Any]:
    """Load and validate the pinned protocol. Raises rather than defaulting.

    Defaulting a missing field here would be indistinguishable from pinning it:
    a parity protocol that silently supplies its own budget or its own coverage
    floor is not preregistered, it is retroactive.
    """
    target = Path(path) if path else DEFAULT_PROTOCOL
    if not target.is_file():
        raise ProtocolError(
            f"pinned parity protocol not found: {target}. Every mode budget, statistical method "
            "and coverage floor must be written down BEFORE a run; there is no default to fall back to."
        )
    try:
        protocol = json.loads(target.read_text(encoding="utf-8"))
    except json.JSONDecodeError as exc:
        raise ProtocolError(f"{target} is not valid JSON: {exc}") from exc
    validate_protocol(protocol)
    protocol["_source"] = str(target)
    return protocol


def validate_protocol(protocol: dict[str, Any]) -> None:
    """Refuse a protocol that cannot support a verdict. Raises on the first gap.

    Every check below is a field a verdict would otherwise have to invent at
    report time: an unregistered statistical method, a coverage floor that is a
    guess, a corpus that has not declared whether parity may be claimed from it.
    """
    if not isinstance(protocol, dict):
        raise ProtocolError("the protocol must be an object")
    if protocol.get("version") not in (PROTOCOL_VERSION, OPENCODE_PROTOCOL_VERSION):
        raise ProtocolError(
            f"protocol version {protocol.get('version')!r} is not registered; a verdict "
            "produced under an unregistered protocol version cannot be compared with one produced "
            "under another"
        )
    if protocol.get("version") == OPENCODE_PROTOCOL_VERSION:
        registered_arms = protocol.get("arms")
        if not isinstance(registered_arms, dict) or "opencode-cli" not in registered_arms:
            raise ProtocolError("OpenCode protocol registration must declare the opencode-cli arm")
    corpus = protocol.get("corpus")
    if not isinstance(corpus, dict) or "parity_claim_allowed" not in corpus:
        raise ProtocolError(
            "corpus.parity_claim_allowed must be declared. Without it, whether a parity word may be "
            "used is decided by whoever writes the report -- which is the thing being prevented."
        )
    if not isinstance(corpus.get("measurement_scope"), str) or not corpus["measurement_scope"].strip():
        raise ProtocolError("corpus.measurement_scope must state what the corpus does and does not measure")
    methods = protocol.get("statistical_method")
    if not isinstance(methods, dict):
        raise ProtocolError("statistical_method must be an object")
    if methods.get("preregistered") is not True:
        raise ProtocolError(
            "statistical_method.preregistered must be true; an unregistered method is a description "
            "of what was done, not a decision made before it"
        )
    for field in ("rate_interval", "paired_test", "repeat_handling"):
        if field not in methods:
            raise ProtocolError(f"statistical_method.{field} is missing and a delta would be unreportable")
    repeat = methods.get("repeat_handling") or {}
    if repeat.get("collapse") != "first_repeat":
        raise ProtocolError(
            "repeat_handling.collapse must be declared. Repeats of one task are not independent "
            "observations, and an undeclared collapse rule is how 3 runs of 10 tasks becomes n=30."
        )
    if methods.get("rate_interval") != "wilson_95" or methods.get("paired_test") != "mcnemar_exact_two_sided":
        raise ProtocolError("only the implemented Wilson/McNemar methods may be registered")
    if not isinstance(corpus.get("parity_claim_allowed"), bool):
        raise ProtocolError("corpus.parity_claim_allowed must be a boolean")
    minimum = protocol.get("minimum_evidence")
    if not isinstance(minimum, dict):
        raise ProtocolError("minimum_evidence must be an object")
    for field in (
        "coverage_floor_distinct_tasks",
        "require_full_coverage_per_arm",
        "require_both_arms_model_measured",
        "require_physical_model_attempts_per_task",
        "require_primary_or_unknown_on_every_failure",
        "forbid_holdout_tasks",
    ):
        if field not in minimum:
            raise ProtocolError(f"minimum_evidence.{field} is missing; the gate would be partial")
    for field in ("coverage_floor_distinct_tasks", "require_physical_model_attempts_per_task"):
        value = minimum[field]
        if isinstance(value, bool) or not isinstance(value, int) or value <= 0:
            raise ProtocolError(f"minimum_evidence.{field} must be a positive integer")
    for field in ("require_full_coverage_per_arm", "require_both_arms_model_measured", "require_primary_or_unknown_on_every_failure"):
        if minimum[field] is not True:
            raise ProtocolError(f"minimum_evidence.{field} cannot disable an evidence gate")
    purpose = protocol.get("purpose")
    if purpose not in {"evaluation", "tuning"}:
        raise ProtocolError("purpose must explicitly distinguish evaluation from tuning")
    if type(minimum["forbid_holdout_tasks"]) is not bool:
        raise ProtocolError("forbid_holdout_tasks must be boolean")
    if purpose == "tuning" and not minimum["forbid_holdout_tasks"]:
        raise ProtocolError("tuning cannot consume HOLDOUT tasks")
    taxonomy = protocol.get("failure_taxonomy")
    if not isinstance(taxonomy, dict) or not taxonomy.get("primary"):
        raise ProtocolError("failure_taxonomy.primary must be a non-empty list")
    if PRIMARY_UNKNOWN not in taxonomy["primary"]:
        raise ProtocolError(
            "failure_taxonomy.primary must contain UNKNOWN. Every failure needs a primary label OR "
            "an explicit unknown; a taxonomy without the unknown has no place to put the failures "
            "that nobody can yet explain, so they get guessed."
        )
    if not isinstance(taxonomy.get("secondary"), list) or not taxonomy["secondary"]:
        raise ProtocolError("failure_taxonomy.secondary must be a non-empty list of overlapping tags")
    modes = protocol.get("modes")
    if not isinstance(modes, dict) or not {"A", "B", "C"}.issubset(modes):
        raise ProtocolError("modes must define A, B and C; the roadmap forbids pooling them")
    arms = protocol.get("arms")
    if not isinstance(arms, dict) or len(arms) < 2:
        raise ProtocolError("at least two arms must be declared; one arm has no comparison to make")
    for name, arm in arms.items():
        if not isinstance(arm, dict) or "is_windagent_runtime" not in arm:
            raise ProtocolError(
                f"arm {name!r} must declare is_windagent_runtime. A Claude CLI measurement and a "
                "WindAgent runtime measurement are different instruments; without this field a "
                "reader cannot tell which one produced a number."
            )


def mode_budget(protocol: dict[str, Any], mode: str) -> float | None:
    """The pinned per-task budget for mode C, or None when it is not pinned."""
    mode_c = (protocol.get("modes") or {}).get("C") or {}
    budget = mode_c.get("budget_usd_per_task")
    if budget is None or mode_c.get("budget_pinned") is not True:
        return None
    try:
        value = float(budget)
    except (TypeError, ValueError):
        return None
    return value if not isinstance(budget, bool) and math.isfinite(value) and value > 0 else None


# --------------------------------------------------------------------------
# manifests -- delegated to the existing manifest module
# --------------------------------------------------------------------------


def build_arm_manifest(protocol: dict[str, Any], arm_name: str, run: dict[str, Any]) -> dict[str, Any]:
    """Build the 23-field pinned manifest for one arm from a run's identity.

    Delegates to `manifest.build_manifest` so this file cannot become a second
    definition of what a pinned run is. Anything the run did not record is left
    UNKNOWN **with impact**, which `compare_manifests` then refuses to call
    comparable -- the refusal is the point, not a gap to be filled in later.

    The ACTUAL model is taken from the run record (for the Claude arm, the model
    the CLI reported), never from the intent in the protocol. A run that asked
    for one model and got another is the single most important thing a parity
    protocol can catch, and it cannot be caught if the manifest copies the
    requested string.
    """
    if arm_name not in (protocol.get("arms") or {}):
        raise ProtocolError(f"arm {arm_name!r} is not declared in the pinned protocol")
    gap = (
        f"{arm_name} did not record this condition. It is one of the 23 fields the pinned run "
        "manifest requires; until it is recorded, a parity claim rests on this gap rather than "
        "on evidence."
    )
    manifest = manifest_mod.build_manifest(
        dataset_sha=run.get("dataset_sha") or None,
        task_ids=run.get("task_ids"),
        target_repo_sha=run.get("target_repo_sha") or None,
        agent_sha_version=run.get("agent_sha_version") or None,
        model=run.get("model_actual") or manifest_mod.unknown(gap + " Model is the field a parity claim survives on."),
        provider=run.get("provider_actual") or manifest_mod.unknown(gap),
        context_limit=run.get("context_limit") or None,
        effort_reasoning=run.get("effort_reasoning") or None,
        timeout=run.get("timeout"),
        cost_token_ceiling=run.get("cost_token_ceiling") or None,
        retry_allowance=run.get("retry_allowance"),
        network_policy=run.get("network_policy") or None,
        filesystem_policy=run.get("filesystem_policy") or None,
        tool_permissions=run.get("tool_permissions") or None,
        cpu_ram=run.get("cpu_ram") or None,
        oracle_version=run.get("oracle_version") or None,
        harness_version=run.get("harness_version") or None,
        run_count=run.get("run_count"),
        random_seed=run.get("random_seed") or None,
        timestamp=run.get("timestamp") or None,
        arm_cohort=arm_name,
        execution_traces=run.get("execution_traces") or None,
    )
    return manifest


def assess_mode_a(left: dict[str, Any], right: dict[str, Any]) -> dict[str, Any]:
    """Mode A: may these two arms be differenced at all?

    Delegates to `manifest.compare_manifests`. The roadmap's rule is
    unconditional -- conditions that can move the result differ => the mode is
    NOT_COMPARABLE or the limitation is stated explicitly -- so the comparison's
    own verdict is the answer, and this function only adds the harness-specific
    reasons that are not manifest fields.

    `tool_permissions` and `timeout` are already LIMITING in `manifest._CLASSIFICATION`,
    so a mode A pair with different tool surfaces comes back LIMITED, not
    COMPARABLE, with the field named. That is the intended reading: a harness
    comparison whose tool surfaces differ measures tool surface too.
    """
    comparison = manifest_mod.compare_manifests(left, right)
    # The shared comparator treats two UNKNOWNs as an instrument gap. Mode A
    # requires evidence of equality, so that gap blocks this stricter consumer.
    expected_differences = {"agent_sha_version", "harness_version", "arm_cohort"}
    comparison["limitations"] = [x for x in comparison["limitations"] if x["field"] not in expected_differences]
    for field in manifest_mod.PINNED_FIELDS:
        if field in expected_differences or manifest_mod.classification(field) == manifest_mod.DESCRIPTIVE:
            continue
        if manifest_mod.is_unknown(left.get(field)) and manifest_mod.is_unknown(right.get(field)):
            comparison["blocking"].append({"field": field, "reason": "UNKNOWN on both arms is not evidence of equality"})
    comparison["verdict"] = (manifest_mod.NOT_COMPARABLE if comparison["blocking"] else
                             manifest_mod.LIMITED if comparison["limitations"] else manifest_mod.COMPARABLE)
    verdict = comparison["verdict"]
    notes: list[str] = []
    left_model = manifest_mod.is_unknown(left.get("model")) or manifest_mod.is_unknown(right.get("model"))
    if left_model:
        notes.append(
            "Mode A requires the same model on both arms. The model was not recorded, so an "
            "identical-model claim has no evidence behind it."
        )
    return {
        "mode": "A",
        "verdict": verdict,
        "comparable": verdict == manifest_mod.COMPARABLE,
        "blocking": comparison["blocking"],
        "limitations": comparison["limitations"],
        "unknown_both_sides": comparison["unknown_both_sides"],
        "unknown_one_side": comparison["unknown_one_side"],
        "mode_specific_notes": notes,
    }


# --------------------------------------------------------------------------
# failure taxonomy -- P7.2
# --------------------------------------------------------------------------


def classify_failure(record: dict[str, Any], taxonomy: dict[str, Any]) -> dict[str, Any]:
    """Assign exactly one primary label plus overlapping secondary tags.

    Precedence is evidence-first and fixed, so the same evidence always yields
    the same label: external evidence outranks everything (a rate limit during a
    model call is an outage, not a wrong answer), then harness (the instrument
    failed to produce a measurement), then context, tool and verification, then
    model -- the model is the LAST explanation, because it is the one that
    absorbs every failure nobody classified.

    When no evidence is present the primary is UNKNOWN. That is a real
    disposition with a stated impact, not a placeholder: it says the failure was
    observed and its cause was not established.
    """
    failure = record.get("failure") or {}
    tags = {str(t) for t in (failure.get("secondary") or []) if t}
    observed = failure.get("observed")
    if observed:
        tags.add(str(observed))
    # An unrecognised tag is reported, never silently dropped: a tag this file
    # does not know is either a taxonomy drift or evidence nobody classified.
    unknown_tags = sorted(tags - set(SECONDARY_TAGS))
    kept = sorted(tags)

    def has(group: Sequence[str]) -> bool:
        return any(t in kept for t in group)

    if has(EXTERNAL_EVIDENCE):
        primary = PRIMARY_EXTERNAL
    elif has(HARNESS_EVIDENCE):
        primary = PRIMARY_HARNESS
    elif has(CONTEXT_EVIDENCE):
        primary = PRIMARY_CONTEXT
    elif has(TOOL_EVIDENCE):
        primary = PRIMARY_TOOL
    elif has(VERIFICATION_EVIDENCE):
        primary = PRIMARY_VERIFICATION
    elif has(MODEL_EVIDENCE):
        primary = PRIMARY_MODEL
    elif failure.get("primary") in set(taxonomy.get("primary") or []):
        primary = str(failure["primary"])
    else:
        primary = PRIMARY_UNKNOWN

    return {
        "task_id": record.get("task_id"),
        "arm": record.get("arm"),
        "primary": primary,
        "secondary": kept,
        "unrecognised_tags": unknown_tags,
        "reason": failure.get("reason") or (
            "no failure evidence was recorded, so the cause is UNKNOWN rather than attributed"
            if primary == PRIMARY_UNKNOWN
            else None
        ),
    }


def partition_failures(failures: Sequence[dict[str, Any]]) -> dict[str, Any]:
    """Primary partition (sums to the number of failures) and secondary counts.

    The two are reported separately and must not be added together: secondary
    tags overlap by design, so their counts legitimately exceed the number of
    failures. Publishing one number for both is how a taxonomy turns into a
    popularity contest between failure causes.
    """
    primary_counts: dict[str, int] = {}
    secondary_counts: dict[str, int] = {}
    for failure in failures:
        primary_counts[failure["primary"]] = primary_counts.get(failure["primary"], 0) + 1
        for tag in failure.get("secondary") or []:
            secondary_counts[tag] = secondary_counts.get(tag, 0) + 1
    primary_total = sum(primary_counts.values())
    secondary_total = sum(secondary_counts.values())
    return {
        "failures": primary_total,
        "primary_counts": dict(sorted(primary_counts.items())),
        "primary_sums_to_failures": primary_total == len(failures),
        "secondary_counts": dict(sorted(secondary_counts.items())),
        "secondary_total_tags": secondary_total,
        "secondary_overlap": secondary_total > primary_total,
        "note": "secondary tags overlap; their total is larger than the failure count by design and "
                "must never be presented as a partition",
    }


# --------------------------------------------------------------------------
# counts and intervals
# --------------------------------------------------------------------------


def wilson(solved: int, n: int, z: float = Z_95) -> tuple[float, float]:
    """Wilson score interval. NOT the normal approximation.

    Copied from run_p15_baseline.wilson rather than imported, for the same
    reason manifest.py stands alone: `run_p15_baseline` is a campaign script with
    side effects at import scope, and this module must stay importable by an
    offline check that spends nothing. The arithmetic is identical and the
    reason is documented once here and once there.
    """
    if n <= 0:
        return (0.0, 0.0)
    p = solved / n
    denom = 1 + z * z / n
    centre = (p + z * z / (2 * n)) / denom
    half = z * math.sqrt(p * (1 - p) / n + z * z / (4 * n * n)) / denom
    return (max(0.0, centre - half), min(1.0, centre + half))


def _binomial_two_sided_exact(successes: int, trials: int, p: float = 0.5) -> float:
    """Exact two-sided binomial p-value. Stdlib `math.comb`, no SciPy.

    This is the McNemar test's p-value: on discordant pairs the null is a coin
    flip, and the two-sided probability is the doubled smaller tail (capped at
    1). The normal approximation is not used because with 3 discordant pairs --
    the realistic case on a 30-task suite -- it is simply invalid.
    """
    if trials <= 0:
        return 1.0
    successes = min(successes, trials - successes)
    tail = sum(math.comb(trials, k) * (p ** k) * ((1 - p) ** (trials - k)) for k in range(successes + 1))
    return min(1.0, 2.0 * tail)


def summarise_arm(records: Sequence[dict[str, Any]]) -> dict[str, Any]:
    """Raw numerator/denominator, rate, Wilson interval, and the UNKNOWN ledger.

    Every count a verdict could be built on is here as an integer, so no reader
    has to reconstruct one from a rounded percentage. Unknowns and exclusions are
    counted separately from failures and are never folded into the denominator:
    a task that produced no verdict did not fail, and scoring it as a miss is the
    specific lie this function exists to prevent.
    """
    first = {}
    for row in sorted(records, key=lambda r: r.get("repeat_index", 0)):
        first.setdefault(str(row.get("task_id")), row)
    units = list(first.values())
    valid = [r for r in units if not r.get("excluded")]
    excluded = [r for r in units if r.get("excluded")]
    usable = [r for r in valid if r.get("verdict") in (SOLVED, FAILED)]
    unknown = [r for r in valid if r.get("verdict") not in (SOLVED, FAILED)]

    solved = [r for r in usable if r["verdict"] == SOLVED]
    failed = [r for r in usable if r["verdict"] == FAILED]
    denominator = len(usable)
    rate = (len(solved) / denominator) if denominator else None
    low, high = wilson(len(solved), denominator) if denominator else (None, None)

    costs = [r.get("cost") or {} for r in usable]
    costs_present = [c["total_usd"] for c in costs
                     if c.get("verified") is True and c.get("source") in ("provider_billing", "provider_generation")
                     and not isinstance(c.get("total_usd"), bool)
                     and isinstance(c.get("total_usd"), (int, float))
                     and math.isfinite(c["total_usd"]) and c["total_usd"] >= 0]
    missing_cost = len(usable) - len(costs_present)

    distinct = sorted({r.get("task_id") for r in usable})
    model_measured = [r.get("is_model_measurement") for r in usable]
    if model_measured and all(flag is True for flag in model_measured):
        is_model_measurement: bool | None = True
    elif model_measured and all(flag is False for flag in model_measured):
        is_model_measurement = False
    else:
        # Mixed arms answer no single question: part of the population was
        # measured by a model and part was replayed. UNKNOWN beats a guess.
        is_model_measurement = None
    return {
        "arm": (records[0].get("arm") if records else None),
        "score_kind": (records[0].get("score_kind") if records else None),
        "is_windagent_runtime": (records[0].get("is_windagent_runtime") if records else None),
        "is_model_measurement": is_model_measurement,
        "raw": {
            "records": len(records),
            "valid_tasks": len(valid),
            "excluded": len(excluded),
            "usable_verdicts": denominator,
            "solved": len(solved),
            "failed": len(failed),
            "unknown": len(unknown),
            "distinct_task_ids": len(distinct),
        },
        "coverage": (denominator / len(valid)) if valid else None,
        "rate": rate,
        "rate_interval_95": {"method": "wilson_95", "low": low, "high": high},
        "unknown_task_ids": sorted(str(r.get("task_id")) for r in unknown),
        "excluded_task_ids": sorted(str(r.get("task_id")) for r in excluded),
        "exclusion_reasons": [
            {"task_id": r.get("task_id"), "reason": r.get("exclusion_reason")} for r in excluded
        ],
        "cost": {
            "tasks_with_cost": len(costs_present),
            "tasks_missing_cost": missing_cost,
            "total_usd": (sum(costs_present) if costs_present else None),
            "complete": missing_cost == 0 and denominator > 0,
        },
    }


def paired_comparison(
    left_records: Sequence[dict[str, Any]],
    right_records: Sequence[dict[str, Any]],
    protocol: dict[str, Any],
) -> dict[str, Any]:
    """Paired per-task deltas under the preregistered method.

    Pairing is by task_id, and ONLY on tasks where both arms produced a verdict.
    A task one arm never measured is reported in `unpaired_task_ids` rather than
    counted as a loss for the arm that was measured: that is a coverage gap, and
    silently dropping it would bias the delta toward whichever arm had fewer
    drops.

    Repeats are collapsed to `first_repeat` BEFORE pairing, and disagreement is
    reported separately. Independent units in the denominator is the number of
    DISTINCT task ids -- not the number of rows.
    """
    method = protocol["statistical_method"]
    repeat_rule = (method.get("repeat_handling") or {}).get("collapse", "first_repeat")

    def collapse(records: Sequence[dict[str, Any]]) -> dict[str, dict[str, Any]]:
        grouped: dict[str, list[dict[str, Any]]] = {}
        for record in records:
            if record.get("excluded"):
                continue
            grouped.setdefault(str(record.get("task_id")), []).append(record)
        out: dict[str, dict[str, Any]] = {}
        disagreeing: list[str] = []
        for task_id, rows in grouped.items():
            rows = sorted(rows, key=lambda r: r.get("repeat_index", 0))
            verdicts = {r.get("verdict") for r in rows if r.get("verdict") in (SOLVED, FAILED)}
            if len(verdicts) > 1:
                disagreeing.append(task_id)
            if repeat_rule == "all_repeats":
                usable = [r for r in rows if r.get("verdict") in (SOLVED, FAILED)]
                if not usable:
                    continue
                out[task_id] = {
                    "solved": sum(1 for r in usable if r["verdict"] == SOLVED) / len(usable),
                    "raw": sorted(str(r.get("verdict")) for r in usable),
                }
            else:
                first = rows[0]
                if first.get("verdict") in (SOLVED, FAILED):
                    out[task_id] = {"solved": first["verdict"] == SOLVED, "raw": [first["verdict"]]}
        return out, disagreeing  # type: ignore[return-value]

    left_collapsed, left_disagree = collapse(left_records)
    right_collapsed, right_disagree = collapse(right_records)

    paired_ids = sorted(set(left_collapsed) & set(right_collapsed))
    unpaired = sorted((set(left_collapsed) ^ set(right_collapsed)))

    both_solved = only_left = only_right = neither = 0
    deltas: list[float] = []
    for task_id in paired_ids:
        left_hit = left_collapsed[task_id]["solved"]
        right_hit = right_collapsed[task_id]["solved"]
        deltas.append(float(left_hit) - float(right_hit))
        if left_hit and right_hit:
            both_solved += 1
        elif left_hit:
            only_left += 1
        elif right_hit:
            only_right += 1
        else:
            neither += 1

    left_solved = sum(1 for t in paired_ids if left_collapsed[t]["solved"])
    right_solved = sum(1 for t in paired_ids if right_collapsed[t]["solved"])
    discordant = only_left + only_right
    p_value = _binomial_two_sided_exact(only_left, discordant) if discordant else 1.0
    mean_delta = (sum(deltas) / len(deltas)) if deltas else None

    return {
        "method": method.get("paired_test"),
        "delta_definition": method.get("delta"),
        "repeat_handling": {"rule": repeat_rule, "independent_units": "distinct_task_ids"},
        "paired_task_ids": paired_ids,
        "paired_n": len(paired_ids),
        "unpaired_task_ids": unpaired,
        "independent_units": len(paired_ids),
        "concordant": {"both_solved": both_solved, "both_failed": neither},
        "discordant": {"left_only": only_left, "right_only": only_right, "total": discordant},
        "paired_solved": {"left": left_solved, "right": right_solved},
        "paired_delta": mean_delta,
        "paired_delta_per_task": {task_id: delta for task_id, delta in zip(paired_ids, deltas)},
        "p_value": p_value,
        "significance_alpha": EQUIVALENCE_BOUND_P,
        "significant": p_value < EQUIVALENCE_BOUND_P,
        "repeat_variance": {
            "left_disagreeing_task_ids": sorted(left_disagree),
            "right_disagreeing_task_ids": sorted(right_disagree),
            "left_disagreement_rate": (len(left_disagree) / len(left_collapsed)) if left_collapsed else None,
            "right_disagreement_rate": (len(right_disagree) / len(right_collapsed)) if right_collapsed else None,
        },
    }


# --------------------------------------------------------------------------
# the minimum-evidence gate
# --------------------------------------------------------------------------


def minimum_evidence_report(
    protocol: dict[str, Any],
    mode: str,
    left: dict[str, Any],
    right: dict[str, Any],
    manifest_assessment: dict[str, Any] | None = None,
    cost_budget: float | None = None,
) -> list[str]:
    """Every clause that is NOT met. An empty list means the comparison earned a word.

    These are refusals rather than warnings because the failure mode being
    defended against is a report that reads exactly like a real one.
    """
    minimum = protocol["minimum_evidence"]
    corpus = protocol["corpus"]
    unmet: list[str] = []

    for side, summary in (("left", left), ("right", right)):
        raw = summary.get("raw") or {}
        if raw.get("distinct_task_ids", 0) < int(minimum["coverage_floor_distinct_tasks"]):
            unmet.append(
                f"{side} arm measured {raw.get('distinct_task_ids', 0)} distinct tasks, below the "
                f"pinned coverage floor of {minimum['coverage_floor_distinct_tasks']}. The floor is not "
                "a power guarantee; it is the point below which a delta is not reported at all."
            )
        if minimum.get("require_full_coverage_per_arm") and raw.get("unknown", 0) > 0:
            unmet.append(
                f"{side} arm has {raw['unknown']} task(s) with no verdict. A task that produced no "
                "measurement did not fail, so the rate below is over a smaller population than the "
                "task list suggests."
            )
        if raw.get("excluded", 0) > 0:
            unmet.append(
                f"{side} arm excluded {raw['excluded']} task(s) from the population. Excluded tasks are "
                "reported, not scored."
            )
        if minimum.get("require_both_arms_model_measured") and summary.get("is_model_measurement") is not True:
            unmet.append(
                f"{side} arm is not a model measurement (`is_model_measurement` is "
                f"{summary.get('is_model_measurement')!r}). A scripted/replayed arm measures the "
                "instrument, not the model, and cannot be differenced against a real one."
            )

    floor_unused = int(minimum["require_physical_model_attempts_per_task"])
    del floor_unused  # applied per record by fake_model_calls(), not from a summary

    if minimum.get("require_primary_or_unknown_on_every_failure"):
        for side, summary in (("left", left), ("right", right)):
            partition = summary.get("failure_partition") or {}
            if partition and not partition.get("primary_sums_to_failures", True):
                unmet.append(f"{side} arm's failure primary partition does not sum to its failure count")
            for failure in summary.get("failures") or []:
                if not failure.get("primary"):
                    unmet.append(
                        f"{side} arm task {failure.get('task_id')} failed without a primary label or an "
                        "explicit UNKNOWN. Every failure needs one of the two (P7.2)."
                    )

    if corpus.get("parity_claim_allowed") is not True:
        unmet.append(
            "the pinned corpus does not permit a parity claim: "
            + str(corpus.get("parity_claim_block_reason") or corpus.get("measurement_scope"))
        )

    if mode == "A":
        if manifest_assessment is None:
            unmet.append(
                "mode A ran without a manifest comparison, so nothing established that the two arms "
                "asked the same question"
            )
        elif not manifest_assessment.get("comparable"):
            named = "; ".join(str(item.get("field")) for item in (manifest_assessment.get("blocking") or []))
            limited = "; ".join(str(item.get("field")) for item in (manifest_assessment.get("limitations") or []))
            detail = f" differing on {named}" if named else (f" with stated limitations on {limited}" if limited else "")
            unmet.append(
                f"mode A manifest comparison is {manifest_assessment.get('verdict')}{detail}. "
                "Conditions that can move the result differ, so the pair is not a like-for-like "
                "harness comparison."
            )

    if mode == "C":
        if cost_budget is None:
            unmet.append(
                "mode C needs a per-task budget pinned in the protocol before the run "
                "(modes.C.budget_pinned is false). No budget means no cost-normalized comparison."
            )
        for side, summary in (("left", left), ("right", right)):
            cost = summary.get("cost") or {}
            if not cost.get("complete"):
                unmet.append(
                    f"{side} arm has {cost.get('tasks_missing_cost', '?')} task(s) with no recorded cost. "
                    "Cost is UNKNOWN, not zero, and no cost-normalized score is emitted for this mode."
                )

    if minimum.get("forbid_holdout_tasks"):
        for side, summary in (("left", left), ("right", right)):
            holdout = summary.get("holdout_task_ids") or []
            if holdout:
                unmet.append(
                    f"{side} arm measured {len(holdout)} HOLDOUT task(s) ({', '.join(map(str, holdout))}). "
                    "Holdout contamination is a protocol violation, not a limitation: those tasks are "
                    "excluded from the population and the run is reported as contaminated."
                )

    for side, summary in (("left", left), ("right", right)):
        for offender in fake_model_calls(summary.get("records") or [], minimum["require_physical_model_attempts_per_task"]):
            unmet.append(f"{side}: {offender}")
    return unmet


def parity_verdict(
    protocol: dict[str, Any],
    mode: str,
    left: dict[str, Any],
    right: dict[str, Any],
    manifest_assessment: dict[str, Any] | None = None,
    cost_budget: float | None = None,
) -> dict[str, Any]:
    """The single place a parity word may be produced.

    Order matters and is deliberate: a NOT_COMPARABLE pair never gets as far as
    a statistic, because differencing two runs that answered different questions
    produces a number with no meaning. INCONCLUSIVE outranks the statistical
    result for the same reason -- no registered comparison, no registered
    result. Only when the comparison is valid AND the minimum evidence holds do
    the counts become a verdict at all.
    """
    mode = str(mode).upper()
    if mode not in {"A", "B", "C"}:
        raise ProtocolError(f"mode must be A, B or C; {mode!r} is not one of the three registered modes")

    unmet = minimum_evidence_report(protocol, mode, left, right, manifest_assessment, cost_budget)

    if mode == "A" and manifest_assessment is not None and manifest_assessment.get("verdict") == manifest_mod.NOT_COMPARABLE:
        return {
            "mode": mode,
            "verdict": VERDICT_NOT_COMPARABLE,
            "unmet_evidence": unmet,
            "comparable": False,
            "may_claim_parity": False,
            "blocking": manifest_assessment.get("blocking"),
            "limitations": manifest_assessment.get("limitations"),
            "note": "the two arms did not answer the same question; no delta between them is a result",
        }

    paired = None
    if not unmet or all("cost" not in item for item in unmet):
        paired = paired_comparison(left.get("records") or [], right.get("records") or [], protocol)

    if any("no cost-normalized score" in item or "without a usable" in item for item in unmet):
        verdict = VERDICT_INCONCLUSIVE
    elif unmet:
        verdict = VERDICT_PRELIMINARY
    elif paired is None or paired.get("paired_n", 0) == 0:
        verdict = VERDICT_INCONCLUSIVE
        unmet = unmet + ["no task produced a verdict on both arms, so no paired comparison exists"]
    else:
        # McNemar tests a difference; non-significance does not prove equivalence.
        # This implementation has no registered equivalence CI/test and refuses
        # both PARITY and NOT_PARITY until that separate decision is implemented.
        verdict = VERDICT_PRELIMINARY
        unmet.append("no implemented preregistered equivalence test; a difference p-value is not an equivalence verdict")

    may_claim = verdict in (VERDICT_PARITY, VERDICT_NOT_PARITY)
    return {
        "mode": mode,
        "verdict": verdict,
        "unmet_evidence": unmet,
        "comparable": verdict not in (VERDICT_NOT_COMPARABLE, VERDICT_INCONCLUSIVE),
        "may_claim_parity": may_claim,
        "paired": paired,
        "scope_note": (
            "This corpus measures source identifier recall. It supports a harness comparison reported as "
            "PRELIMINARY, and supports no product or cost-normalized conclusion."
        ),
        "asymmetry_rule": protocol["verdict_ladder"]["asymmetry_rule"],
    }


def holdout_violations(records: Iterable[dict[str, Any]]) -> list[str]:
    """Task ids measured from the HOLDOUT split. An empty list is the requirement."""
    return sorted({str(r.get("task_id")) for r in records if str(r.get("split")) == "HOLDOUT"})


def fake_model_calls(records: Sequence[dict[str, Any]], minimum_attempts: int = 1) -> list[str]:
    """Records that claim a solve without a physical model call behind it.

    `is_model_measurement` is a claim the runner makes about itself; the
    telemetry counter is a fact. A record asserting the first while the second
    says zero has no measurement behind it -- this is the shape a forged or
    replayed verdict takes, so it is checked rather than trusted.
    """
    offenders: list[str] = []
    for record in records:
        if record.get("excluded") or record.get("verdict") not in (SOLVED, FAILED):
            continue
        attempts = record.get("physical_model_attempts")
        if record.get("is_model_measurement") is True and not isinstance(attempts, int):
            offenders.append(f"{record.get('task_id')}: claims a model measurement with no attempt counter")
        elif isinstance(attempts, bool) or (isinstance(attempts, int) and attempts < minimum_attempts):
            offenders.append(
                f"{record.get('task_id')}: scored solved with {attempts} physical model attempt(s)"
            )
    return offenders


def compare_arms(protocol: dict[str, Any], mode: str, left: dict[str, Any], right: dict[str, Any]) -> dict[str, Any]:
    """Offline comparison of normalized arm files; never fills provenance gaps."""
    validate_protocol(protocol)
    mode = mode.upper()
    if mode not in {"A", "B", "C"}:
        raise ProtocolError("mode must be A, B or C")
    summaries = []
    manifests = []
    for arm in (left, right):
        name = arm.get("arm")
        if name not in protocol["arms"]:
            raise ProtocolError(f"undeclared arm: {name!r}")
        records = arm.get("records")
        if not isinstance(records, list) or not all(isinstance(r, dict) for r in records):
            raise ProtocolError("each arm must contain a records array of objects")
        identities = set()
        for r in records:
            if not isinstance(r.get("task_id"), str) or not r["task_id"]:
                raise ProtocolError("every record needs a nonempty task_id")
            repeat = r.get("repeat_index", 0)
            if isinstance(repeat, bool) or not isinstance(repeat, int) or repeat < 0:
                raise ProtocolError("repeat_index must be a nonnegative integer")
            key = (r["task_id"], repeat)
            if key in identities:
                raise ProtocolError(f"duplicate task/repeat record: {key}")
            identities.add(key)
        summary = summarise_arm(records)
        summary["records"] = records
        summary["holdout_task_ids"] = holdout_violations(records)
        first_records = {}
        for record in sorted(records, key=lambda r: r.get("repeat_index", 0)):
            first_records.setdefault(record["task_id"], record)
        summary["failures"] = [classify_failure(r, protocol["failure_taxonomy"]) for r in first_records.values() if r.get("verdict") == FAILED]
        summary["failure_partition"] = partition_failures(summary["failures"])
        summaries.append(summary)
        manifests.append(arm.get("manifest") or build_arm_manifest(protocol, name, arm.get("identity") or {}))
    assessment = assess_mode_a(*manifests)
    # Population and oracle identity apply to every mode even when product
    # settings intentionally differ. Missing identity never establishes equality.
    blockers = [x for x in assessment["blocking"] if x["field"] in {"dataset_sha", "task_ids", "target_repo_sha", "oracle_version"}]
    if blockers:
        verdict = {"mode": mode, "verdict": VERDICT_NOT_COMPARABLE, "may_claim_parity": False,
                   "comparable": False, "blocking": blockers, "unmet_evidence": ["task population/oracle identity is not established"]}
    else:
        verdict = parity_verdict(protocol, mode, *summaries, assessment if mode == "A" else None,
                                 mode_budget(protocol, mode) if mode == "C" else None)
    if mode in {"B", "C"}:
        missing_actual = [f"{arm['arm']}.{field}" for arm, manifest in zip((left, right), manifests)
                          for field in ("model", "provider", "context_limit", "effort_reasoning", "tool_permissions", "timeout")
                          if manifest_mod.is_unknown(manifest.get(field))]
        if missing_actual:
            verdict.update(verdict=VERDICT_INCONCLUSIVE, may_claim_parity=False, comparable=False)
            verdict.setdefault("unmet_evidence", []).append("actual product settings UNKNOWN: " + ", ".join(missing_actual))
    declared_task_ids = []
    for arm, manifest in zip((left, right), manifests):
        entry = manifest.get("task_ids")
        declared = entry.get("value") if isinstance(entry, dict) else entry
        actual = sorted({r["task_id"] for r in arm["records"]})
        if not isinstance(declared, list) or sorted(declared) != actual:
            declared_task_ids.append(arm["arm"])
    if declared_task_ids:
        verdict.update(verdict=VERDICT_NOT_COMPARABLE, may_claim_parity=False, comparable=False)
        verdict.setdefault("unmet_evidence", []).append("manifest task_ids do not match records: " + ", ".join(declared_task_ids))
    return {"schema_version": 1, "protocol_version": protocol["version"], "mode": mode,
            "corpus_scope": protocol["corpus"]["measurement_scope"], "verdict": verdict,
            "manifest_assessment": assessment, "arms": summaries, "manifests": manifests,
            "cost_normalized_score": None,
            "limits": ["Offline fixtures exercise the report, not a model.",
                       "Cost normalization is withheld while scope/budget/billing evidence is unavailable."]}


__all__ = [
    "PROTOCOL_VERSION", "DEFAULT_PROTOCOL", "ProtocolError",
    "SOLVED", "FAILED", "UNKNOWN_VERDICT",
    "load_protocol", "validate_protocol", "mode_budget",
    "build_arm_manifest", "assess_mode_a",
    "classify_failure", "partition_failures",
    "summarise_arm", "paired_comparison", "wilson",
    "minimum_evidence_report", "parity_verdict",
    "holdout_violations", "fake_model_calls",
    "compare_arms",
    "VERDICT_PARITY", "VERDICT_NOT_PARITY", "VERDICT_PRELIMINARY",
    "VERDICT_INCONCLUSIVE", "VERDICT_NOT_COMPARABLE",
]
