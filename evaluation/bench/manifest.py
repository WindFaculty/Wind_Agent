"""Pinned run manifest for the P7 parity protocol.

The roadmap pins a run manifest as a precondition for claiming parity
(`docs/roadmap/WIND_AGENT_V2.md:421-427`): dataset SHA, task IDs, target repo SHA,
agent SHA/version, model, provider, context limit, effort/reasoning settings,
timeout, cost/token ceiling, retry allowance, network policy, filesystem policy,
tool permissions, CPU/RAM when it can affect the result, oracle version, harness
version, run count, random seed when there is one, timestamp -- plus config
digest, arm/cohort and execution traces.

Two rules from that paragraph are load-bearing, and this module exists to make
them mechanical rather than aspirational:

1. An unknown revision or setting is recorded as UNKNOWN **together with its
   impact**. The three forbidden serializations are: omitting the key, writing
   ``null``, and writing ``0``. Omission is indistinguishable from forgetting the
   field; ``null`` and ``0`` are indistinguishable from a real measurement of
   nothing. This repo separates a 0 that is empty from a 0 that is real
   everywhere else, and a manifest is exactly where that distinction is easiest
   to lose.
2. You may not claim equivalent environments without proof. So this module does
   not just RECORD a manifest; it compares two of them and refuses to call a pair
   comparable when the recorded evidence does not support the claim.

Standalone by construction: this module imports nothing from `run_bench`. The
precedent is `admission.py:100-109`, which declares a structural Protocol rather
than importing the real class to avoid a circular import -- `run_bench` imports
this module, so importing it back would be circular.
"""

from __future__ import annotations

import hashlib
import json
from typing import Any

SCHEMA_VERSION = 2

# --- the three classifications --------------------------------------------
#
# BLOCKING: a difference here means the two runs answered DIFFERENT questions, so
#   no delta between them is a result. dataset/task identity is the canonical
#   case.
# LIMITING: a difference here can move the score, so the comparison is allowed
#   but must be reported with the field named. Model, context limit, budget.
# DESCRIPTIVE: differs on every run by construction (timestamp, run id). These
#   must never block, or every pair becomes non-comparable and the guard gets
#   switched off -- which is the failure mode a too-strict comparator invites.
BLOCKING = "BLOCKING"
LIMITING = "LIMITING"
DESCRIPTIVE = "DESCRIPTIVE"

UNKNOWN = "UNKNOWN"
DECLARED = "DECLARED"

COMPARABLE = "COMPARABLE"
NOT_COMPARABLE = "NOT_COMPARABLE"
LIMITED = "LIMITED"

# The pinned field names, in the order the roadmap paragraph lists them. This
# tuple is the single source of truth: the contract guard asserts that a real
# emitted manifest has EXACTLY this key set, so dropping a name here is caught
# rather than silently shrinking the requirement.
#
# The Vietnamese label is carried alongside so an emitted UNKNOWN reads as
# something a human can act on ("this is what the missing field would have had to
# prove") instead of an opaque sentinel.
PINNED_FIELDS: tuple[str, ...] = (
    "dataset_sha",
    "task_ids",
    "target_repo_sha",
    "agent_sha_version",
    "model",
    "provider",
    "context_limit",
    "effort_reasoning",
    "timeout",
    "cost_token_ceiling",
    "retry_allowance",
    "network_policy",
    "filesystem_policy",
    "tool_permissions",
    "cpu_ram",
    "oracle_version",
    "harness_version",
    "run_count",
    "random_seed",
    "timestamp",
    "config_digest",
    "arm_cohort",
    "execution_traces",
)

assert len(PINNED_FIELDS) == 23, (
    f"the roadmap paragraph names 23 fields, got {len(PINNED_FIELDS)}. Shrinking this tuple "
    f"shrinks the requirement without anyone noticing, so it is refused at import."
)

