#!/usr/bin/env python3
"""Declare what each CI benchmark tier runs, and refuse to guess.

WHY THIS FILE EXISTS
--------------------
P1.6 (`docs/roadmap/WIND_AGENT_V2.md:219`) asks for three tiers: PR smoke,
scheduled nightly, manual release/parity. Before this file there was one
`ci-bench` job, `continue-on-error: true`, running `run_bench.py --no-arm`
over the WHOLE corpus with no task list and no budget. A tier that runs
everything with no ceiling is not a tier; it is the full benchmark wearing a
smoke test's name, and it is paid for in the wrong place (every PR) or the
right place with no cap (nightly).

WHAT THIS FILE IS AND IS NOT
----------------------------
It is a DECLARATION plus a validator. It never runs a model, never reads a
secret, never opens a network socket. It answers one question -- "given the
committed corpus, exactly which fixtures does tier X run, under what ceilings,
and is that legal?" -- and it answers fail-closed.

The task lists are explicit on purpose. An implicit selection (first N, or
"whatever is newest") produces a tier whose membership changes when unrelated
commits land, which means a red nightly cannot be attributed to anything. The
nightly tier is the one exception and it says so in its own field: it is
"every VALID fixture", because the roadmap's 30-100 window is only meaningful
against the whole corpus.

THE TWO CEILINGS ARE NOT THE SAME KIND OF NUMBER
-----------------------------------------------
- `min_tasks`/`max_tasks` bound the POPULATION. They are integers, checked.
- `budget_per_task_usd` is Mode C's pinned cost threshold. It is `None` by
  default, deliberately, because run_bench.py:2292-2302 explains why: a
  numeric default makes it possible to pick the threshold after seeing the
  score, which is the one thing a cost-normalized comparison must not allow.
  A tier that wants one has to write it down, here, before the run.

HOLDOUT IS RESERVED FOR INSTRUMENT CHECKS AND MANUAL EVALUATION
------------------------------------------------------
Offline smoke/nightly run no agent, expose no new model answer and report no
agent quality. Their oracle-only fixtures include all splits because the
existing loader refuses empty split bands. Paid release is a manual evaluation,
never a tuning loop. This corpus measures source-QA, not general coding parity.

CREDENTIALS ARE A NAMED ENV VAR, NOT A VALUE
--------------------------------------------
`Tier.credential_env` records the NAME. This module never reads the value, never
prints it, never writes it into an artifact. `credential_state()` reports only
PRESENT/ABSENT, because a CI log is a place where a secret ends up published.
A tier with `requires_credentials=True` that finds nothing reports BLOCKED with
exit code `EXIT_BLOCKED` -- it does not silently downgrade to an oracle-only run
and let the artifact imply a measurement that never happened.

Run:
    python evaluation/bench/ci_tiers.py --list
    python evaluation/bench/ci_tiers.py --tier smoke --json
    python evaluation/bench/ci_tiers.py --check
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import shutil
import sys
import subprocess
import tomllib
from dataclasses import dataclass
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent.parent
TASKS = REPO / "evaluation" / "tasks"
SOURCE_QA_MANIFEST = REPO / "evaluation" / "bench" / "tasks-source-qa.manifest.json"
RUN_BENCH = Path("evaluation") / "bench" / "run_bench.py"

# Exit codes. Deliberately distinct from run_bench.py's so a caller can tell
# "the tier configuration is broken" from "the benchmark ran and failed".
EXIT_OK = 0
EXIT_CONFIG_INVALID = 2
EXIT_BLOCKED = 3

# The split rule, MIRRORED, not re-owned. run_bench.py:139-160 is explicit that
# TASK_SPLITS is a mirror of Rust (`evaluation/wind-evaluation/src/tasks/mod.rs`)
# and that this file must not become a second source of truth. So the bands are
# copied here for the sole purpose of CROSS-CHECKING each task.toml's declared
# split, and `load_corpus()` fails when the two disagree. A mirror that checks
# itself is not a mirror; it is a typo detector, which is what this needs.
SPLIT_BANDS = ((60, "DEVELOPMENT"), (85, "REGRESSION"), (100, "HOLDOUT"))
SPLIT_VOCABULARY = frozenset(name for _, name in SPLIT_BANDS)

# Roadmap vocabulary -> harness enum. WIND_AGENT_V2.md:330 maps DEV ->
# Development, VALIDATION -> Regression, HOLDOUT -> Holdout "without changing the
# enum just to change the name".
VALIDATION_SPLIT = "REGRESSION"
HOLDOUT_SPLIT = "HOLDOUT"
NON_TUNING_SPLITS = ("DEVELOPMENT", "REGRESSION")


def split_of(task_id: str) -> str:
    """The band a task_id falls in, per the mirrored rule."""
    bucket = int(hashlib.sha256(task_id.encode("utf-8")).hexdigest()[:8], 16) % 100
    for edge, name in SPLIT_BANDS:
        if bucket < edge:
            return name
    return "HOLDOUT"


@dataclass(frozen=True)
class Budget:
    """Ceilings for one tier. Every field is validated in __post_init__.

    A malformed budget is a REFUSAL, not a warning. A budget that silently
    becomes unlimited because someone typed `max_tasks = 0` and the code read it
    as "no limit" is how a nightly quietly costs money.

    `wall_time_cap_s` is NOT a `run_bench.py` flag. run_bench.py:2303-2308 pins
    `--wall-time-cap-s` and `--budget-per-task-usd` to Mode C specifically, so
    emitting them for a Mode B tier would be inventing a flag. These are CI job
    ceilings, and `.github/workflows/ci.yml` applies them as job timeouts. The
    runner flags and the CI ceilings are different instruments and this class
    does not pretend otherwise.
    """

    min_tasks: int
    max_tasks: int
    wall_time_cap_s: float
    budget_per_task_usd: float | None = None
    repeats: int = 1

    def __post_init__(self) -> None:
        if not isinstance(self.min_tasks, int) or isinstance(self.min_tasks, bool):
            raise ValueError(f"min_tasks must be an int, got {self.min_tasks!r}")
        if not isinstance(self.max_tasks, int) or isinstance(self.max_tasks, bool):
            raise ValueError(f"max_tasks must be an int, got {self.max_tasks!r}")
        if self.min_tasks < 1:
            raise ValueError(f"min_tasks must be >= 1, got {self.min_tasks}")
        if self.max_tasks < self.min_tasks:
            raise ValueError(
                f"max_tasks ({self.max_tasks}) is below min_tasks ({self.min_tasks}); "
                "an empty window can never be satisfied and would read as 'no limit'"
            )
        if not isinstance(self.wall_time_cap_s, (int, float)) or isinstance(self.wall_time_cap_s, bool):
            raise ValueError(f"wall_time_cap_s must be a number, got {self.wall_time_cap_s!r}")
        if not math.isfinite(self.wall_time_cap_s) or self.wall_time_cap_s <= 0:
            raise ValueError(
                f"wall_time_cap_s must be > 0, got {self.wall_time_cap_s}; a missing or "
                "non-positive cap is an unbounded run"
            )
        if self.budget_per_task_usd is not None:
            if not isinstance(self.budget_per_task_usd, (int, float)) or isinstance(
                self.budget_per_task_usd, bool
            ):
                raise ValueError(
                    f"budget_per_task_usd must be a number or None, got {self.budget_per_task_usd!r}"
                )
            if not math.isfinite(self.budget_per_task_usd) or self.budget_per_task_usd <= 0:
                raise ValueError(
                    f"budget_per_task_usd must be > 0 when pinned, got {self.budget_per_task_usd}; "
                    "pin nothing (None) rather than pin a threshold of zero"
                )
        if not isinstance(self.repeats, int) or isinstance(self.repeats, bool):
            raise ValueError(f"repeats must be an int, got {self.repeats!r}")
        if self.repeats < 1:
            raise ValueError(f"repeats must be >= 1, got {self.repeats}")

    def as_json(self) -> dict:
        return {
            "min_tasks": self.min_tasks,
            "max_tasks": self.max_tasks,
            "wall_time_cap_s": self.wall_time_cap_s,
            "budget_per_task_usd": self.budget_per_task_usd,
            "repeats": self.repeats,
        }


class ConfigError(Exception):
    """The tier declaration contradicts the committed corpus or itself."""


@dataclass(frozen=True)
class Tier:
    name: str
    trigger: str
    tasks: tuple[str, ...] | None  # None == every VALID fixture, stated as such
    splits_allowed: tuple[str, ...]
    budget: Budget
    requires_credentials: bool
    credential_env: str | None
    runs_agent: bool
    task_dir: str
    arm: str | None
    mode: str | None
    note: str
    outcome_gate: str = "advisory"
    coverage_target: str = ""

    def as_json(self) -> dict:
        return {
            "tier": self.name,
            "trigger": self.trigger,
            "tasks": list(self.tasks) if self.tasks is not None else None,
            "task_selection": "explicit list" if self.tasks is not None else "all VALID fixtures",
            "splits_allowed": list(self.splits_allowed),
            "budget": self.budget.as_json(),
            "requires_credentials": self.requires_credentials,
            "credential_env": self.credential_env,
            "runs_agent": self.runs_agent,
            "tasks_dir": self.task_dir,
            "arm": self.arm,
            "mode": self.mode,
            "outcome_gate": self.outcome_gate,
            "coverage_target": self.coverage_target,
            "note": self.note,
        }


# WHY THESE SIX, WRITTEN DOWN
# ---------------------------
# kernel / protocol / storage -- three DEVELOPMENT fixtures spanning the Rust
#   core, the wire protocol and the primary store: the layers whose breakage
#   makes every other fixture's answer wrong for a boring reason.
# cli / router / security -- three REGRESSION (VALIDATION) fixtures, which is the
#   band the roadmap reserves for periodic regression checking.
# One HOLDOUT fixture keeps the existing non-empty split loader gate intact.
# It is exercised only by the deterministic oracle, never a paid smoke agent.
SMOKE_TASKS = ("kernel", "protocol", "storage", "cli", "router", "security", "isolation")

TIERS: dict[str, Tier] = {
    "smoke": Tier(
        name="smoke",
        trigger="pull_request (offline)",
        tasks=SMOKE_TASKS,
        splits_allowed=NON_TUNING_SPLITS + (HOLDOUT_SPLIT,),
        budget=Budget(min_tasks=5, max_tasks=10, wall_time_cap_s=900.0, repeats=1),
        requires_credentials=False,
        credential_env=None,
        runs_agent=False,
        task_dir="evaluation/bench/tasks-ci-smoke",
        arm=None,  # resolved to --no-arm; see command()
        mode=None,
        note=(
            "Oracle-only harness self-test over seven explicit fixtures, all three splits. Proves the "
            "instrument still works and that catastrophic schema/harness regressions "
            "fail loudly. It measures NO agent, so it needs no credential and must "
            "not be reported as a quality number."
        ),
    ),
    "nightly": Tier(
        name="nightly",
        trigger="schedule (cron, offline)",
        tasks=None,  # every VALID fixture
        splits_allowed=NON_TUNING_SPLITS + (HOLDOUT_SPLIT,),
        budget=Budget(min_tasks=30, max_tasks=100, wall_time_cap_s=7200.0, repeats=1),
        requires_credentials=False,
        credential_env=None,
        runs_agent=False,
        task_dir="evaluation/bench/tasks-ci-nightly",
        arm=None,
        mode=None,
        note=(
            "The whole VALID corpus, currently 31 fixtures, within the 30-100 window. "
            "Offline instrument regression only; agent quality remains unmeasured. "
            "No paid arm is attached to this tier."
        ),
    ),
    "release": Tier(
        name="release",
        trigger="workflow_dispatch (manual)",
        tasks=None,  # VALIDATION + HOLDOUT, resolved explicitly below
        splits_allowed=NON_TUNING_SPLITS + (HOLDOUT_SPLIT,),
        budget=Budget(min_tasks=1, max_tasks=100, wall_time_cap_s=21600.0, repeats=3),
        requires_credentials=True,
        credential_env="OPENROUTER_API_KEY",
        runs_agent=True,
        task_dir="evaluation/bench/tasks-ci-release",
        arm="release",
        mode="B",
        note=(
            "Full VALID corpus release evaluation including HOLDOUT, never tuning. Paid by design: it is the only "
            "tier that runs an agent, and it refuses to run without an explicitly "
            "configured credential rather than producing an ORACLE_ONLY artifact that "
            "reads like a measurement. `--repeats`/models are supplied by the caller; "
            "this file pins the DEFAULTS and the ceiling, never a secret."
        ),
    ),
}


def load_corpus() -> dict[str, dict]:
    """Read the committed corpus: domain -> {task_id, split, status}.

    Fails closed. Three ways it can refuse, each of which has been a real
    failure mode:
    - a task.toml whose declared `split` disagrees with the mirrored rule, which
      means either the corpus drifted or the mirror did, and CI must not guess
      which;
    - a missing/duplicate task_id, which would make a population silently
      smaller than it claims;
    - an unknown split name, which run_bench.py:331-337 also refuses.

    Status comes from the committed source-QA receipt
    (`tasks-source-qa.manifest.json`), the same receipt
    `build_task_subset.py` writes, so "VALID" means what it means everywhere
    else in this harness.
    """
    manifest = json.loads(SOURCE_QA_MANIFEST.read_text(encoding="utf-8"))
    status_by_domain = {r["domain"]: r.get("status") for r in manifest.get("included", [])}
    for record in manifest.get("excluded", []):
        status_by_domain[record["domain"]] = record.get("status")

    corpus: dict[str, dict] = {}
    seen_ids: dict[str, str] = {}
    for domain_dir in sorted(p for p in TASKS.iterdir() if p.is_dir()):
        toml_path = domain_dir / "task.toml"
        if not toml_path.is_file():
            continue
        parsed = tomllib.loads(toml_path.read_text(encoding="utf-8"))
        task_id = parsed.get("task_id")
        split = parsed.get("split")
        if not isinstance(task_id, str) or not task_id:
            raise ConfigError(f"{toml_path}: task_id must be a non-empty string, got {task_id!r}")
        if task_id in seen_ids:
            raise ConfigError(
                f"duplicate task_id {task_id!r} in {domain_dir.name} and {seen_ids[task_id]}; "
                "a population with a duplicate id is smaller than it reports"
            )
        seen_ids[task_id] = domain_dir.name
        expected = split_of(task_id)
        if split != expected:
            raise ConfigError(
                f"{toml_path}: declared split {split!r} but task_id {task_id!r} falls in "
                f"{expected!r} under the rule mirrored from "
                f"{RUN_BENCH}:139-160. Fix the fixture or the mirror; do not relax this."
            )
        if split not in SPLIT_VOCABULARY:
            raise ConfigError(
                f"{toml_path}: split {split!r} is not in the harness vocabulary "
                f"{sorted(SPLIT_VOCABULARY)}; run_bench.py:331-337 refuses it too"
            )
        corpus[domain_dir.name] = {
            "domain": domain_dir.name,
            "task_id": task_id,
            "split": split,
            "status": status_by_domain.get(domain_dir.name),
        }
    if not corpus:
        raise ConfigError(f"no fixtures under {TASKS}; a tier over an empty corpus measures nothing")
    return corpus


def valid_domains(corpus: dict[str, dict]) -> list[str]:
    return [d for d, r in sorted(corpus.items()) if r["status"] == "VALID"]


@dataclass
class Resolved:
    tier: Tier
    domains: list[str]
    split_counts: dict[str, int]
    capped_from: int | None
    cap_reason: str | None
    credential_state: str  # NOT_REQUIRED | PRESENT | ABSENT

    @property
    def blocked(self) -> bool:
        return self.tier.requires_credentials and self.credential_state == "ABSENT"

    def as_json(self) -> dict:
        out = self.tier.as_json()
        out.update(
            {
                "resolved_task_count": len(self.domains),
                "resolved_tasks": self.domains,
                "split_counts": self.split_counts,
                "requested_max_tasks": self.tier.budget.max_tasks,
                "capped_from": self.capped_from,
                "cap_reason": self.cap_reason,
                "credential_state": self.credential_state,
                "status": "BLOCKED" if self.blocked else "READY",
            }
        )
        return out


def credential_state(tier: Tier, environ: dict[str, str] | None = None) -> str:
    """PRESENT / ABSENT / NOT_REQUIRED.

    Only the PRESENCE of the named variable is ever inspected. Its value is not
    read, not logged, and not returned: the caller of this function cannot leak
    a secret because it never receives one.
    """
    if not tier.requires_credentials:
        return "NOT_REQUIRED"
    if not tier.credential_env:
        raise ConfigError(f"tier {tier.name!r} requires credentials but names no env var")
    env = os.environ if environ is None else environ
    return "PRESENT" if env.get(tier.credential_env) else "ABSENT"


def resolve(name: str, corpus: dict[str, dict] | None = None,
            environ: dict[str, str] | None = None) -> Resolved:
    """Turn a tier declaration into an explicit, checked task list."""
    if name not in TIERS:
        raise ConfigError(f"unknown tier {name!r}; known tiers: {sorted(TIERS)}")
    tier = TIERS[name]
    if tier.runs_agent and (name != "release" or not tier.requires_credentials):
        raise ConfigError("paid agent execution is reserved for credential-gated manual release")
    if tier.tasks is not None and len(set(tier.tasks)) != len(tier.tasks):
        raise ConfigError(f"tier {name!r} contains duplicate task names")
    corpus = corpus if corpus is not None else load_corpus()
    valid = valid_domains(corpus)

    if tier.tasks is not None:
        missing = [d for d in tier.tasks if d not in corpus]
        if missing:
            raise ConfigError(
                f"tier {name!r} lists fixture(s) that are not in {TASKS}: {missing}. "
                "A tier that names a fixture which does not exist silently measures fewer "
                "tasks than it advertises."
            )
        invalid = [d for d in tier.tasks if corpus[d]["status"] != "VALID"]
        if invalid:
            raise ConfigError(
                f"tier {name!r} lists fixture(s) whose source-QA status is not VALID: "
                f"{[(d, corpus[d]['status']) for d in invalid]}. They cannot produce a verdict."
            )
        forbidden = [
            d for d in tier.tasks
            if corpus[d]["split"] not in tier.splits_allowed
        ]
        if forbidden:
            raise ConfigError(
                f"tier {name!r} lists fixture(s) outside splits_allowed "
                f"{list(tier.splits_allowed)}: {[(d, corpus[d]['split']) for d in forbidden]}. "
                "HOLDOUT is excluded from smoke on purpose "
                "(WIND_AGENT_V2.md:328-331: holdout is not for tuning)."
            )
        domains = list(tier.tasks)
        capped_from, cap_reason = None, None
    else:
        allowed = [d for d in valid if corpus[d]["split"] in tier.splits_allowed]
        requested = tier.budget.max_tasks
        capped_from = requested if len(allowed) < requested else None
        cap_reason = (
            f"corpus has {len(allowed)} VALID fixture(s) in {list(tier.splits_allowed)}; "
            f"the tier's max_tasks is {requested}, so the window is capped at the corpus. "
            "This is reported, not hidden: widening min_tasks to make the window look met "
            "would be a fabricated measurement."
            if capped_from is not None
            else None
        )
        domains = allowed
        if len(domains) > requested:
            raise ConfigError(f"tier {name!r} exceeds max_tasks={requested}: {len(domains)}")

    counts = {name_: 0 for _, name_ in SPLIT_BANDS}
    for domain in domains:
        counts[corpus[domain]["split"]] += 1

    if not domains:
        raise ConfigError(f"tier {name!r} resolved to zero fixtures; nothing would be measured")

    # A tier that empties a band it declares is measured on development only.
    # run_bench.py:407-414 refuses that population, and rightly, so this refuses
    # it earlier with a message that names the tier.
    if tier.tasks is not None:
        empty = [s for s in tier.splits_allowed if counts.get(s, 0) == 0]
        if empty:
            raise ConfigError(
                f"tier {name!r} declares splits_allowed {list(tier.splits_allowed)} but "
                f"resolves {counts}, emptying {empty}. run_bench.py would refuse this "
                "population too; a tier that measures one band must say which one."
            )

    if len(domains) < tier.budget.min_tasks:
        raise ConfigError(
            f"tier {name!r} lists {len(domains)} fixture(s), below its own "
            f"min_tasks={tier.budget.min_tasks}; expand the corpus before claiming the tier"
        )

    return Resolved(
        tier=tier,
        domains=domains,
        split_counts=counts,
        capped_from=capped_from,
        cap_reason=cap_reason,
        credential_state=credential_state(tier, environ),
    )


def command(resolved: Resolved, runner: str = "uv", *, model: str | None = None,
            out: str | None = None) -> list[str]:
    """The exact run_bench.py invocation for this tier, using existing flags only.

    No flag is invented here. `--arm`/`--no-arm`, `--mode`, `--tasks-dir`,
    `--out`, `--budget-per-task-usd`, `--wall-time-cap-s` and `--model` are all
    run_bench.py:2247-2321. run_bench.py refuses to guess an arm, so this
    emits the explicit choice: `--no-arm` for the two offline tiers, `--arm` for
    release, which measures an agent.
    """
    tier = resolved.tier
    argv = ([runner, "run", "--locked", "python"] if runner == "uv" else [runner])
    argv += [str(RUN_BENCH).replace("\\", "/")]
    argv += ["--tasks-dir", tier.task_dir]
    argv += ["--out", out or f"bench-{tier.name}.json"]
    if tier.arm:
        argv += ["--arm", tier.arm]
    else:
        argv += ["--no-arm"]
    if tier.mode:
        argv += ["--mode", tier.mode]
    if tier.runs_agent and model:
        argv += ["--model", model]
    if tier.budget.budget_per_task_usd is not None:
        argv += ["--budget-per-task-usd", str(tier.budget.budget_per_task_usd)]
    return argv


def _print_command_line(resolved: Resolved, argv: list[str]) -> None:
    print(" ".join(argv))
    print(f"# tier={resolved.tier.name} tasks={len(resolved.domains)} "
          f"splits={resolved.split_counts} credentials={resolved.credential_state}")


def materialize(resolved: Resolved, corpus: dict[str, dict], repo: Path = REPO) -> Path:
    """Write the tier's `--tasks-dir`: byte-identical copies plus a receipt.

    WHY COPIES AND NOT A POINTER. run_bench.py takes a `--tasks-dir` that
    CONTAINS fixtures; there is no "run these six of the thirty-three" flag, so
    a tier needs a directory. Rewriting the fixtures to shrink them would change
    `task_set_digest` (run_bench.py:377, re-hashed at :470-483) and produce a
    comparison refusal naming a digest change nobody made. So: copies, never
    rewrites, same rule `build_task_subset.py` follows.

    The receipt records the tier, the source digests and the split counts, so an
    artifact from a nightly run can be read back as "these fixtures, this tier",
    and a reader can prove the view is the committed corpus filtered, not a
    hand-picked second corpus. It never contains a credential value.
    """
    out = repo / resolved.tier.task_dir
    root = repo.resolve()
    out = out.resolve()
    if root not in out.parents or not out.name.startswith("tasks-ci-"):
        raise ConfigError("tier task directory must stay inside the supplied repository")
    manifest_path = out.with_suffix(".manifest.json")
    if out.exists():
        stale = sorted(p.name for p in out.iterdir() if p.is_dir() and p.name not in resolved.domains)
        if stale:
            raise ConfigError(
                f"REFUSING: {out} holds directories that are not task copies: {stale}. "
                "This script never deletes: it cannot tell a stale copy from something "
                "a reader put there on purpose."
            )
    out.mkdir(parents=True, exist_ok=True)
    receipts = []
    for domain in resolved.domains:
        source = TASKS / domain
        target = out / domain
        target.mkdir(parents=True, exist_ok=True)
        copied = {}
        for path in sorted(p for p in source.iterdir() if p.is_file()):
            shutil.copy2(path, target / path.name)
            copied[path.name] = "sha256:" + hashlib.sha256(path.read_bytes()).hexdigest()
        receipts.append({"domain": domain, "split": corpus[domain]["split"], "files": copied})
    manifest_path.write_text(
        json.dumps(
            {
                "what_this_is": (
                    "A --tasks-dir view for one CI tier. Byte-identical copies; the "
                    "committed corpus is still evaluation/tasks/."
                ),
                "generated_by": "evaluation/bench/ci_tiers.py",
                "tier": resolved.tier.name,
                "tier_declaration": resolved.tier.as_json(),
                "resolved_task_count": len(resolved.domains),
                "split_counts": resolved.split_counts,
                "cap_reason": resolved.cap_reason,
                "credential_state": resolved.credential_state,
                "fixtures": receipts,
            },
            indent=2,
        )
        + "\n",
        encoding="utf-8",
    )
    return out


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--tier", choices=sorted(TIERS), default=None)
    parser.add_argument("--list", action="store_true", help="list the tiers and exit")
    parser.add_argument("--check", action="store_true", help="validate every tier against the committed corpus")
    parser.add_argument("--print-command", action="store_true", help="print the run_bench.py invocation")
    parser.add_argument(
        "--materialize",
        action="store_true",
        help="write the tier's --tasks-dir (byte-identical copies + receipt) before printing",
    )
    parser.add_argument("--model", default=None, help="model for a tier that runs an agent")
    parser.add_argument("--out", default=None, help="artifact path for the run")
    parser.add_argument("--runner", default="uv", help="'uv' or a bare python executable")
    parser.add_argument("--json", action="store_true")
    parser.add_argument("--execute", action="store_true", help="run this tier; paid release needs explicit profile/model/provider")
    parser.add_argument("--provider-config", type=Path)
    parser.add_argument("--provider")
    args = parser.parse_args(argv)

    if args.list:
        for tier in (TIERS[n] for n in sorted(TIERS)):
            print(f"{tier.name:<8} trigger={tier.trigger} tasks="
                  f"{len(tier.tasks) if tier.tasks else 'all VALID'} "
                  f"credentials={tier.credential_env or 'none'}")
        return EXIT_OK

    try:
        if args.check or (args.tier is None):
            corpus = load_corpus()
            results = [resolve(n, corpus) for n in sorted(TIERS)]
            if args.json:
                print(json.dumps({
                    "corpus_size": len(corpus),
                    "valid_fixtures": len(valid_domains(corpus)),
                    "tiers": [r.as_json() for r in results],
                }, indent=2))
            else:
                print(f"corpus: {len(corpus)} fixture(s), {len(valid_domains(corpus))} VALID")
                for r in results:
                    print(f"  [{r.tier.name}] {len(r.domains)} task(s) {r.split_counts} "
                          f"credentials={r.credential_state} status={'BLOCKED' if r.blocked else 'READY'}")
                    if r.cap_reason:
                        print(f"      capped from {r.capped_from}: {r.cap_reason}")
            return EXIT_OK

        resolved = resolve(args.tier)
        if args.materialize or args.execute:
            out_dir = materialize(resolved, load_corpus())
            print(f"materialized {len(resolved.domains)} fixture(s) into "
                  f"{out_dir.relative_to(REPO)} (receipt: {out_dir.with_suffix('.manifest.json').relative_to(REPO)})")
        if args.json:
            print(json.dumps(resolved.as_json(), indent=2))
        else:
            print(f"tier {resolved.tier.name}: {len(resolved.domains)} task(s) {resolved.split_counts}")
            for domain in resolved.domains:
                print(f"  {domain}")
            if resolved.cap_reason:
                print(f"  capped from {resolved.capped_from}: {resolved.cap_reason}")
        if args.print_command:
            _print_command_line(resolved, command(resolved, args.runner, model=args.model, out=args.out))
        if resolved.blocked:
            print(
                f"BLOCKED: tier {resolved.tier.name!r} requires {resolved.tier.credential_env} and it "
                "is not set. This run measured nothing. Configure the credential explicitly "
                "(repository or organization secret) to execute it -- the tier will not fall back "
                "to an oracle-only artifact that reads like a measurement.",
                file=sys.stderr,
            )
            return EXIT_BLOCKED
        if args.execute:
            argv = command(resolved, args.runner, model=args.model, out=args.out)
            env = os.environ.copy()
            if resolved.tier.runs_agent:
                if not args.model or not args.provider or not args.provider_config:
                    raise ConfigError("release execution requires --model, --provider and --provider-config")
                profile = args.provider_config.resolve()
                if (REPO / "config").resolve() not in profile.parents or profile.suffix != ".toml":
                    raise ConfigError("release profile must be a TOML file under repository config/")
                config = tomllib.loads(profile.read_text(encoding="utf-8"))
                instances = config.get("instance", [])
                wanted = f"env://{resolved.tier.credential_env}"
                if config.get("agent", {}).get("model") != args.model or not any(
                    i.get("provider") == args.provider and i.get("credential_ref") == wanted for i in instances
                ):
                    raise ConfigError("profile model/provider/credential reference differs from release declaration")
                if not (REPO / "target/debug/wind.exe").is_file():
                    raise ConfigError("release requires the built real wind.exe runtime")
                env["WIND_BENCH_PROVIDER_CONFIG"] = str(profile)
                env["WIND_BENCH_POLICY_CONFIG"] = str(REPO / "config/policy.bench.toml")
                argv += ["--provider", args.provider, "--credential-env", resolved.tier.credential_env,
                         "--agent-cmd", f'"{sys.executable}" "{REPO / "evaluation/bench/runner/runtime_runner.py"}"']
            output = Path(args.out or f"bench-{resolved.tier.name}.json")
            for repeat in range(resolved.tier.budget.repeats):
                current = argv.copy()
                if resolved.tier.budget.repeats > 1:
                    current[current.index("--out") + 1] = str(output.with_name(f"{output.stem}-r{repeat+1}{output.suffix}"))
                try:
                    result = subprocess.run(current, cwd=REPO, env=env,
                                            timeout=resolved.tier.budget.wall_time_cap_s / resolved.tier.budget.repeats)
                except subprocess.TimeoutExpired:
                    print("BLOCKED: CI tier wall-time ceiling reached; no acceptance claim", file=sys.stderr)
                    return EXIT_BLOCKED
                if result.returncode:
                    return result.returncode
        return EXIT_OK
    except (ConfigError, OSError, ValueError) as exc:
        print(f"CONFIG INVALID: {exc}", file=sys.stderr)
        return EXIT_CONFIG_INVALID


if __name__ == "__main__":
    raise SystemExit(main())
