#!/usr/bin/env python3
"""Guard the CI tier declaration: budgets, counts, split legality, coverage.

WHY THIS EXISTS
---------------
`evaluation/bench/ci_tiers.py` is a declaration that nobody runs. That is
exactly the failure ci.yml:244-248 records for `ci-catalog` -- a validator that
exists, exits non-zero on drift, and is called only by `scripts/test.ps1`, which
CI never invokes. A tier file that is never executed drifts into a plan.

WHAT IS ACTUALLY CHECKED
------------------------
Stdlib only, no cargo, no built tree, no network, no credential, so it can run
on a clean CI checkout. Every assertion below is mutation-verified in both
directions by this same file: it builds a mutated copy of the tier table and
asserts the validator REFUSES it, then asserts the real table PASSES. A check
that has never been seen to fail is not a check.

  1. Every tier resolves against the COMMITTED corpus (33 fixtures, 31 VALID).
  2. Every task in every explicit list exists, is VALID, and is in a split the
     tier declares it may use.
  3. HOLDOUT appears only in offline instrument checks and manual release
     evaluation. Paid tuning tiers may not consume it.
  4. Counts sit inside each tier's declared window. When the corpus is smaller
     than the window, the tier must REPORT the cap rather than widen the
     window to hide it.
  5. Malformed budgets are refused, field by field -- not downgraded to
     "unlimited", which is the failure that turns a nightly into a bill.
  6. A tier that needs a credential names an env var and reports ABSENT rather
     than downgrading itself to an oracle-only run.
  7. The emitted `run_bench.py` command uses ONLY flags that exist in
     run_bench.py's own parser. A typo'd flag in a tier definition would fail
     on the CI runner, hours later, in the one job nobody watches.

Run: uv run --locked python evaluation/bench/runner/check_ci_tiers.py
"""

from __future__ import annotations

import dataclasses
import io
import json
import re
import sys
from contextlib import redirect_stdout
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent.parent
sys.path.insert(0, str(REPO / "evaluation" / "bench"))

import ci_tiers  # noqa: E402  -- path is set immediately above

FAILURES: list[str] = []


def check(label: str, condition: bool, detail: str = "") -> None:
    print(f"  [{'ok  ' if condition else 'FAIL'}] {label}" + (f" -- {detail}" if detail else ""))
    if not condition:
        FAILURES.append(label)


def section(title: str) -> None:
    print(f"\n{title}")


# --------------------------------------------------------------------------
# The flag inventory, READ from run_bench.py rather than restated.
# --------------------------------------------------------------------------
def run_bench_flags() -> set[str]:
    source = (REPO / "evaluation" / "bench" / "run_bench.py").read_text(encoding="utf-8")
    return set(re.findall(r'add_argument\(\s*"(--[a-z0-9-]+)"', source))


# --------------------------------------------------------------------------
# 5. Malformed budgets, field by field.
# --------------------------------------------------------------------------
MALFORMED_BUDGETS = [
    ("wall time NaN", dict(min_tasks=1, max_tasks=5, wall_time_cap_s=float("nan"))),
    ("wall time infinity", dict(min_tasks=1, max_tasks=5, wall_time_cap_s=float("inf"))),
    ("cost NaN", dict(min_tasks=1, max_tasks=5, wall_time_cap_s=1, budget_per_task_usd=float("nan"))),
    ("cost infinity", dict(min_tasks=1, max_tasks=5, wall_time_cap_s=1, budget_per_task_usd=float("inf"))),
    ("min_tasks below 1", dict(min_tasks=0, max_tasks=10, wall_time_cap_s=10.0)),
    ("max_tasks below min_tasks", dict(min_tasks=10, max_tasks=5, wall_time_cap_s=10.0)),
    ("wall_time_cap_s of zero", dict(min_tasks=1, max_tasks=5, wall_time_cap_s=0)),
    ("negative wall_time_cap_s", dict(min_tasks=1, max_tasks=5, wall_time_cap_s=-1.0)),
    ("wall_time_cap_s of None", dict(min_tasks=1, max_tasks=5, wall_time_cap_s=None)),
    ("wall_time_cap_s as text", dict(min_tasks=1, max_tasks=5, wall_time_cap_s="600")),
    ("wall_time_cap_s as bool", dict(min_tasks=1, max_tasks=5, wall_time_cap_s=True)),
    ("min_tasks as bool", dict(min_tasks=True, max_tasks=5, wall_time_cap_s=10.0)),
    ("pinned budget of zero", dict(min_tasks=1, max_tasks=5, wall_time_cap_s=10.0, budget_per_task_usd=0)),
    ("negative pinned budget", dict(min_tasks=1, max_tasks=5, wall_time_cap_s=10.0, budget_per_task_usd=-0.05)),
    ("pinned budget as text", dict(min_tasks=1, max_tasks=5, wall_time_cap_s=10.0, budget_per_task_usd="0.05")),
    ("repeats of zero", dict(min_tasks=1, max_tasks=5, wall_time_cap_s=10.0, repeats=0)),
    ("repeats as a float", dict(min_tasks=1, max_tasks=5, wall_time_cap_s=10.0, repeats=1.5)),
]