_CLASSIFICATION: dict[str, str] = {
    "dataset_sha": BLOCKING,
    "task_ids": BLOCKING,
    "target_repo_sha": BLOCKING,
    "agent_sha_version": LIMITING,
    "model": LIMITING,
    "provider": LIMITING,
    "context_limit": LIMITING,
    "effort_reasoning": LIMITING,
    "timeout": LIMITING,
    "cost_token_ceiling": LIMITING,
    "retry_allowance": LIMITING,
    "network_policy": LIMITING,
    "filesystem_policy": LIMITING,
    "tool_permissions": LIMITING,
    "cpu_ram": LIMITING,
    "oracle_version": BLOCKING,
    "harness_version": LIMITING,
    "run_count": LIMITING,
    "random_seed": LIMITING,
    "timestamp": DESCRIPTIVE,
    "config_digest": DESCRIPTIVE,
    "arm_cohort": LIMITING,
    "execution_traces": DESCRIPTIVE,
}

assert set(_CLASSIFICATION) == set(PINNED_FIELDS), "every pinned field needs a classification"

# Parity modes from the roadmap table (docs/roadmap/WIND_AGENT_V2.md:409-413).
# Mode A compares harnesses, B compares products, C normalises by cost. They are
# independent and must never be pooled into one parity claim.
MODES: dict[str, str] = {
    "A": "harness comparison: same model/provider, different orchestration",
    "B": "product comparison: WindAgent vs competitor CLIs, real settings per arm",
    "C": "cost-normalized comparison: solved under a pinned per-task budget",
}

# Mode C's budget is only meaningful once PINNED. The roadmap calls $0.05/task and
# $0.10/task "candidate thresholds" that the owner pins in config BEFORE the run
# (:413), so the flags default to None -> UNKNOWN rather than to a number that
# could be picked after seeing the score.
MODE_C_BUDGET_FIELDS: tuple[str, ...] = ("cost_token_ceiling",)


def classification(field: str) -> str:
    """How a difference in `field` affects comparability."""
    return _CLASSIFICATION[field]


def known(value: Any) -> dict[str, Any]:
    """A declared value. `value` is kept verbatim -- no coercion, no defaulting.

    The `impact` key is OMITTED rather than set to null. A declared value has no
    impact to state, and a null in its place would put exactly the bare-null
    shape this contract forbids into every well-formed entry -- the sentinel for
    "we know this" must not be spelled like the sentinel for "we do not".
    """
    return {"state": DECLARED, "value": value}


def unknown(impact: str) -> dict[str, Any]:
    """An explicit UNKNOWN carrying the impact of not knowing it.

    `impact` is mandatory and must be non-empty: an UNKNOWN with no stated
    consequence cannot be weighed by `compare_manifests`, so it would be a
    sentinel that silently does nothing. Omitting the field instead is worse --
    that is indistinguishable from having forgotten to record it.
    """
    text = (impact or "").strip()
    if not text:
        raise ValueError("an UNKNOWN must state its impact; an empty impact is not a statement")
    return {"state": UNKNOWN, "value": None, "impact": text}


def is_unknown(entry: Any) -> bool:
    """True when `entry` is an UNKNOWN sentinel, or is missing/None outright.

    The `None` case matters: it is what a legacy artifact carries for a field
    this module never wrote, and it must be treated as UNKNOWN rather than as a
    value that happens to be absent. Otherwise an old artifact would compare
    EQUAL to a run that recorded the field properly.
    """
    if entry is None:
        return True
    if isinstance(entry, dict):
        return entry.get("state") == UNKNOWN
    # A bare scalar in the manifest is a legacy/hand-built shape. It is only
    # meaningful if it is a real value; None already returned above.
    return False


def _comparable_value(entry: Any) -> Any:
    """The value to compare, or a sentinel describing that there isn't one."""
    if is_unknown(entry):
        return None
    if isinstance(entry, dict):
        return entry.get("value")
    return entry


def _digest_payload(manifest: dict[str, Any]) -> dict[str, Any]:
    """The KNOWN knobs the config digest is computed over.

    Deliberately excludes the digest itself, and deliberately keeps UNKNOWN
    entries in the payload as their sentinel rather than dropping them: a digest
    that silently omits unknown fields collides exactly when two runs differed in
    something nobody recorded, which is the case the digest exists to catch.
    """
    return {k: v for k, v in manifest.items() if k != "config_digest"}


def compute_config_digest(manifest: dict[str, Any]) -> dict[str, Any]:
    """A digest over the recorded run conditions.

    Returns an UNKNOWN-with-impact when ANY knob is UNKNOWN. A digest computed
    over the known subset only would be a confident-looking number that cannot
    distinguish two runs differing in exactly the fields that were never
    recorded -- the same blind spot `harness.sha256` has, documented at
    RUNNER.md:696-701 (it hashes `run_bench.py` alone, so a rebuild of the
    measured binaries leaves it unchanged).
    """
    payload = _digest_payload(manifest)
    gaps = sorted(k for k, v in payload.items() if is_unknown(v))
    if gaps:
        return unknown(
            f"config digest withheld: {len(gaps)} recorded condition(s) are UNKNOWN ({', '.join(gaps)}). "
            "A digest over the known subset would not distinguish two runs that differ only in an "
            "unrecorded condition, so it is reported as UNKNOWN rather than as a number that looks "
            "authoritative."
        )
    canonical = json.dumps(payload, sort_keys=True, ensure_ascii=False, separators=(",", ":"))
    return known("sha256:" + hashlib.sha256(canonical.encode("utf-8")).hexdigest())


def build_manifest(**fields: Any) -> dict[str, Any]:
    """Build a manifest with ALL pinned fields present, always.

    Every pinned key appears exactly once. A caller that does not supply a field
    gets an UNKNOWN whose impact names what the missing field would have had to
    establish -- so the gap is actionable rather than merely visible. Callers that
    DO know why a field is unknown pass `field=unknown("...")`.

    `config_digest` is computed from the result, so it is a function of the
    recorded conditions rather than a value the caller can pass in. Passing one
    anyway raises, because a caller-supplied digest is a digest of nothing.
    """
    if "config_digest" in fields:
        raise ValueError(
            "config_digest is computed from the other fields; passing it in would make it a "
            "digest of nothing. Drop it from the call."
        )
    unknown_fields = sorted(k for k in fields if k not in PINNED_FIELDS)
    if unknown_fields:
        raise ValueError(
            f"not pinned manifest field(s): {unknown_fields}. Adding a field is a decision about "
            f"the roadmap contract, not a side effect; add it to PINNED_FIELDS deliberately."
        )
    manifest: dict[str, Any] = {}
    for field in PINNED_FIELDS:
        value = fields.get(field)
        if value is None:
            manifest[field] = unknown(
                f"{field} was not recorded by this run. It is one of the 23 conditions the pinned "
                f"run manifest requires (docs/roadmap/WIND_AGENT_V2.md:421-427); until it is "
                f"recorded, a claim that two runs had equivalent environments rests on this gap."
            )
        elif isinstance(value, dict) and "state" in value:
            manifest[field] = value
        else:
            manifest[field] = known(value)
    manifest["config_digest"] = compute_config_digest(manifest)
    return manifest