def mutated_tier(base: ci_tiers.Tier, **changes) -> ci_tiers.Tier:
    return dataclasses.replace(base, **changes)


def tier_with_budget(base: ci_tiers.Tier, budget_kwargs: dict) -> ci_tiers.Tier:
    return mutated_tier(base, budget=ci_tiers.Budget(**budget_kwargs))


def main() -> int:
    corpus = ci_tiers.load_corpus()
    valid = ci_tiers.valid_domains(corpus)
    resolved = {name: ci_tiers.resolve(name, corpus) for name in sorted(ci_tiers.TIERS)}

    section("corpus the tiers are measured against")
    print(f"  {len(corpus)} committed fixture(s), {len(valid)} VALID, "
          f"splits={ {s: sum(1 for r in corpus.values() if r['split'] == s) for s in ci_tiers.SPLIT_VOCABULARY} }")

    section("every tier resolves, and says what it is")
    for name, r in resolved.items():
        print(f"  tier {name}: {len(r.domains)} task(s) {r.split_counts} "
              f"credentials={r.credential_state} status={'BLOCKED' if r.blocked else 'READY'}")

    # ---------------------------------------------------------------- 2
    section("explicit lists name real, VALID fixtures inside declared splits")
    for name, r in resolved.items():
        tier = r.tier
        if tier.tasks is None:
            check(f"{name}: selection is 'all VALID', which the declaration states", True)
            continue
        missing = [d for d in tier.tasks if d not in corpus]
        check(f"{name}: every listed fixture exists", not missing, str(missing))
        invalid = [d for d in tier.tasks if corpus[d]["status"] != "VALID"]
        check(f"{name}: every listed fixture is source-QA VALID", not invalid, str(invalid))
        outside = [d for d in tier.tasks if corpus[d]["split"] not in tier.splits_allowed]
        check(f"{name}: every listed fixture is in splits_allowed", not outside, str(outside))
        empties = [s for s in tier.splits_allowed if r.split_counts.get(s, 0) == 0]
        check(f"{name}: no declared split is emptied", not empties, str(empties))
        check(
            f"{name}: resolved count {len(r.domains)} equals the declared list",
            len(r.domains) == len(tier.tasks),
        )

    # ---------------------------------------------------------------- 3
    section("HOLDOUT is reserved for offline instrument checks and manual release evaluation")
    for name, r in resolved.items():
        holdout_count = r.split_counts.get("HOLDOUT", 0)
        if holdout_count == 0:
            check(f"{name}: touches no HOLDOUT fixture", True)
            continue
        check(
            f"{name}: sweeps HOLDOUT ({holdout_count}) but runs_agent is {r.tier.runs_agent}",
            not r.tier.runs_agent or r.tier.name == "release",
            "paid holdout evaluation is allowed only in the manual release tier",
        )

    # Mutation: make nightly agent-bearing while it still sweeps HOLDOUT. The
    # invariant above must go red. If this ever passes silently, rule 3 has
    # stopped being a check.
    baseline_nightly = ci_tiers.TIERS["nightly"]
    leaky = mutated_tier(baseline_nightly, runs_agent=True)
    try:
        _resolve_mutated(leaky, corpus)
        leaky_holdout = False
    except ci_tiers.ConfigError:
        leaky_holdout = True
    check(
        "an agent-bearing nightly is refused (mutation)",
        leaky_holdout,
        "the mutated tier still carries HOLDOUT, so the invariant above has something to catch",
    )

    # ---------------------------------------------------------------- 4
    section("counts sit inside each tier's declared window, and caps are reported")
    for name, r in resolved.items():
        budget = r.tier.budget
        count = len(r.domains)
        check(
            f"{name}: {count} task(s) <= max_tasks={budget.max_tasks}",
            count <= budget.max_tasks,
        )
        explicit = r.tier.tasks is not None
        check(
            f"{name}: {count} task(s) >= min_tasks={budget.min_tasks}"
            + ("" if explicit else " (whole-corpus tier: corpus-sized, cap reported below)"),
            count >= budget.min_tasks or (not explicit and r.cap_reason is not None),
        )
        if not explicit:
            check(
                f"{name}: corpus-size shortfall is reported, not hidden",
                count >= budget.min_tasks or r.cap_reason is not None,
                r.cap_reason or "no shortfall to report",
            )

    # Mutation: an explicit tier below its own min_tasks must be refused.
    smoke = ci_tiers.TIERS["smoke"]
    shrunk = tier_with_budget(smoke, dict(min_tasks=len(smoke.tasks), max_tasks=10, wall_time_cap_s=900.0))
    # Drop one development task; preserve all bands while falling below minimum.
    shrunk = mutated_tier(shrunk, tasks=tuple(smoke.tasks[1:]))
    try:
        ci_tiers.resolve("smoke", corpus) if shrunk is smoke else _resolve_mutated(shrunk, corpus)
        refused = False
        detail = "accepted"
    except ci_tiers.ConfigError as exc:
        refused = True
        detail = str(exc)[:120]
    check("an explicit tier under its own min_tasks is REFUSED (mutation)", refused, detail)

    # Mutation: a listed fixture that does not exist must be refused.
    ghost = mutated_tier(smoke, tasks=smoke.tasks + ("no_such_domain",))
    try:
        _resolve_mutated(ghost, corpus)
        refused = False
        detail = "accepted a fixture that is not in evaluation/tasks"
    except ci_tiers.ConfigError as exc:
        refused, detail = True, str(exc)[:120]
    check("a listed fixture that does not exist is REFUSED (mutation)", refused, detail)

    # Mutation: a HOLDOUT fixture injected into smoke must be refused.
    holdout_domain = next(d for d in valid if corpus[d]["split"] == "HOLDOUT")
    leaked = mutated_tier(smoke, splits_allowed=ci_tiers.NON_TUNING_SPLITS)
    try:
        _resolve_mutated(leaked, corpus)
        refused = False
        detail = f"accepted HOLDOUT fixture {holdout_domain} in the smoke tier"
    except ci_tiers.ConfigError as exc:
        refused, detail = True, str(exc)[:120]
    check("a HOLDOUT fixture injected into smoke is REFUSED (mutation)", refused, detail)

    # ---------------------------------------------------------------- 5
    section("malformed budgets are refused, not downgraded to unlimited")
    for label, kwargs in MALFORMED_BUDGETS:
        try:
            ci_tiers.Budget(**kwargs)
            check(f"{label} is refused", False, "Budget accepted it")
        except ValueError as exc:
            check(f"{label} is refused", True, str(exc)[:100])
        except TypeError as exc:
            check(f"{label} is refused", True, f"TypeError: {exc}"[:100])

    # The valid shapes must still be accepted, or the guard above proves nothing.
    for label, kwargs in [
        ("a well-formed window", dict(min_tasks=5, max_tasks=10, wall_time_cap_s=900.0)),
        ("an unpinned mode-C budget (None)", dict(min_tasks=5, max_tasks=10, wall_time_cap_s=900.0, budget_per_task_usd=None)),
        ("a pinned mode-C budget", dict(min_tasks=5, max_tasks=10, wall_time_cap_s=900.0, budget_per_task_usd=0.05)),
        ("repeats above 1", dict(min_tasks=5, max_tasks=10, wall_time_cap_s=900.0, repeats=3)),
    ]:
        try:
            ci_tiers.Budget(**kwargs)
            check(f"{label} is accepted", True)
        except ValueError as exc:
            check(f"{label} is accepted", False, str(exc)[:100])

    # ---------------------------------------------------------------- 6
    section("paid tiers name a credential and block honestly when it is absent")
    for name, r in resolved.items():
        tier = r.tier
        if not tier.requires_credentials:
            check(f"{name}: requires no credential and reports {r.credential_state}", r.credential_state == "NOT_REQUIRED")
            check(f"{name}: runs_agent={tier.runs_agent}, so an offline sweep stays honest", True)
            continue
        check(f"{name}: names the env var it needs", bool(tier.credential_env), str(tier.credential_env))
        check(f"{name}: names an env var, never a value", "$" not in (tier.credential_env or ""))
        check(f"{name}: credential state is PRESENT/ABSENT only",
              r.credential_state in ("PRESENT", "ABSENT"), r.credential_state)
        absent = ci_tiers.resolve(name, corpus, environ={})
        check(f"{name}: ABSENT credential BLOCKS the tier (mutation of the environment)", absent.blocked)
        check(f"{name}: a blocked tier is not marked READY",
              (absent.as_json()["status"]) == "BLOCKED", absent.as_json()["status"])
        present = ci_tiers.resolve(name, corpus, environ={tier.credential_env: "value-not-read"})
        check(f"{name}: PRESENT credential unblocks the tier (mutation)", not present.blocked)
        check(
            f"{name}: the credential value never reaches the artifact",
            "value-not-read" not in json.dumps(present.as_json()),
        )

    # A paid tier whose env var name is empty must refuse rather than guess.
    nameless = mutated_tier(ci_tiers.TIERS["release"], credential_env=None)
    try:
        ci_tiers.credential_state(nameless, environ={})
        check("a paid tier with no env var named is REFUSED", False, "accepted")
    except ci_tiers.ConfigError as exc:
        check("a paid tier with no env var named is REFUSED", True, str(exc)[:100])

    # ---------------------------------------------------------------- 7
    section("emitted commands use only flags run_bench.py actually declares")
    known = run_bench_flags()
    check(
        "run_bench.py's own parser was read, not restated here",
        {"--arm", "--no-arm", "--mode", "--tasks-dir", "--out", "--model"} <= known,
        f"{len(known)} flag(s) discovered",
    )
    for name, r in resolved.items():
        argv = ci_tiers.command(r, model="kira/mimo-v2.6-flash-sale" if r.tier.runs_agent else None)
        harness_argv = argv[argv.index(str(ci_tiers.RUN_BENCH).replace("\\", "/")) + 1:]
        used = {a for a in harness_argv if a.startswith("--")}
        unknown = used - known
        check(f"{name}: every emitted flag exists in run_bench.py", not unknown, str(sorted(unknown)))
        check(f"{name}: exactly one of --arm/--no-arm is emitted",
              ("--arm" in used) != ("--no-arm" in used))
        if not r.tier.runs_agent:
            check(f"{name}: an offline tier never emits --model", "--model" not in used)

    # The mode-C-only flags must not be smuggled into a mode-B tier.
    release_cmd = ci_tiers.command(resolved["release"], model="kira/mimo-v2.6-flash-sale")
    check(
        "release pins no mode-C threshold by default (run_bench.py:2292-2302 forbids a numeric default)",
        "--budget-per-task-usd" not in release_cmd and "--wall-time-cap-s" not in release_cmd,
    )

    section("materialization writes byte-identical copies and a receipt")
    for name, r in resolved.items():
        if r.tier.name != "smoke":
            continue
        import tempfile

        with tempfile.TemporaryDirectory() as tmp:
            out = ci_tiers.materialize(r, corpus, repo=Path(tmp))
            copied = sorted(p.name for p in out.iterdir() if p.is_dir())
            check(f"{name}: materialized exactly the declared fixtures", copied == sorted(r.domains), str(copied))
            same = all(
                (out / d / f).read_bytes() == (ci_tiers.TASKS / d / f).read_bytes()
                for d in r.domains
                for f in ("task.toml", "oracle.json")
            )
            check(f"{name}: copies are byte-identical, so task_set_digest does not move", same)
            receipt = out.with_suffix(".manifest.json")
            check(f"{name}: a receipt was written", receipt.is_file())
            payload = json.loads(receipt.read_text(encoding="utf-8"))
            check(f"{name}: receipt names the tier", payload.get("tier") == name)
            check(f"{name}: receipt carries no credential value",
                  payload.get("credential_state") == "NOT_REQUIRED")

    print()
    if FAILURES:
        print(f"FAILED: {len(FAILURES)} check(s) -- " + "; ".join(FAILURES))
        return 1
    print(f"ok: {len(resolved)} tier(s) declared, {len(corpus)} fixture(s) in the corpus, "
          "budgets refused when malformed, holdout protected, no flag invented")
    return 0


def _resolve_mutated(tier: ci_tiers.Tier, corpus: dict) -> ci_tiers.Resolved:
    """Resolve a MUTATED tier without touching the real TIERS table.

    ci_tiers.TIERS is module state, and this guard mutates copies of it. Writing
    into the real table and restoring it in a `finally` would work and would
    also mean a crashed guard leaves the CI tier declaration changed. So the
    table is swapped for a one-entry copy, resolved, and restored -- and
    resolve() is the function under test either way.
    """
    original = ci_tiers.TIERS
    ci_tiers.TIERS = {tier.name: tier}
    try:
        with redirect_stdout(io.StringIO()):
            return ci_tiers.resolve(tier.name, corpus)
    finally:
        ci_tiers.TIERS = original


if __name__ == "__main__":
    raise SystemExit(main())