def upgrade_legacy_manifest(artifact: dict[str, Any]) -> dict[str, Any]:
    """Give a pre-manifest artifact an honest manifest.

    An artifact written before this module existed has no `parity_manifest` key.
    Synthesising one must not fabricate: the upgrade copies only what the
    artifact genuinely recorded, and everything else stays UNKNOWN. In
    particular a field the artifact holds as JSON `null` (as `ps_run17_arm.json`
    holds `agent.model` and `agent.provider`) upgrades to UNKNOWN, not to null --
    the null is the defect being fixed, not a value to carry forward.
    """
    existing = artifact.get("parity_manifest")
    if isinstance(existing, dict) and set(PINNED_FIELDS).issubset(existing):
        return existing

    def dig(*path: str) -> Any:
        cur: Any = artifact
        for key in path:
            if not isinstance(cur, dict):
                return None
            cur = cur.get(key)
        return cur

    return build_manifest(
        dataset_sha=dig("population", "task_set_digest"),
        task_ids=dig("population", "task_ids"),
        # `run.git` is the WINDAGENT repo's own HEAD (run_bench.py:219-240), not a
        # target-under-test SHA. Copying it into target_repo_sha would assert an
        # equivalence that was never established, so it is left UNKNOWN.
        target_repo_sha=None,
        harness_version=dig("run", "harness", "version"),
        timestamp=dig("run", "started_at"),
        arm_cohort=dig("arm"),
        model=dig("agent", "model"),
        provider=dig("agent", "provider"),
    )


def compare_manifests(left: dict[str, Any], right: dict[str, Any]) -> dict[str, Any]:
    """Decide whether two runs may be differenced, and say why not when they may not.

    The verdict is COMPARABLE, NOT_COMPARABLE or LIMITED:

    * A BLOCKING field that differs, or is UNKNOWN on EITHER side, is
      NOT_COMPARABLE. Unknown on one side is not agreement -- it is the absence of
      the evidence needed to claim the two runs asked the same question.
    * A LIMITING field that differs, or is UNKNOWN on either side, is LIMITED:
      the comparison proceeds but the field is named, so the report carries an
      explicit stated limitation rather than a bare verdict.
    * A DESCRIPTIVE field never blocks. `timestamp` differs on every pair by
      construction; blocking on it would make every pair non-comparable and get
      this function switched off.

    UNKNOWN on BOTH sides is reported separately from UNKNOWN on ONE side. The
    distinction is the difference between "the instrument has a gap" (a field no
    run records) and "these two runs cannot be compared" (one proves it, the
    other cannot). Conflating them would make a correct refusal and a bug
    indistinguishable -- the same shape as an empty 0 read as a real 0.
    """
    left = left if isinstance(left, dict) else {}
    right = right if isinstance(right, dict) else {}

    blocking: list[dict[str, Any]] = []
    limitations: list[dict[str, Any]] = []
    unknown_both: list[str] = []
    unknown_one: list[str] = []

    for field in PINNED_FIELDS:
        lv = _comparable_value(left.get(field))
        rv = _comparable_value(right.get(field))
        l_unknown = is_unknown(left.get(field))
        r_unknown = is_unknown(right.get(field))
        cls = _CLASSIFICATION[field]
        if l_unknown and r_unknown:
            unknown_both.append(field)
            continue
        if l_unknown or r_unknown:
            unknown_one.append(field)
            note = {
                "field": field,
                "classification": cls,
                "reason": "unknown on one side only",
                "impact": (left.get(field) or right.get(field) or {}).get("impact"),
            }
            (blocking if cls == BLOCKING else limitations).append(note)
            continue
        if cls == DESCRIPTIVE:
            # Recorded for the report, never allowed to decide the verdict.
            continue
        if lv != rv:
            note = {"field": field, "classification": cls, "left": lv, "right": rv}
            (blocking if cls == BLOCKING else limitations).append(note)

    if blocking:
        verdict = NOT_COMPARABLE
    elif limitations:
        verdict = LIMITED
    else:
        verdict = COMPARABLE

    return {
        "verdict": verdict,
        "comparable": verdict == COMPARABLE,
        "blocking": blocking,
        "limitations": limitations,
        # A field unknown on BOTH sides is an instrument gap, not a difference
        # between the runs. It never blocks, but it is reported so a green
        # verdict is never mistaken for a fully proven one.
        "unknown_both_sides": sorted(unknown_both),
        "unknown_one_side": sorted(unknown_one),
    }
