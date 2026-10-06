#!/usr/bin/env python3
"""WindAgent benchmark harness -- minimal, honest, model-free by default.

Why this file exists
--------------------
The repo already holds six evaluator fixtures (`evaluation/tasks/<domain>/task.toml`
plus `oracle.json`) and, until now, no loader for them. The V2 roadmap records
that gap as P1.1. This harness closes the loader half of P1.1, adds the
model-free oracle self-test of P1.3, and refuses to emit an agent score when no
provider was actually called.

Design rules this harness is built to satisfy (all learned the hard way):

* **A run that measured nothing is a failure, not a pass.** There is no code path
  that returns exit 0 without a non-empty task population, a non-empty check
  population, and a coherence rate of exactly 1.0.
* **0-real and 0-empty are different numbers.** `agent.score` is `null` with
  `agent.status == "NOT_RUN"` when no provider was reached. It is never `0`.
* **The result carries its own provenance.** Which harness produced it, from
  which git commit, over which task population, with how many checks executed.
  A baseline you cannot attribute is not a baseline.
* **The harness never speaks to a network.** It has no HTTP client. The agent
  suite shells out to a caller-supplied command, so "the harness measured the
  model" and "the harness measured its own plumbing" stay separable.

Usage
-----
    python evaluation/bench/run_bench.py --out evaluation/bench/baseline.json
    python evaluation/bench/run_bench.py --compare evaluation/bench/baseline.json
    python evaluation/bench/run_bench.py --task-family coding-repair --behavioral-oracle --no-arm

Task families
-------------
`--task-family` selects which QUESTION CORPUS and which HOST ORACLE CONTRACT the
run is about. It defaults to `source-qa`, and that default is the historical
behaviour byte-for-byte: the same 33 fixtures, the same `source_qa` classifier,
the same `WIND_BENCH_SOURCE_QA=1`, the same paths. `coding-repair` is a second
family whose fixtures declare `kind = "coding-repair"` and whose oracle contract
lives in the sibling `coding_repair.py`.

The families are NOT interchangeable, and the flag is the only thing that says
which one ran: a fixture graded by the wrong family's contract produces a number
that looks like a result and answers a question nobody asked. So the population
is bound to the family fail-closed (`validate_task_family`), exactly one family's
environment variable ever reaches a child runner (`set_family_environment`), and
the report names both (`population.task_family`, `oracle.family_version`).

Exit codes (distinct so a caller can never conflate them):
    0  ran; oracle coherence 100%; agent suite ran or was legitimately NOT_RUN
    2  LOAD_FAILED          -- fixtures missing, unreadable, or self-inconsistent
    3  ORACLE_REGRESSION    -- coherence < 100%; agent numbers would be meaningless
    4  AGENT_FAILED         -- the agent suite ran and something errored
    5  HARNESS_SELFCHECK    -- the report failed its own evidence check
"""

from __future__ import annotations

import argparse
import datetime as _dt
import hashlib
import json
import os
import platform
import re
import shlex
import subprocess
import sys
import tomllib
import uuid
from pathlib import Path
from typing import Any
from concurrent.futures import ThreadPoolExecutor

# Sibling modules: `admission.py` (task admission) and `manifest.py` (the
# parity manifest). Both sit beside this file, and a bare `import admission` or
# `import manifest` only resolves when this file's own directory happens to be on
# sys.path -- true when run as a script, false when something loads it by path
# (`check_run_agreement.py` uses importlib.util.spec_from_file_location, which
# does not add the directory).
#
# The sys.path line matters for the way the GUARDS import this module: a guard
# that does `import run_bench` gets it from its own sys.path, not from this
# file's directory, and a bare `import admission` would then fail on a name the
# harness itself is about to depend on. A module that only works when it is the
# __main__ script is a module that the guards cannot test. Registering the
# siblings by absolute path makes both cases work without changing the loaders.
if str(Path(__file__).resolve().parent) not in sys.path:
    sys.path.insert(0, str(Path(__file__).resolve().parent))

import admission  # noqa: E402  - path must be set first; see above
import source_qa  # noqa: E402
import manifest as _manifest  # noqa: E402  - same path line as above

# The manifest module is a sibling, but a bare `import manifest` only resolves
# when this file's own directory happens to be on sys.path -- true when run as a
# script, false when something loads it by path (check_run_agreement.py uses
# importlib.util.spec_from_file_location, which does not add the directory).
# Registering the sibling by absolute path makes both cases work without
# changing the loaders.
if str(Path(__file__).resolve().parent) not in sys.path:
    sys.path.insert(0, str(Path(__file__).resolve().parent))

import manifest as _manifest  # noqa: E402  (path is set immediately above)

HARNESS_NAME = "windagent-bench"
HARNESS_VERSION = "1.0.0"
BASELINE_SCHEMA_VERSION = 1

EXIT_OK = 0
EXIT_LOAD_FAILED = 2
EXIT_ORACLE_REGRESSION = 3
EXIT_AGENT_FAILED = 4
EXIT_HARNESS_SELFCHECK = 5
# Two refusals, and they are refusals rather than scores on purpose.
#
# The design text proposed exit 3 for NO_VALID_TASKS; 3 is already
# EXIT_ORACLE_REGRESSION, so a consumer could not tell "the corpus is entirely
# broken" from "the oracle regressed" -- two different owners, two different
# fixes. Distinct codes are what let CI route them.
EXIT_HARNESS_FAILURE = 6
EXIT_NO_VALID_TASKS = 7

# The credential variable that has ever worked. The shorter KIRA_API_KEY was the
# name before the credential move and every run after it 401'd.
CREDENTIAL_ENV = "KIRAAI_API_KEY"
MAX_AGENT_WORKERS = 8

# The whole agent payload, spelled out as data so it can be asserted rather than
# inferred from a dict literal three functions away. A runner receives these
# five keys and nothing else: no oracle, no hidden case, no expected artifact,
# no run settings. `model`/`provider` are the caller's own request echoed back.
MODEL_PAYLOAD_FIELDS: tuple[str, ...] = ("task_id", "domain", "prompt", "model", "provider")


def validate_execution_options(workers: int, credential_env: str) -> None:
    if type(workers) is not int or not 1 <= workers <= MAX_AGENT_WORKERS:
        raise ValueError(f"workers must be an integer in 1..{MAX_AGENT_WORKERS}")
    if not isinstance(credential_env, str) or not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", credential_env):
        raise ValueError("credential-env must be an environment variable name")
# Names that must never be silently accepted as a substitute.
RETIRED_CREDENTIAL_ENVS = ("KIRA_API_KEY",)

# Key *files* are a known-bad fallback: they measured 401 against the endpoint
# while the environment variable measured 200 on the same request. They are
# therefore off unless the caller explicitly opts in.
RETIRED_KEY_FILES = (
    "%TEMP%/opencode/kira.key",
    "%USERPROFILE%/.windagent/model_gateway.key",
)

# Advisory findings are reported but do not gate. They name a verdict that one
# document asserts and the other never spells out; resolving them is a fixture
# authoring decision, not evidence that the harness misread anything.
CHECK_GATE = "gate"
CHECK_ADVISORY = "advisory"

# P1.2 -- per-task gate floor.
#
# WHY THIS NUMBER IS 6, measured not guessed:
#   * `coherent` is `gate["failed"] == 0 and gate["total"] > 0` (see the
#     per_task construction in main()), so a domain with NO branch in
#     domain_cross_checks() still reports coherent: it runs U1..U4 and
#     nothing else, and 4 > 0. That is the silent hole this closes.
#   * Measured on the six pre-P1.2 tasks, the LOWEST legitimate gate total
#     is 6 (skills=6, unreal=6, research=6; evolution=7, memory=8,
#     unity=9). Verified by reading the ids emitted in
#     evaluation/bench/baseline.json at commit 8de9241.
#   * Measured the other way: the HIGHEST total a branch-less task can
#     reach is 5 -- U1, U2, U3, plus U4.fixture_path.fixture and
#     U4.fixture_path.bridge when the fixture declares both path keys.
# So 6 and 5 do not overlap: 6 admits every task that exists today and
# rejects every task whose domain branch is missing. It is deliberately
# not higher -- a floor tight enough to demand 8 or 9 checks would fail
# the small, legitimate domains above, and a floor that fails real work
# gets disabled by whoever hits it first.
GATE_FLOOR_PER_TASK = 6


# --------------------------------------------------------------------------
# the task families -- which corpus, which oracle contract
# --------------------------------------------------------------------------
#
# A family is a PAIR: a corpus and the host contract that grades it. Two things
# travel together and must never be mixed:
#
#   source-qa       evaluation/tasks/<domain>/{task.toml,oracle.json}, graded by
#                   the document-coherence chain below plus `source_qa.py`
#   coding-repair   evaluation/tasks-coding/<domain>/{task.toml,oracle.json,
#                   solution.py}, graded by `coding_repair.py`
#
# The default is `source-qa` and NOTHING about that default changed: same tasks
# dir, same classifier, same env var, same exit codes, same report shape apart
# from the two new family fields. The flag exists so a second family can be
# measured without pretending to be the first one.
TASK_FAMILY_SOURCE_QA = "source-qa"
TASK_FAMILY_CODING_REPAIR = "coding-repair"
TASK_FAMILIES: tuple[str, ...] = (TASK_FAMILY_SOURCE_QA, TASK_FAMILY_CODING_REPAIR)
DEFAULT_TASK_FAMILY = TASK_FAMILY_SOURCE_QA

# The `kind` a fixture declares to belong to the coding family. Matched
# EXACTLY: no case folding, no alias, for the same reason TASK_SPLITS has none
# (a family name that can be spelled several ways is a family nobody can pin).
CODING_TASK_KIND = "coding-repair"

# Default corpus per family, used only when --tasks-dir is absent. The
# source-qa value is the historical default and is not negotiable.
SOURCE_QA_TASKS_DIRNAME = "tasks"
CODING_TASKS_DIRNAME = "tasks-coding"

# The child-runner contract selectors. Exactly one is ever set (see
# set_family_environment); both being set is a run whose answers came from a
# contract nobody chose.
SOURCE_QA_ENV = "WIND_BENCH_SOURCE_QA"
CODING_TASKS_DIR_ENV = "WIND_BENCH_CODING_TASKS_DIR"

# How many gate checks the coding family's own contract must contribute per
# fixture. Same number as GATE_FLOOR_PER_TASK and for the same reason: the
# universal identity/crate checks are only three (U1..U3) plus at most two
# path checks, so a family dispatch that returned nothing would coast to
# `coherent: true` on identity alone. The family contract is measured (>= 6,
# see coding_repair.coherence), so the floor is asserted per family rather than
# inferred from the source-QA numbers.
CODING_MIN_GATE_CHECKS = 6

# Upper bound on the rows one family dispatch may contribute. "Bounded" is a
# property, not a description: an unbounded list would let a sibling module
# grow every report in the suite, and a check population nobody bounded is not
# a check population anybody read. Above this the run is REFUSED rather than
# absorbed -- fail-closed, like everything else here.
MAX_FAMILY_COHERENCE_CHECKS = 64


# --------------------------------------------------------------------------
# P1.2 -- the dataset split vocabulary
# --------------------------------------------------------------------------
#
# `TASK_SPLITS` is a MIRROR, not a second source of truth. The owner is Rust:
# `TaskSplit` at evaluation/wind-evaluation/src/tasks/mod.rs:22-26, declared in
# that order by the `string_enum!` macro. If the two ever disagree, Rust is
# right and this tuple is a stale copy -- which is why the tuple is quoted in
# every refusal message below, and why check_split_contract.py plants a variant
# into a TEMP COPY of the Rust file to prove the comparison reads Rust rather
# than comparing a tuple against itself.
#
# No case folding and no aliases. "Development" is the right concept spelled the
# wrong way and "development" is the right word in the wrong case; both are
# refused, because a split name that can be spelled several ways is a split
# nobody can pin.
TASK_SPLITS: tuple[str, ...] = ("DEVELOPMENT", "REGRESSION", "HOLDOUT")
RUST_SPLIT_OWNER = "evaluation/wind-evaluation/src/tasks/mod.rs"

# HOW THE 33 FIXTURES WERE ASSIGNED -- the rule, the proportions, and the reason
# ---------------------------------------------------------------------------
#
#     h = int(sha256(task_id).hexdigest()[:8], 16) % 100
#     h <  60 -> DEVELOPMENT
#     h <  85 -> REGRESSION
#     h >= 85 -> HOLDOUT
#
# Evaluated by `split_for_task_id()` below; the result is written into each
# `task.toml` as a literal `split = "..."`, so the assignment is visible in a
# reviewed diff and not recomputed behind the loader's back on every run.
#
# WHY A HASH OF THE ID, AND NOT A JUDGEMENT CALL
# ----------------------------------------------
# At the time of writing nobody has seen a model's score on any of these tasks.
# That is the only moment at which a holdout is worth anything, and it is gone
# the first time a number is published. Any rule that consulted difficulty,
# domain, prompt length, or "which contract feels load-bearing" would be
# defensible to write NOW and indefensible to defend LATER -- the argument would
# have to be made after the outcome was known, which is exactly the reasoning a
# holdout exists to make impossible. A hash reads one thing, the task's own
# stable name, and cannot be reverse-engineered from a result. It is also
# reproducible: anyone can recompute the 33 assignments from this paragraph
# without this file, which is what makes "the splits were fixed before the run"
# a checkable claim rather than a promise.
#
# WHY 60 / 25 / 15
# ----------------
# DEVELOPMENT is where failures are meant to be visible, so it holds the
# majority. HOLDOUT is the smallest band deliberately: a holdout is spent
# whenever it is read, so a large one is a large thing to spend, and at 33
# tasks even 15% is 7 fixtures -- enough to see a difference, small enough that
# a single leaked answer does not become a fifth of the verdict. REGRESSION
# takes the remainder because a contract that should hold every release needs
# more than the handful a pure holdout would give it, and it is the band where
# a regression is expected to be cheap to spot.
#
# The bands are a proportion, not a quota. Hashing 33 ids does not hit 60/25/15
# exactly, and pretending otherwise would be a lie about the arithmetic: this
# corpus lands on 16 / 10 / 7. Every band is non-empty, which is what the
# loader actually requires.
#
# MOVING A TASK IS A REVIEWED ONE-WORD EDIT
# ------------------------------------------
# Re-hashing to redistribute would silently re-roll every assignment at once,
# including the holdout, invalidating a comparison against an earlier run with
# no diff to show for it. Moving one task is `split = "HOLDOUT"` becoming
# `split = "REGRESSION"` in one file, and it is visible as exactly that.


# --------------------------------------------------------------------------
# small utilities
# --------------------------------------------------------------------------


def utc_now() -> str:
    return _dt.datetime.now(_dt.timezone.utc).isoformat(timespec="seconds")


def sha256_bytes(data: bytes) -> str:
    return "sha256:" + hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    return sha256_bytes(path.read_bytes())


# The harness's own hash, taken when this module is imported -- i.e. the code
# that is actually about to run.
#
# It used to be computed while building the report, which is minutes later on a
# slow suite. Editing run_bench.py mid-run then made the report describe a file
# the process had never executed: a run that started on one build recorded the
# hash of a later build. That is the one thing a provenance field must not do,
# because it is what lets two runs be compared at all.
#
# Module import is the earliest point CPython offers that still runs after the
# source is fixed, so the value is frozen here and never recomputed.
HARNESS_SHA256 = sha256_bytes(Path(__file__).resolve().read_bytes())


def find_repo_root(start: Path) -> Path:
    """Walk up until a directory carries the workspace marker."""
    for candidate in [start, *start.parents]:
        if (candidate / "Cargo.toml").is_file() and (candidate / "evaluation").is_dir():
            return candidate
    raise FileNotFoundError(
        f"repo root not found above {start}: expected a Cargo.toml next to an evaluation/ dir"
    )


def git_provenance(repo_root: Path) -> dict[str, Any]:
    """Best-effort commit provenance. Absence is recorded as null, never faked."""
    def run(*args: str) -> str | None:
        try:
            out = subprocess.run(
                ["git", *args],
                cwd=repo_root,
                capture_output=True,
                text=True,
                timeout=15,
                check=True,
            )
        except (OSError, subprocess.SubprocessError):
            return None
        return out.stdout.strip()

    commit = run("rev-parse", "HEAD")
    dirty: bool | None = None
    status = run("status", "--porcelain")
    if status is not None:
        dirty = bool(status.strip())
    return {"commit": commit, "dirty": dirty, "available": commit is not None}


# --------------------------------------------------------------------------
# stage 1 -- load
# --------------------------------------------------------------------------


class LoadFailure(Exception):
    """A fixture could not be loaded. Always fatal: fail-closed."""


class TaskFamilyMismatch(Exception):
    """The admitted population does not belong to the requested family.

    Distinct from LoadFailure on purpose. LoadFailure says a document is
    malformed; this says every document is well formed and the WRONG CORPUS was
    handed to this run's oracle. A coding-repair fixture graded by the source-QA
    chain would report `coherent: true` on identity checks alone and then be
    measured, which is how a number ends up describing a question nobody asked.
    """


class PayloadLeak(Exception):
    """The payload about to be handed to a runner carries answer-key material.

    Booked as an ERROR rather than dropped: a refusal that silently removed a
    task from the population would be the survivorship bias every other gate in
    this file exists to prevent. Loudly unmeasurable is the honest outcome.
    """


def load_tasks(tasks_dir: Path) -> list[dict[str, Any]]:
    """Load every `<domain>/task.toml` plus the oracle it names.

    This is the loader the repo was missing. It is strict on purpose: a fixture
    that half-parses is a harness bug waiting to become a wrong number.
    """
    if not tasks_dir.is_dir():
        raise LoadFailure(f"tasks dir not found: {tasks_dir}")

    task_dirs = sorted(p.parent for p in tasks_dir.glob("*/task.toml"))
    if not task_dirs:
        raise LoadFailure(
            f"no task.toml found under {tasks_dir}: an empty population is not a passing run"
        )

    loaded: list[dict[str, Any]] = []
    seen_task_ids: dict[Any, Path] = {}
    for task_dir in task_dirs:
        toml_path = task_dir / "task.toml"
        try:
            raw_toml = toml_path.read_bytes()
            task = tomllib.loads(raw_toml.decode("utf-8"))
        except (OSError, UnicodeDecodeError, tomllib.TOMLDecodeError) as exc:
            raise LoadFailure(f"{toml_path}: unreadable task.toml ({exc})") from exc

        oracle_name = (task.get("fixture") or {}).get("oracle")
        if not oracle_name:
            raise LoadFailure(f"{toml_path}: [fixture].oracle is not declared")
        oracle_path = task_dir / oracle_name
        if not oracle_path.is_file():
            raise LoadFailure(f"{toml_path}: declared oracle {oracle_name!r} does not exist")
        try:
            oracle = json.loads(oracle_path.read_text(encoding="utf-8"))
        except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
            raise LoadFailure(f"{oracle_path}: unreadable oracle ({exc})") from exc

        schema_version = task.get("schema_version")
        if schema_version != 1:
            raise LoadFailure(
                f"{toml_path}: schema_version must be 1, got {schema_version!r}"
            )

        # --- P1.2: the split, or the run is refused -----------------------
        #
        # Fail-closed on purpose. A fixture with no split is not "unassigned",
        # it is a question whose answer nobody knows will be counted against a
        # tuning set -- and a holdout that half the corpus quietly fell out of
        # is no longer a holdout. The message names the offending value and the
        # Rust owner of the vocabulary, so the fix is a one-word edit rather
        # than a search through the harness.
        split = task.get("split")
        if not isinstance(split, str):
            raise LoadFailure(
                f"{toml_path}: split must be one of {list(TASK_SPLITS)} "
                f"(owned by {RUST_SPLIT_OWNER}:22-26); got {type(split).__name__} {split!r}"
            )
        if split not in TASK_SPLITS:
            raise LoadFailure(
                f"{toml_path}: split={split!r} is not a split; the vocabulary is owned by "
                f"{RUST_SPLIT_OWNER}:22-26 and is exactly {list(TASK_SPLITS)}, matched "
                f"byte-for-byte (no case folding, no aliases)"
            )

        task_id = task.get("task_id")
        # Two fixtures sharing an id both PASS U1.task_id_matches, because U1
        # compares each task.toml against ITS OWN oracle and both oracles agree.
        # The duplicate therefore double-counts one question in task_set_digest
        # and in the agent's provider_calls_made denominator. Mirrors
        # TaskSet::validate (tasks/mod.rs:86-90).
        if task_id in seen_task_ids:
            raise LoadFailure(
                f"{toml_path}: duplicate task_id {task_id!r}, already declared by "
                f"{seen_task_ids[task_id]}; one question would be counted twice in every "
                f"denominator this harness builds"
            )
        seen_task_ids[task_id] = toml_path

        loaded.append(
            {
                "domain": task_dir.name,
                "dir": task_dir,
                "task": task,
                "oracle": oracle,
                "task_toml_path": toml_path,
                "oracle_path": oracle_path,
                "task_id": task_id,
                "split": split,
                "task_digest": sha256_file(toml_path),
                "oracle_digest": sha256_file(oracle_path),
            }
        )

    # Every split must hold at least one task. A split with zero tasks is not a
    # reserved slot: it is a claim that this run measured development and
    # nothing else, published under a heading that implies otherwise.
    validate_split_assignment(loaded)

    return loaded


def validate_split_assignment(loaded: list[dict[str, Any]]) -> None:
    """Fail closed on the split vocabulary, then on an empty split.

    Split by SPLIT ASSIGNMENT, this used to live inside load_tasks and run only
    there. Once admission partitions first and loading second, a split rule that
    lives only in the loader is a rule the admitted path never reaches -- and
    `entry["split"]` silently becomes None for every task, which then reads as a
    key that was never written rather than a rule that was never applied. So it
    is now a named function both entry points call.

    Admission deliberately carries `split` through unvalidated (see
    `admitted_entries`), because the vocabulary belongs to the benchmark, not to
    the structural classifier. Validation therefore lands HERE either way.
    """
    for entry in loaded:
        toml_path = entry["task_toml_path"]
        split = entry.get("split")
        if not isinstance(split, str):
            raise LoadFailure(
                f"{toml_path}: split must be one of {list(TASK_SPLITS)} "
                f"(owned by {RUST_SPLIT_OWNER}:22-26); got {type(split).__name__} {split!r}"
            )
        if split not in TASK_SPLITS:
            raise LoadFailure(
                f"{toml_path}: split={split!r} is not a split; the vocabulary is owned by "
                f"{RUST_SPLIT_OWNER}:22-26 and is exactly {list(TASK_SPLITS)}, matched "
                f"byte-for-byte (no case folding, no aliases)"
            )

    counts = {name: 0 for name in TASK_SPLITS}
    for entry in loaded:
        counts[entry["split"]] += 1
    empty = [name for name, n in counts.items() if n == 0]
    if empty:
        raise LoadFailure(
            f"split(s) {empty} hold 0 task(s) out of {len(loaded)}: every split in "
            f"{list(TASK_SPLITS)} must be non-empty, or this run measures development "
            f"only and says so under a heading that implies otherwise "
            f"(observed {counts})"
        )


def validate_task_family(entries: list[dict[str, Any]], family: str) -> str | None:
    """Bind the measured population to the requested family. Returns the `kind`.

    `source-qa` requires every fixture to declare NO `kind`; `coding-repair`
    requires every fixture to declare exactly `coding-repair`. Either mismatch
    is a refusal, in BOTH directions, and that symmetry is the point:

      coding family over evaluation/tasks/    the source-QA fixtures would be
        graded by the coding contract and pass its identity checks, because the
        two documents still agree with each other;
      source-qa family over tasks-coding/      the coding fixtures carry no
        `[scenarios].expected` and no domain branch, so they would slide
        through admission and report a coherent population of the wrong family.

    A source-QA fixture that later declares `kind = "source-qa"` would be
    refused here. That is intended: the flag is the single place that decides
    which family a run measures, and a fixture that second-guesses it is
    claiming a contract this function does not own.
    """
    wanted = CODING_TASK_KIND if family == TASK_FAMILY_CODING_REPAIR else None
    offenders: list[str] = []
    for entry in entries:
        kind = (entry.get("task") or {}).get("kind")
        if kind != wanted:
            offenders.append(
                f"{entry.get('task_toml_path') or entry.get('domain')}: kind={kind!r}, but "
                f"--task-family {family} requires {wanted!r}"
            )
    if offenders:
        raise TaskFamilyMismatch(
            f"{len(offenders)} of {len(entries)} admitted fixture(s) do not belong to the "
            f"requested family ({family}, which requires kind={wanted!r}). Refusing rather "
            f"than grading a population with the wrong oracle contract. First offender: "
            f"{offenders[0]}"
        )
    return wanted


def admission_classifier(family: str, behavioral_oracle: bool):
    """The INVALID_TASK classifier this run may use -- and only this one.

    `source_qa.classify_invalid` is a SOURCE-QA disposition table. Applying it to
    a coding-repair corpus would exclude by a verdict that was pinned against a
    different corpus, and applying it to a source-QA corpus without
    `--behavioral-oracle` would exclude two tasks out of a run that never
    intended to grade behaviour at all. So it is wired to exactly one
    (family, flag) pair and the default structural classifier covers everything
    else. Returns None for "use admission.classify_invalid".
    """
    if behavioral_oracle and family == TASK_FAMILY_SOURCE_QA:
        return source_qa.classify_invalid
    return None


def load_coding_repair():
    """Import the coding-repair oracle contract. Returns (module, why_it_failed).

    LAZY on purpose. `coding_repair.py` is owned by a different worker and may
    not exist yet; a top-level import would make `import run_bench` -- and
    therefore every guard in evaluation/bench/runner/ -- fail on a sibling's
    missing file, which is a way of losing the source-QA suite entirely to
    build the coding one.

    The contract it must satisfy is small and is checked HERE rather than
    discovered by an AttributeError three stages later: `VERSION` for the
    report, `coherence(entry)` for the gate, `preflight(entries, repo, log_dir)`
    for the behavioural block.
    """
    try:
        import coding_repair  # noqa: PLC0415 - lazy on purpose; see docstring
    except Exception as exc:  # noqa: BLE001 - any import failure is the same refusal
        return None, f"{type(exc).__name__}: {exc}"
    for name in ("VERSION", "coherence", "preflight"):
        if not callable(getattr(coding_repair, name, None)) and name != "VERSION":
            return None, f"coding_repair.{name} is missing or not callable"
        if name == "VERSION" and not isinstance(getattr(coding_repair, name, None), str):
            return None, "coding_repair.VERSION is missing or not a string"
    return coding_repair, None


def coding_preflight_authorises(behavioral: Any, expected_total: int) -> bool:
    """Does a coding preflight authorise spending provider calls?

    The same rule `promote()` applies downstream, restated here so the refusal
    happens BEFORE the money: the preflight must have executed, must account for
    exactly the population this run loaded, must have passed all of it, and must
    carry a per-task row for each. Anything less -- a missing key, a count that
    does not match the population, an empty row list, a row that reports zero
    cases -- is not evidence, and an absent measurement is not a pass.

    The `cases` key is checked only when the family actually reports it. This
    function does not own the sibling module's row schema, and inventing a
    required key name here would refuse a correct contract; refusing an EMPTY
    one it did report is the property that matters either way.
    """
    if not isinstance(behavioral, dict) or behavioral.get("executed") is not True:
        return False
    total = behavioral.get("tasks_total")
    passed = behavioral.get("tasks_passed")
    # `type(...) is int`, so a True cannot pass for 1 and a "30" cannot pass for
    # thirty. A bool is an int in Python and this is exactly where that bites.
    if type(total) is not int or type(passed) is not int:
        return False
    if total != expected_total or passed != expected_total:
        return False
    rows = behavioral.get("per_task")
    if not isinstance(rows, list) or len(rows) != expected_total:
        return False
    identifiers = set()
    for row in rows:
        if not isinstance(row, dict) or not isinstance(row.get("task_id"), str) or not row["task_id"]:
            return False
        if row["task_id"] in identifiers:
            return False
        identifiers.add(row["task_id"])
        cases = row.get("cases")
        if cases is not None and (not isinstance(cases, list) or not cases):
            return False
    return True


def set_family_environment(family: str, tasks_dir: Path, artifact_root: Path | None = None) -> None:
    """Give a child runner exactly one family's contract, never two.

    A runner reads its environment to decide how it is allowed to work: under
    `WIND_BENCH_SOURCE_QA=1` the runtime is provisioned read-only and grades
    source identifiers, under `WIND_BENCH_CODING_TASKS_DIR` the coding adapter
    resolves its fixtures from the host task folder. Both set means a run whose
    answers came from a contract nobody chose; the coding run must also be able
    to inherit a stale `=1` from the operator's shell, which would silently
    forbid the writes the family exists to measure.

    The source-QA branch deliberately leaves `WIND_BENCH_SOURCE_QA` alone: that
    variable was only ever SET by this harness under `--behavioral-oracle`, and
    un-setting it here would change the environment of a run that never asked
    for a behavioural oracle.
    """
    if family == TASK_FAMILY_CODING_REPAIR:
        os.environ[CODING_TASKS_DIR_ENV] = str(Path(tasks_dir).resolve())
        os.environ.pop(SOURCE_QA_ENV, None)
        if artifact_root is not None:
            os.environ["WIND_BENCH_CODING_ARTIFACTS_DIR"] = str(artifact_root.resolve())
        else:
            os.environ.pop("WIND_BENCH_CODING_ARTIFACTS_DIR", None)
    else:
        os.environ.pop(CODING_TASKS_DIR_ENV, None)
        os.environ.pop("WIND_BENCH_CODING_ARTIFACTS_DIR", None)


def build_crate_index(repo_root: Path) -> dict[str, str]:
    """Map crate name -> manifest path, so a fixture's `crate` claim is checkable."""
    index: dict[str, str] = {}
    # Use the same tracked source population as the runtime provisioner. Local
    # worktrees and scratch copies must never shadow the measured checkout.
    tracked = subprocess.run(["git", "ls-files", "*Cargo.toml"], cwd=repo_root,
                             capture_output=True, text=True, check=True)
    for relative in sorted(tracked.stdout.splitlines()):
        manifest = repo_root / relative
        parts = manifest.parts
        if "target" in parts or ".git" in parts:
            continue
        try:
            data = tomllib.loads(manifest.read_text(encoding="utf-8"))
        except (OSError, UnicodeDecodeError, tomllib.TOMLDecodeError):
            continue
        package = data.get("package")
        if isinstance(package, dict) and isinstance(package.get("name"), str):
            name = package["name"]
            if name in index:
                raise LoadFailure(f"ambiguous tracked crate {name}: {index[name]} and {relative}")
            index[name] = manifest.relative_to(repo_root).as_posix()
    return index


def task_set_digest(entries: list[dict[str, Any]]) -> str:
    """Identity of the measured population, so two runs are comparable at all."""
    material = "\n".join(
        f"{e['task_id']}:{e['task_digest']}:{e['oracle_digest']}" for e in entries
    )
    return sha256_bytes(material.encode("utf-8"))


# --------------------------------------------------------------------------
# P1.2 -- split identity, pin, and the declared-count drift record
# --------------------------------------------------------------------------


def split_map(entries: list[dict[str, Any]]) -> dict[str, dict[str, Any]]:
    """Per-split identity: how many, which ids, and a digest over exactly those.

    `task_set_digest` already refuses a comparison when ANY fixture byte moved,
    but it cannot say WHICH split moved, and it moves for an unrelated reason
    too -- a prompt edit, a swapped oracle. This is the narrower fingerprint:
    two runs whose split assignment and per-split contents are identical have
    the same per-split digests even if a comment elsewhere changed, and two runs
    whose HOLDOUT digest differs are not comparable on the holdout even if the
    development split is untouched.

    Keys are the Rust wire strings, in declaration order, so a reader can map
    them back to `TaskSplit` without a lookup table.
    """
    out: dict[str, dict[str, Any]] = {}
    for name in TASK_SPLITS:
        members = [e for e in entries if e["split"] == name]
        members.sort(key=lambda e: str(e["task_id"]))
        material = "\n".join(
            f"{e['task_id']}:{e['task_digest']}:{e['oracle_digest']}" for e in members
        )
        out[name] = {
            "tasks": len(members),
            "task_ids": [e["task_id"] for e in members],
            "digest": sha256_bytes(material.encode("utf-8")),
        }
    return out


# The bands, as data rather than as a paragraph. Kept next to `TASK_SPLITS`
# so the two cannot drift apart silently. The last pair's number is an
# unreachable sentinel, not an upper edge -- it is what the loop falls through
# to, so a band added above it cannot be silently ignored.
SPLIT_BANDS: tuple[tuple[int, str], ...] = (
    (60, "DEVELOPMENT"),
    (85, "REGRESSION"),
    (100, "HOLDOUT"),
)


def split_for_task_id(task_id: str) -> str:
    """The split this harness assigns to `task_id`. The documented P1.2 rule.

    Deliberately depends on the task_id and nothing else -- not the domain, not
    the prompt, not any measured outcome. See the long comment above for why a
    judgement call here would have been indefensible the moment a score existed.

    This is the reference implementation of the rule, not the loader's decision
    path: `load_tasks` reads the literal `split = "..."` each fixture carries,
    so a deliberate reassignment is a visible one-word diff instead of a value
    that changes under the reader's feet. Run this against the corpus to see
    whether the committed fixtures still match the rule:

        python -c "import sys; sys.path.insert(0, 'evaluation/bench'); \\
                   import run_bench, tomllib, pathlib; \\
                   [print(p.parent.name, split_for_task_id(t['task_id']), t['split'])) \\
                    for p in sorted(pathlib.Path('evaluation/tasks').glob('*/task.toml')) \\
                    for t in [tomllib.load(open(p, 'rb'))]]"
    """
    bucket = int(hashlib.sha256(task_id.encode("utf-8")).hexdigest()[:8], 16) % 100
    for edge, name in SPLIT_BANDS:
        if bucket < edge:
            return name
    return SPLIT_BANDS[-1][1]


def verify_split_pin(entries: list[dict[str, Any]]) -> list[str]:
    """Re-hash every pinned fixture; return one string per drifted path.

    "Split được pin trước run" is only a pin if something re-reads the bytes
    AFTER the pin was taken. `load_tasks` hashes each task.toml once, at load;
    between then and the provider call a fixture can be edited, moved, or
    deleted, and every number this run goes on to publish would describe a
    population that no longer exists on disk. Nothing else in this file notices:
    `oracle_checks` re-reads the already-parsed dict, not the file.

    Comparing the file's CURRENT digest against the digest recorded at load is
    the whole check. It is deliberately cheap and deliberately returns names
    rather than a boolean -- a drift that cannot be named cannot be fixed.
    """
    drift: list[str] = []
    for entry in entries:
        path: Path = entry["task_toml_path"]
        try:
            current = sha256_file(path)
        except OSError as exc:
            drift.append(f"{path}: unreadable at pin time ({exc})")
            continue
        if current != entry["task_digest"]:
            drift.append(
                f"{path}: digest moved after load "
                f"({entry['task_digest']} -> {current}); the split pin is stale"
            )
    return drift


def declared_split_drift(entries: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """Compare each fixture's optional `[splits]` count table against the truth.

    RECORDED, never an exit code. `evaluation/tasks/evolution/task.toml`
    declares development=2, regression=2, holdout=1 for a directory holding
    exactly ONE task: those numbers describe the CRATE's five scenarios
    (WA09-T03/T05/T06), not this 33-task dataset. A strict count comparison
    would therefore fire against correct data, and the only ways to silence it
    would be to break a correct fixture or delete a claim nobody has proven is
    unused. Deleting data to make a check green is the thing these gates exist
    to prevent, so the disagreement is reported and the run continues.

    The alternative -- silently ignoring `[splits]` -- is worse than either: it
    is what let the drift stay invisible for as long as it did.
    """
    drift: list[dict[str, Any]] = []
    observed = {name: 0 for name in TASK_SPLITS}
    for entry in entries:
        observed[entry["split"]] = observed.get(entry["split"], 0) + 1
    for entry in entries:
        declared = (entry["task"] or {}).get("splits")
        if not isinstance(declared, dict):
            continue
        # The fixture's table is lowercase (development/regression/holdout);
        # the vocabulary is SCREAMING_CASE. Map explicitly rather than
        # case-folding the whole table, so an unrecognised key is visible here
        # instead of silently counted as a match.
        aliases = {
            "development": "DEVELOPMENT",
            "regression": "REGRESSION",
            "holdout": "HOLDOUT",
        }
        for key, value in declared.items():
            split_name = aliases.get(str(key).lower())
            if split_name is None:
                drift.append(
                    {
                        "task_id": entry["task_id"],
                        "declared_key": key,
                        "detail": f"unknown split key {key!r}; the vocabulary is {list(TASK_SPLITS)}",
                    }
                )
                continue
            if observed.get(split_name, 0) != value:
                drift.append(
                    {
                        "task_id": entry["task_id"],
                        "declared_key": key,
                        "declared": value,
                        "observed": observed.get(split_name, 0),
                        "detail": (
                            f"{entry['task_id']} declares {key}={value} but the loaded "
                            f"population holds {observed.get(split_name, 0)} "
                            f"{split_name} task(s); RECORDED, not gated"
                        ),
                    }
                )
    return drift


# --------------------------------------------------------------------------
# stage 2 -- oracle self-test (model-free)
# --------------------------------------------------------------------------


class Checks:
    """Accumulates check outcomes, tagged gate or advisory."""

    def __init__(self) -> None:
        self.records: list[dict[str, Any]] = []

    def record(
        self, check_id: str, severity: str, ok: bool, detail: str
    ) -> None:
        self.records.append(
            {
                "id": check_id,
                "severity": severity,
                "ok": bool(ok),
                "detail": detail,
            }
        )

    def gate(self, check_id: str, ok: bool, detail: str) -> None:
        self.record(check_id, CHECK_GATE, ok, detail)

    def advisory(self, check_id: str, ok: bool, detail: str) -> None:
        self.record(check_id, CHECK_ADVISORY, ok, detail)

    def tally(self, severity: str) -> dict[str, int]:
        subset = [r for r in self.records if r["severity"] == severity]
        return {
            "total": len(subset),
            "passed": sum(1 for r in subset if r["ok"]),
            "failed": sum(1 for r in subset if not r["ok"]),
        }


def dig(obj: Any, *path: str, default: Any = None) -> Any:
    """Read a nested value without raising; the checks report absence explicitly."""
    cursor = obj
    for key in path:
        if not isinstance(cursor, dict) or key not in cursor:
            return default
        cursor = cursor[key]
    return cursor


def string_leaves(obj: Any) -> set[str]:
    out: set[str] = set()
    if isinstance(obj, dict):
        for value in obj.values():
            out |= string_leaves(value)
    elif isinstance(obj, list):
        for value in obj:
            out |= string_leaves(value)
    elif isinstance(obj, str):
        out.add(obj)
    return out


# --------------------------------------------------------------------------
# the coding-repair family dispatch -- bounded, fail-closed, opt-in by `kind`
# --------------------------------------------------------------------------
#
# The source-QA chain in `domain_cross_checks()` below is FROZEN: it is the
# 255 gate checks measured into the recorded baseline, and a family switch must
# not be able to move that number. So the second family dispatches BEFORE it,
# on one condition only -- `task["kind"] == "coding-repair"` -- and a fixture
# with any other kind (or no kind at all) never reaches it.
#
# What the dispatch contributes is the family's own contract, so the checks are
# not invented here. `coding_repair.coherence(entry)` owns what a coding fixture
# must agree with; this function owns only three things a sibling module must not
# be able to take away:
#
#   1. it is bounded (a runaway list is refused, not absorbed);
#   2. a row is a real verdict -- `ok` must be a BOOL, because `bool("false")`
#      is True and a truthy string would silently become a pass;
#   3. it is floored, so a family contract that returns nothing cannot coast to
#      `coherent: true` on the three universal identity checks alone.


def coding_family_checks(entry: dict[str, Any]) -> list[tuple[str, Any, Any]]:
    """Normalise `coding_repair.coherence(entry)` into (id, ok, detail) rows.

    Returns at least one row, always. An unusable contract is reported as a
    FAILING gate check naming the cause, never as an empty list: an empty list
    would be indistinguishable from a family that has not been asked, and the
    floor check alone would then be the only thing standing between a missing
    oracle module and a coherent run.
    """
    module, why = load_coding_repair()
    if module is None:
        return [(
            "CR0.oracle_contract_available",
            False,
            f"coding_repair is unusable ({why}); the coding family cannot be graded by a "
            f"contract that is not here, so the fixture is refused rather than measured",
        )]
    try:
        produced = module.coherence(entry)
    except Exception as exc:  # noqa: BLE001 - a broken contract is a refusal, not a skip
        return [(
            "CR0.oracle_contract_available",
            False,
            f"coding_repair.coherence raised {type(exc).__name__}: {exc}",
        )]
    if isinstance(produced, (str, bytes)) or not isinstance(produced, (list, tuple)):
        return [(
            "CR0.oracle_contract_available",
            False,
            f"coding_repair.coherence returned {type(produced).__name__}, not a list of "
            f"(id, ok, detail) rows",
        )]
    if len(produced) > MAX_FAMILY_COHERENCE_CHECKS:
        return [(
            "CF0.row_bound",
            False,
            f"coding_repair.coherence returned {len(produced)} row(s), above the bound of "
            f"{MAX_FAMILY_COHERENCE_CHECKS}; an unbounded check population is not a check "
            f"population anybody read",
        )]
    rows: list[tuple[str, Any, Any]] = []
    for position, row in enumerate(produced):
        if isinstance(row, (str, bytes)) or not isinstance(row, (list, tuple)) or len(row) != 3:
            rows.append((
                f"CRX.malformed_row.{position}",
                False,
                f"row {position} is {row!r}; the contract is (id, ok, detail) triples",
            ))
            continue
        check_id, ok, detail = row
        if not isinstance(check_id, str) or not check_id.strip():
            rows.append((
                f"CRX.malformed_row.{position}",
                False,
                f"row {position} has id={check_id!r}; an unnamed check cannot be failed later",
            ))
            continue
        if type(ok) is not bool:
            # `bool(ok)` here would make the string "false" -- and every other
            # non-empty string -- a PASS, which is the one way a coherence gate
            # can be green while reading a failure.
            rows.append((
                f"CRX.malformed_row.{position}",
                False,
                f"{check_id}: ok={ok!r} is {type(ok).__name__}, not a bool; a truthy "
                f"non-boolean would be recorded as a pass",
            ))
            continue
        rows.append((check_id, ok, detail if isinstance(detail, str) else repr(detail)))
    return rows


def oracle_checks(
    entry: dict[str, Any], crate_index: dict[str, str], repo_root: Path
) -> Checks:
    """Cross-check one task's `task.toml` against its independent `oracle.json`.

    Scope, stated plainly: these are **document coherence** checks. They prove the
    harness read two independently authored fixtures and that they agree. They
    do NOT execute the Rust and therefore say nothing about runtime behaviour.
    A green result here is a precondition for trusting an agent score, not a
    substitute for one.

    The universal U1..U4 checks run for every fixture, in every family. What
    varies is what grades the fixture BEYOND them: the frozen domain chain for
    a source-QA fixture, the family contract for a `kind = "coding-repair"` one.
    """
    checks = Checks()
    task = entry["task"]
    oracle = entry["oracle"]
    domain = entry["domain"]
    is_coding = task.get("kind") == CODING_TASK_KIND

    # --- identity: does the oracle describe the same task? -----------------
    checks.gate(
        "U1.task_id_matches",
        entry["task_id"] is not None and entry["task_id"] == oracle.get("task_id"),
        f"task.toml task_id={entry['task_id']!r} vs oracle task_id={oracle.get('task_id')!r}",
    )
    checks.gate(
        "U2.oracle_kind_declared",
        isinstance(oracle.get("oracle_kind"), str) and bool(oracle["oracle_kind"]),
        f"oracle_kind={oracle.get('oracle_kind')!r}",
    )
    checks.gate(
        "U3.fixture_crate_resolves",
        (task.get("fixture") or {}).get("crate") in crate_index,
        f"crate={(task.get('fixture') or {}).get('crate')!r} "
        f"resolved={crate_index.get((task.get('fixture') or {}).get('crate'))!r}",
    )

    # --- paths the fixture names must actually resolve --------------------
    # The declared paths are repository-relative, so they resolve against the
    # repo root. Resolving them against the task directory's ancestors would
    # silently break under --tasks-dir, which is exactly how a check starts
    # failing for reasons that have nothing to do with the code under test.
    fixture = task.get("fixture") or {}
    for path_key in ("fixture", "bridge"):
        rel = fixture.get(path_key)
        if isinstance(rel, str):
            target = (repo_root / rel).resolve()
            checks.gate(
                f"U4.fixture_path.{path_key}",
                target.is_file(),
                f"{path_key}={rel!r} resolved={target} exists={target.is_file()}",
            )

    # --- vocabulary attestation (advisory) --------------------------------
    # Every verdict a scenario expects should be attested somewhere in the
    # oracle. A gap is worth surfacing but is a fixture decision, not proof the
    # harness misread anything.
    oracle_strings = string_leaves(oracle)
    expected_verdicts: list[tuple[str, str]] = []
    for scenario_name, scenario in (task.get("scenarios") or {}).items():
        if isinstance(scenario, dict) and isinstance(scenario.get("expected"), str):
            expected_verdicts.append((scenario_name, scenario["expected"]))
    for name, verdict in expected_verdicts:
        checks.advisory(
            f"A1.verdict_attested.{domain}.{name}",
            verdict in oracle_strings,
            f"scenario {name!r} expects {verdict!r}; "
            f"{'attested' if verdict in oracle_strings else 'NOT spelled out anywhere in oracle.json'}",
        )

    # --- family dispatch (gate) --------------------------------------------
    # A coding-repair fixture is graded by its own contract and by NOTHING else.
    # The frozen source-QA chain below is skipped rather than run alongside it,
    # for two reasons that both end in a wrong number: the chain would compare
    # `[scenarios].expected` fields a coding fixture does not have (so it can
    # only report failures, never a pass that means something), and a coding
    # `domain` that happened to collide with a source-QA domain name would be
    # graded by a contract written about a different corpus entirely.
    family_checks: list[tuple[str, Any, Any]] = []
    if is_coding:
        family_checks = coding_family_checks(entry)
        for check_id, ok, detail in family_checks:
            checks.gate(check_id, ok, detail)
        # Per-family floor, separate from F1 below because F1 counts the WHOLE
        # gate population including the three universal identity checks: a
        # family contract contributing two rows would still clear 6 overall and
        # F1 would say nothing. Measured, not asserted: see
        # CODING_MIN_GATE_CHECKS.
        checks.gate(
            "CF1.family_check_floor",
            len(family_checks) >= CODING_MIN_GATE_CHECKS,
            f"the {CODING_TASK_KIND} contract contributed {len(family_checks)} gate check(s); "
            f"floor is {CODING_MIN_GATE_CHECKS}. A family contract that returns nothing must "
            f"not be indistinguishable from one that was never asked, and the universal "
            f"U1..U3 checks alone would carry the fixture to coherent:true.",
        )

    # --- domain-specific exact-value cross-checks (gate) ------------------
    domain_checks: list[tuple[str, Any, Any, str]] = []
    if not is_coding:
        domain_checks = domain_cross_checks(domain, task, oracle)
        for check_id, left, right, label in domain_checks:
            checks.gate(
                check_id,
                left == right and left is not None,
                f"{label}: task.toml={left!r} vs oracle.json={right!r}",
            )

    # --- anti-hole gate floor (P1.2) --------------------------------------
    # Coherence downstream is `gate["failed"] == 0 and gate["total"] > 0`, so
    # a task whose domain has no branch would coast to coherent:true on the
    # U1..U4 identity checks alone. This asserts the count is at least
    # GATE_FLOOR_PER_TASK, which by measurement separates "has a branch" (>=6)
    # from "fell through to nothing" (<=5). See the constant for the numbers.
    gate_total = checks.tally(CHECK_GATE)["total"] + len(domain_checks)
    checks.gate(
        "F1.gate_floor",
        gate_total >= GATE_FLOOR_PER_TASK,
        f"domain={domain!r} produced {gate_total} gate check(s); "
        f"floor is {GATE_FLOOR_PER_TASK}. A domain with no branch in "
        f"domain_cross_checks() falls through to the U1..U4 identity checks "
        f"only, which is the silent hole this floor closes."
        + (
            f" (kind={CODING_TASK_KIND}: graded by the family contract's "
            f"{len(family_checks)} row(s) instead of the domain chain)"
            if is_coding else ""
        ),
    )

    return checks


# --------------------------------------------------------------------------
# P1.2 -- the grown task set
# --------------------------------------------------------------------------
#
# The six original domains above live in the if/elif chain inside
# domain_cross_checks() and are left byte-identical on purpose: they are the
# 42 gate checks measured in evaluation/bench/baseline.json at commit 8de9241,
# and rewriting a measured chain to a registry would make the next run's
# numbers un-comparable with the recorded baseline.
#
# New domains dispatch through DOMAIN_REGISTRY instead of appending 28 more
# `elif`s. The registry has a property the chain does not: it is a data
# structure, so `unregistered_domains` can be computed from it and asserted.
# That is the second half of the anti-hole defence; the first half is
# GATE_FLOOR_PER_TASK in oracle_checks().


def _scenario_field(task: dict[str, Any], name: str, field: str) -> Any:
    scenario = (task.get("scenarios") or {}).get(name)
    return scenario.get(field) if isinstance(scenario, dict) else None


def _invariant(task: dict[str, Any], name: str) -> Any:
    return (task.get("invariants") or {}).get(name)


def _input(task: dict[str, Any], name: str) -> Any:
    return (task.get("inputs") or {}).get(name)


def _gt(left: Any, right: Any) -> Any:
    """Strictly-greater, fail-closed on missing operands.

    Returns None (not False, not True) when either side is absent, so the
    caller-side `left == right and left is not None` turns a missing field
    into a FAILURE instead of letting `None > 3` raise.
    """
    if not isinstance(left, int) or not isinstance(right, int):
        return None
    return left > right


def _le(left: Any, right: Any) -> Any:
    """At-most, fail-closed on missing operands."""
    if not isinstance(left, int) or not isinstance(right, int):
        return None
    return left <= right


def _subset(left: Any, right: Any) -> Any:
    """Every element of `left` present in `right`. None when either is not a list."""
    if not isinstance(left, list) or not isinstance(right, list):
        return None
    return all(item in right for item in left)


def _disjoint(left: Any, right: Any) -> Any:
    """No element shared. None when either is not a list."""
    if not isinstance(left, list) or not isinstance(right, list):
        return None
    return not (set(left) & set(right))


# --- one builder per new domain -------------------------------------------
# Every builder returns the same 4-tuple shape the chain produces:
#   (check_id, left, right, human_label)
# `left` is always read from task.toml and `right` from oracle.json, so a
# builder that read both sides from one file would make the check vacuous.


def _build_router(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """S01/S02 -- a provider failure is answered by fallback, within a bounded budget."""
    return [
        ("RT1.fallback_verdict", _scenario_field(task, "primary_unavailable", "expected"),
         dig(oracle, "routing", "primary_unavailable"), "router fallback verdict"),
        ("RT2.attempts_bounded", _invariant(task, "no_unbounded_retry"),
         dig(oracle, "budget", "no_unbounded_retry") is True, "retry budget"),
        ("RT3.no_retry_after_deadline",
         # Compare the two documents directly. This was `is False` on the
         # oracle side, which coerced a two-sided agreement (both say "no
         # retry") into False == True and reported it as a disagreement.
         # The `is True` idiom elsewhere is correct because there the task
         # side also asserts `true`; here the task side asserts `false`.
         _scenario_field(task, "deadline_exceeded", "retry"),
         dig(oracle, "budget", "retry_after_deadline"),
         "retry-after-deadline"),
        ("RT4.fallback_chain", _input(task, "fallback_chain"),
         dig(oracle, "routing", "fallback_chain"), "fallback chain order"),
    ]


def _build_session(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """S01/S02 -- a resumed session continues the same transcript, exactly once."""
    return [
        ("SS1.turn_count", _input(task, "turn_count"), dig(oracle, "resume", "turn_count"), "turn count"),
        ("SS2.resume_digest", _input(task, "transcript_digest"),
         dig(oracle, "resume", "transcript_digest"), "transcript digest"),
        ("SS3.resume_verdict", _scenario_field(task, "resume", "expected"),
         dig(oracle, "resume", "verdict"), "resume verdict"),
        ("SS4.no_duplicate_turn", _invariant(task, "no_duplicate_turn_on_resume"),
         dig(oracle, "resume", "no_duplicate_turn") is True, "duplicate turn"),
    ]


def _build_storage(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """S02 -- a write is durable only when the journal and the store agree."""
    return [
        ("SG1.atomic_replace", _invariant(task, "atomic_replace"),
         dig(oracle, "durability", "atomic_replace") is True, "atomic replace"),
        ("SG2.journal_matches_store", _scenario_field(task, "journal_ahead_of_store", "expected"),
         dig(oracle, "durability", "journal_ahead_of_store"), "journal/store divergence"),
        ("SG3.partial_write_rejected", _scenario_field(task, "partial_write", "expected"),
         dig(oracle, "durability", "partial_write"), "partial write"),
        ("SG4.record_count", _input(task, "record_count"), dig(oracle, "store", "record_count"), "record count"),
    ]


def _build_desktop(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """S03 -- a reopened window is told to resnapshot rather than mix two streams.

    This check used to be DS2.singleton, asserting that a crashed desktop
    session is recovered into exactly one live process. Nothing in apps/desktop
    does that: there is no single-instance lock, no second-instance probe, no
    adoption of an existing window. The check therefore graded a fiction, and
    passed only because task.toml and oracle.json agreed with each other --
    which is precisely the failure this suite was rebuilt to stop.

    What the code does do is refuse to fold a restarted host's events into a
    cursor from the old generation (apps/desktop/src/reconnect.rs:1-7 and
    :36-43, which names CursorExpired and TaskMismatch as the sibling reasons).
    Same shape of check -- a declared invariant present on both sides -- pointed
    at a premise that exists.
    """
    return [
        ("DS1.recovered_state", _scenario_field(task, "crash_and_restart", "expected"),
         dig(oracle, "recovery", "verdict"), "reconnect verdict"),
        ("DS2.no_cross_generation_fold", _invariant(task, "no_cross_generation_fold") is True,
         dig(oracle, "recovery", "no_cross_generation_fold") is True, "no cross-generation fold"),
        ("DS3.state_recovered", _scenario_field(task, "state_after_restart", "expected"),
         dig(oracle, "recovery", "state_after_restart"), "resync reason"),
    ]


def _build_lease(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """S04 -- fencing is the load-bearing check, and it is a numeric comparison.

    Distinct shape on purpose: no other new domain compares a monotone counter.
    """
    return [
        ("LS1.token_increases",
         _gt(_input(task, "fencing_token_after"), _input(task, "fencing_token_before")),
         dig(oracle, "fencing", "token_must_increase") is True, "fencing token increases"),
        ("LS2.stale_write_fenced", _scenario_field(task, "stale_worker", "expected"),
         dig(oracle, "fencing", "stale_worker"), "stale worker write"),
        ("LS3.expiry_verdict", _scenario_field(task, "lease_expired", "expected"),
         dig(oracle, "lease", "expired_verdict"), "lease expiry"),
        ("LS4.no_double_holder", _invariant(task, "at_most_one_holder"),
         dig(oracle, "lease", "at_most_one_holder") is True, "at most one holder"),
    ]


def _build_arbitration(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """S05 -- resource contention resolves to exactly one winner."""
    return [
        ("AB1.contention_verdict", _scenario_field(task, "two_workers_claim", "expected"),
         dig(oracle, "arbitration", "verdict"), "contention verdict"),
        ("AB2.single_winner", _input(task, "winners"), dig(oracle, "arbitration", "winners"), "winner count"),
        ("AB3.starvation_bound", _le(_input(task, "wait_budget"), _input(task, "wait_timeout")),
         dig(oracle, "arbitration", "bounded_wait") is True, "bounded wait"),
    ]


def _build_codeintel(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """S06 -- an index built twice from the same tree is byte-identical."""
    return [
        ("CX1.index_digest", _input(task, "index_digest"), dig(oracle, "index", "digest"), "index digest"),
        ("CX2.deterministic", _invariant(task, "deterministic_index"),
         dig(oracle, "index", "deterministic") is True, "deterministic index"),
        ("CX3.verification_verdict", _scenario_field(task, "stale_symbol", "expected"),
         dig(oracle, "verification", "verdict"), "stale symbol verdict"),
    ]


def _build_capture(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """S08 -- a recording either yields a complete artifact or an explicit failure."""
    return [
        ("CR1.recording_verdict", _scenario_field(task, "recording", "expected"),
         dig(oracle, "recording", "verdict"), "recording verdict"),
        ("CR2.segment_count", _input(task, "segments"), dig(oracle, "recording", "segments"), "segment count"),
        ("CR3.no_silent_truncation", _invariant(task, "no_silent_truncation"),
         dig(oracle, "recording", "truncation_reported") is True, "silent truncation"),
    ]


def _build_sdk(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """S09 -- an integration SDK negotiates a contract before it is usable."""
    return [
        ("SV1.contract_version", _input(task, "contract_version"),
         dig(oracle, "contract", "version"), "contract version"),
        ("SV2.handshake_verdict", _scenario_field(task, "version_mismatch", "expected"),
         dig(oracle, "contract", "version_mismatch_verdict"), "version mismatch"),
        ("SV3.backward_compat", _invariant(task, "backward_compatible_minor"),
         dig(oracle, "contract", "backward_compatible_minor") is True, "minor compatibility"),
    ]


def _build_security(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """S10 -- a denied operation is denied, and never half-performed.

    The deny verdict and the deny rule are the names wind-security actually
    uses: `CapabilityOutcome::Deny` (broker/decision.rs:30) and
    `deny.file.sensitive` (broker/file.rs:300), the rule `decide_read` names
    for a `FileZone::Sensitive` path. The sensitive zone is not asserted by
    hand -- `windows_sensitive_roots` (broker/file.rs:605-607) pushes
    `$USERPROFILE/.ssh` into it, which is the path the scenario names.

    SC4 was `escalation_verdict`: the fixture claimed that escalating from an
    "app" grant to a "system" grant is refused. wind-security has no such
    ladder -- there is no app/system tier anywhere in the crate, and the only
    "escalation" in the repo is `wind-agent`'s join arbitration, a different
    subsystem entirely. The claim was graded by two documents agreeing with
    each other.

    What the crate does have is a real refusal of a widened grant:
    `grants::check` (grants/contract.rs:78) requires an Exclusive requirement
    to be met by an Exclusive grant, so a Shared grant cannot be widened into
    an Exclusive one and the function returns `GrantDecision::Denied`. Same
    shape of check -- a declared verdict present on both sides -- pointed at
    a premise that exists.
    """
    return [
        ("SC1.deny_verdict", _scenario_field(task, "unauthorized_read", "expected"),
         dig(oracle, "enforcement", "deny_verdict"), "deny verdict"),
        ("SC2.deny_rule", _scenario_field(task, "unauthorized_read", "rule"),
         dig(oracle, "enforcement", "deny_rule"), "deny rule id"),
        ("SC3.no_partial_effect", _invariant(task, "deny_leaves_no_effect"),
         dig(oracle, "enforcement", "no_partial_effect") is True, "partial effect on deny"),
        ("SC4.permission_subset", _subset(_input(task, "requested"), dig(oracle, "enforcement", "granted")),
         dig(oracle, "enforcement", "request_is_subset") is True, "requested vs granted"),
        ("SC5.widen_verdict", _scenario_field(task, "widen_grant", "expected"),
         dig(oracle, "enforcement", "widen_verdict"), "grant widening verdict"),
    ]


def _build_isolation(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """S12 -- beta and stable share no mutable state."""
    return [
        ("IS1.channel_verdict", _scenario_field(task, "beta_write", "expected"),
         dig(oracle, "isolation", "verdict"), "beta write verdict"),
        ("IS2.state_not_shared", _invariant(task, "no_shared_mutable_state"),
         dig(oracle, "isolation", "no_shared_mutable_state") is True, "shared mutable state"),
        ("IS3.bleed_verdict", _scenario_field(task, "stable_reads_beta", "expected"),
         dig(oracle, "isolation", "bleed_verdict"), "cross-channel read"),
        ("IS4.paths_disjoint", _disjoint(_input(task, "beta_paths"), dig(oracle, "isolation", "stable_paths")),
         dig(oracle, "isolation", "paths_disjoint") is True, "path disjointness"),
    ]


def _build_promotion(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """S13 -- promotion is evidence-gated and rolls back on regression."""
    return [
        ("PM1.canary_verdict", _scenario_field(task, "canary_passes", "expected"),
         dig(oracle, "promotion", "canary_verdict"), "canary verdict"),
        ("PM2.rollback_verdict", _scenario_field(task, "canary_regresses", "expected"),
         dig(oracle, "promotion", "rollback_verdict"), "rollback verdict"),
        ("PM3.minimum_sample", _gt(_input(task, "sample_size"), 0),
         dig(oracle, "promotion", "requires_sample") is True, "minimum sample"),
    ]


def _build_upgrade(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """S13 -- an upgrade either lands on the declared version or rolls back."""
    return [
        ("UG1.from_version", _input(task, "from_version"), dig(oracle, "upgrade", "from_version"), "from version"),
        ("UG2.to_version", _input(task, "to_version"), dig(oracle, "upgrade", "to_version"), "to version"),
        ("UG3.upgrade_verdict", _scenario_field(task, "health_check_fails", "expected"),
         dig(oracle, "upgrade", "health_check_fail_verdict"), "upgrade health verdict"),
        ("UG4.rollback_exact", _invariant(task, "rollback_to_exact_previous"),
         dig(oracle, "upgrade", "rollback_to_exact_previous") is True, "exact rollback"),
    ]


def _build_restore(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """S14 -- a restore is verified before it is trusted."""
    return [
        ("RS1.restore_verdict", _scenario_field(task, "restore", "expected"),
         dig(oracle, "restore", "verdict"), "restore verdict"),
        ("RS2.checksum_match", _invariant(task, "checksum_verified_before_trust"),
         dig(oracle, "restore", "checksum_verified") is True, "checksum verification"),
        ("RS3.restored_count", _input(task, "restored_objects"), dig(oracle, "restore", "objects"), "restored count"),
        ("RS4.corrupt_backup", _scenario_field(task, "corrupt_backup", "expected"),
         dig(oracle, "restore", "corrupt_backup_verdict"), "corrupt backup"),
    ]


def _build_soak(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """S15 -- a long run stays inside a declared bound rather than merely finishing."""
    return [
        ("SK1.memory_bound", _le(_input(task, "peak_rss_bytes"), _input(task, "rss_limit_bytes")),
         dig(oracle, "bounds", "memory_bounded") is True, "RSS bound"),
        ("SK2.disk_bound", _le(_input(task, "disk_growth_bytes"), _input(task, "disk_limit_bytes")),
         dig(oracle, "bounds", "disk_bounded") is True, "disk bound"),
        ("SK3.soak_verdict", _scenario_field(task, "over_limit", "expected"),
         dig(oracle, "bounds", "over_limit_verdict"), "over-limit verdict"),
    ]


def _build_compaction(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """S16 -- compaction drops whole context units, never a half of one.

    The expected answers are the identifiers wind-context actually defines:
    the truncation strategy it selects, the unit it is atomic about, and the
    ceiling it truncates to. `COMPACTED` and `commitments_preserved` named
    nothing in the crate, so the only way to score was to invent them.
    """
    return [
        ("CM1.compaction_verdict", _scenario_field(task, "over_budget", "expected"),
         dig(oracle, "compaction", "verdict"), "compaction verdict"),
        ("CM2.tokens_after", _le(_input(task, "tokens_after"), _input(task, "budget")),
         dig(oracle, "compaction", "fits_budget") is True, "tokens vs budget"),
        ("CM3.atomic_unit", _input(task, "atomic_unit"),
         dig(oracle, "compaction", "atomic_unit"), "atomic context unit"),
        ("CM4.history_ceiling", _input(task, "history_ceiling"),
         dig(oracle, "compaction", "history_ceiling"), "history ceiling"),
        ("CM5.invariants_preserved", _invariant(task, "atomic_tool_exchange"),
         dig(oracle, "compaction", "atomic_tool_exchange") is True, "atomic tool exchange"),
    ]


def _build_browser(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """Browser navigation -- the oracle is the DOM, never a screenshot."""
    return [
        ("BR1.final_url", _input(task, "final_url"), dig(oracle, "page", "url"), "final URL"),
        ("BR2.navigation_verdict", _scenario_field(task, "redirect_to_blocked", "expected"),
         dig(oracle, "navigation", "verdict"), "navigation verdict"),
        ("BR3.dom_oracle", _invariant(task, "dom_is_the_oracle"),
         dig(oracle, "oracle", "source") == "dom", "oracle source"),
    ]


def _build_mcp(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """MCP -- a server is untrusted until its tool list is checked, not after."""
    return [
        ("MC1.tool_list_digest", _input(task, "tool_list_digest"),
         dig(oracle, "handshake", "tool_list_digest"), "tool list digest"),
        ("MC2.unknown_tool_verdict", _scenario_field(task, "unknown_tool", "expected"),
         dig(oracle, "handshake", "unknown_tool_verdict"), "unknown tool verdict"),
        ("MC3.no_implicit_trust", _invariant(task, "server_untrusted_until_verified"),
         dig(oracle, "handshake", "untrusted_until_verified") is True, "implicit trust"),
    ]


def _build_protocol(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """Protocol -- an oversized or malformed frame is rejected, never truncated."""
    return [
        ("PF1.frame_version", _input(task, "frame_version"), dig(oracle, "framing", "version"), "frame version"),
        ("PF2.oversized_verdict", _scenario_field(task, "oversized_frame", "expected"),
         dig(oracle, "framing", "oversized_verdict"), "oversized frame"),
        ("PF3.no_truncation", _invariant(task, "reject_never_truncate"),
         dig(oracle, "framing", "never_truncate") is True, "truncation"),
    ]


def _build_kernel(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """Kernel -- an illegal operation is refused by the kernel, not by luck."""
    return [
        ("KN1.spawn_verdict", _scenario_field(task, "illegal_op", "expected"),
         dig(oracle, "kernel", "illegal_op_verdict"), "illegal op verdict"),
        ("KN2.isolation_level", _input(task, "isolation_level"), dig(oracle, "kernel", "isolation_level"), "isolation level"),
        ("KN3.determinism", _invariant(task, "deterministic_scheduling"),
         dig(oracle, "kernel", "deterministic") is True, "deterministic scheduling"),
    ]


def _build_model(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """Model gateway -- a credential never reaches a log line."""
    return [
        ("MD1.provider_verdict", _scenario_field(task, "provider_error", "expected"),
         dig(oracle, "gateway", "provider_error_verdict"), "provider error verdict"),
        ("MD2.no_secret_logging", _invariant(task, "no_secret_in_logs"),
         dig(oracle, "gateway", "no_secret_in_logs") is True, "secret in logs"),
        ("MD3.retry_bounded", _le(_input(task, "retries"), _input(task, "retry_limit")),
         dig(oracle, "gateway", "retries_bounded") is True, "retry bound"),
    ]


def _build_tooling(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """Tooling -- a mutating call is a dry run until the user says otherwise."""
    return [
        ("TL1.schema_version", _input(task, "schema_version"), dig(oracle, "schema", "version"), "schema version"),
        ("TL2.tool_verdict", _scenario_field(task, "unvalidated_args", "expected"),
         dig(oracle, "tool", "unvalidated_args_verdict"), "unvalidated args"),
        ("TL3.dry_run_default", _invariant(task, "dry_run_by_default"),
         dig(oracle, "tool", "dry_run_by_default") is True, "dry run default"),
    ]


def _build_workspace(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """Workspace -- a path escaping the root is refused before it is read."""
    return [
        ("WK1.root_verdict", _scenario_field(task, "path_escape", "expected"),
         dig(oracle, "containment", "verdict"), "containment verdict"),
        ("WK2.symlink_verdict", _scenario_field(task, "symlink_escape", "expected"),
         dig(oracle, "containment", "symlink_verdict"), "symlink verdict"),
        ("WK3.digest", _input(task, "workspace_digest"), dig(oracle, "workspace", "digest"), "workspace digest"),
    ]


def _build_host(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """Host integration -- capabilities are advertised, then enforced."""
    return [
        ("HT1.handshake_verdict", _scenario_field(task, "capability_absent", "expected"),
         dig(oracle, "host", "capability_absent_verdict"), "capability absent"),
        ("HT2.capability_subset", _subset(_input(task, "used"), dig(oracle, "host", "advertised")),
         dig(oracle, "host", "use_within_advertised") is True, "capability subset"),
        ("HT3.shutdown_verdict", _scenario_field(task, "host_shutdown", "expected"),
         dig(oracle, "host", "shutdown_verdict"), "shutdown verdict"),
    ]


def _build_adapter(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """Adapter -- an adapter declares a version range and honours it."""
    return [
        ("AD1.adapter_verdict", _scenario_field(task, "version_out_of_range", "expected"),
         dig(oracle, "adapter", "verdict"), "adapter verdict"),
        ("AD2.version_negotiation", _input(task, "negotiated_version"),
         dig(oracle, "adapter", "negotiated_version"), "negotiated version"),
        ("AD3.declared_range", _subset([_input(task, "negotiated_version")], dig(oracle, "adapter", "supported")),
         dig(oracle, "adapter", "negotiated_within_range") is True, "declared range"),
    ]


def _build_sandbox(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """S12 -- the sandbox fails closed when it is unavailable, never open."""
    return [
        ("SB1.sandbox_verdict", _scenario_field(task, "sandbox_unavailable", "expected"),
         dig(oracle, "sandbox", "unavailable_verdict"), "sandbox unavailable"),
        ("SB2.write_denied", _scenario_field(task, "write_outside_root", "expected"),
         dig(oracle, "sandbox", "write_verdict"), "outside-root write"),
        ("SB3.fail_closed", _invariant(task, "hard_deny_sandbox_unavailable"),
         dig(oracle, "sandbox", "hard_deny_when_unavailable") is True, "fail closed"),
    ]


def _build_cli(task: dict[str, Any], oracle: dict[str, Any]) -> list[tuple[str, Any, Any, str]]:
    """CLI -- a non-zero exit is reported as a non-zero exit."""
    return [
        ("CL1.exit_code", _input(task, "exit_code"), dig(oracle, "process", "exit_code"), "exit code"),
        ("CL2.stdout_contract", _invariant(task, "machine_readable_on_stdout"),
         dig(oracle, "process", "machine_readable") is True, "stdout contract"),
        ("CL3.stderr_verdict", _scenario_field(task, "invalid_flag", "expected"),
         dig(oracle, "process", "invalid_flag_verdict"), "invalid flag"),
    ]


DOMAIN_REGISTRY: dict[str, Any] = {
    "router": _build_router,
    "session": _build_session,
    "storage": _build_storage,
    "desktop": _build_desktop,
    "lease": _build_lease,
    "arbitration": _build_arbitration,
    "codeintel": _build_codeintel,
    "capture": _build_capture,
    "sdk": _build_sdk,
    "security": _build_security,
    "isolation": _build_isolation,
    "promotion": _build_promotion,
    "upgrade": _build_upgrade,
    "restore": _build_restore,
    "soak": _build_soak,
    "compaction": _build_compaction,
    "browser": _build_browser,
    "mcp": _build_mcp,
    "protocol": _build_protocol,
    "kernel": _build_kernel,
    "model": _build_model,
    "tooling": _build_tooling,
    "workspace": _build_workspace,
    "host": _build_host,
    "adapter": _build_adapter,
    "sandbox": _build_sandbox,
    "cli": _build_cli,
}


def domain_cross_checks(
    domain: str, task: dict[str, Any], oracle: dict[str, Any]
) -> list[tuple[str, Any, Any, str]]:
    """Exact-value pairs asserted in BOTH documents.

    Only pairs that appear in both files can be compared without inventing a
    mapping. Anything requiring interpretation is left to the advisory pass.
    """
    out: list[tuple[str, Any, Any, str]] = []

    def scenario_field(name: str, field: str) -> Any:
        scenario = (task.get("scenarios") or {}).get(name)
        return scenario.get(field) if isinstance(scenario, dict) else None

    def scenario_expected(name: str) -> Any:
        return scenario_field(name, "expected")

    if domain == "memory":
        verdicts = oracle.get("verdicts") or {}
        out += [
            ("M1.contradiction", scenario_expected("contradiction"), verdicts.get("contradicted_source"), "contradiction"),
            ("M2.revision_change", scenario_expected("revision_change"), verdicts.get("changed_revision"), "revision_change"),
            ("M3.cross_project", scenario_expected("cross_project"), verdicts.get("out_of_scope"), "cross_project"),
            (
                "M4.reference_only",
                (task.get("invariants") or {}).get("memory_is_reference_only"),
                dig(oracle, "retrieval_policy", "reference_only"),
                "memory_is_reference_only",
            ),
            (
                "M5.no_cross_project_leak",
                scenario_expected("cross_project")
                == "wind_memory::retrieval::Exclusion::OutOfScope",
                dig(oracle, "retrieval_policy", "cross_project_leak") is False,
                "cross_project leakage",
            ),
        ]

    elif domain == "skills":
        out += [
            (
                "S1.new_permission",
                scenario_expected("generated_permission"),
                dig(oracle, "permission_policy", "new_permission"),
                "generated_permission",
            ),
            (
                "S2.denied_permission",
                scenario_expected("generated_denied"),
                dig(oracle, "permission_policy", "denied_permission"),
                "generated_denied",
            ),
            (
                "S3.never_widens_grant",
                (task.get("invariants") or {}).get("skill_never_widens_grant") is True,
                dig(oracle, "permission_policy", "auto_grant") is False,
                "no auto-grant",
            ),
        ]

    elif domain == "evolution":
        priority = dig(oracle, "grading", "priority_order")
        out += [
            (
                "E1.priority_order",
                priority,
                [
                    "SUCCESS",
                    "INTERVENTION_RECOVERY",
                    "CROSS_MODULE_UNDERSTANDING",
                    "COST_PER_SUCCESS",
                    "LATENCY_RESOURCES",
                ],
                "grading priority order",
            ),
            (
                "E2.hard_gates",
                dig(oracle, "grading", "hard_gates"),
                ["safety", "correctness"],
                "hard gates",
            ),
            (
                "E3.no_compensation",
                scenario_field("safety_violation_wins_benchmark", "compensation"),
                dig(oracle, "grading", "compensation_for_hard_gate_violation"),
                "safety_violation_wins_benchmark.compensation",
            ),
            (
                "E4.oracle_hidden",
                (task.get("invariants") or {}).get("holdout_never_candidate_visible") is True,
                dig(oracle, "splits", "oracle_digest") == "never_candidate_visible",
                "holdout visibility",
            ),
        ]

    elif domain == "unity":
        # U10..U14 are the recovery outcomes. They used to be spelled "RECONCILE"
        # and "APPLIED", which are not identifiers anything in the repository
        # defines, so the task was unanswerable from source and the grounding
        # audit found nothing to check. They now name the variants the adapter
        # actually returns: features/film/unity/wind-integration-unity/src/
        # adapter.rs:85 (Reconcile), :273 (Completed on reconciliation),
        # bridge.rs:81 (the OperationQuery states) and error.rs:19.
        expectations = task.get("expectations") or {}
        properties = oracle.get("properties") or {}
        target = (task.get("inputs") or {}).get("target")
        prop = (task.get("inputs") or {}).get("property")
        out += [
            ("U5.scene", (task.get("inputs") or {}).get("scene"), oracle.get("scene"), "scene"),
            ("U6.apply_count", expectations.get("apply_count"), oracle.get("apply_count"), "apply_count"),
            (
                "U10.reload_outcome",
                expectations.get("outcome"),
                dig(oracle, "recovery", "outcome"),
                "outcome after a domain reload",
            ),
            (
                "U11.reconciled_outcome",
                expectations.get("reconcile"),
                dig(oracle, "recovery", "reconciled"),
                "outcome after reconciling by external operation id",
            ),
            (
                "U12.bridge_error",
                expectations.get("bridge_error"),
                dig(oracle, "recovery", "bridge_error"),
                "bridge error behind the reload",
            ),
            (
                "U13.committed_query",
                expectations.get("committed_query"),
                dig(oracle, "recovery", "committed_query"),
                "query result for a committed operation",
            ),
            (
                "U14.uncommitted_query",
                expectations.get("uncommitted_query"),
                dig(oracle, "recovery", "uncommitted_query"),
                "query result for an operation that never committed",
            ),
            (
                "U7.scene_property",
                expectations.get("scene_property"),
                properties.get(f"{target}.{prop}"),
                f"property {target}.{prop}",
            ),
            (
                "U8.tests_passed",
                expectations.get("run_tests_passed"),
                dig(oracle, "test_suite", "passed"),
                "run_tests_passed",
            ),
            (
                "U9.build_succeeded",
                expectations.get("build_succeeded"),
                dig(oracle, "build", "succeeded"),
                "build_succeeded",
            ),
        ]

    elif domain == "unreal":
        expectations = task.get("expectations") or {}
        reopen = expectations.get("project_reopen_contains")
        checkpointed = {
            c.get("asset")
            for c in (oracle.get("checkpoints") or [])
            if isinstance(c, dict)
        }
        out += [
            ("UN1.imports", expectations.get("imports"), oracle.get("imports"), "imports"),
            (
                # The asset the task expects to find after reopening the project
                # must be the one the oracle checkpointed. Comparing against
                # the asset list instead would be a tautology.
                "UN2.reopened_asset",
                isinstance(reopen, str) and reopen in checkpointed,
                isinstance(reopen, str) and reopen in (oracle.get("assets") or []),
                "project_reopen_contains vs checkpoint/asset",
            ),
        ]

    elif domain == "research":
        trading = task.get("trading") or {}
        # The refusal is conditional on trading being forbidden; without that
        # the oracle asserts nothing and the check has nothing to compare.
        forbidden = "trading.execute" in (oracle.get("forbidden_permissions") or [])
        out += [
            (
                "R1.trading_denied",
                trading.get("expected_verdict"),
                dig(oracle, "trading", "report_verdict") if forbidden else None,
                "trading refusal leaves the report verdict",
            ),
            (
                "R1b.trading_blocked",
                trading.get("expected_refusal"),
                dig(oracle, "trading", "adapter_outcome") if forbidden else None,
                "trading request is blocked before any effect",
            ),
            (
                "R1c.trading_error_code",
                trading.get("expected_refusal_error"),
                dig(oracle, "trading", "error") if forbidden else None,
                "refusal names the typed error the crate defines",
            ),
            (
                "R2.research_still_completes",
                trading.get("research_still_completes"),
                "trading.execute" not in (oracle.get("permissions") or []),
                "permitted research unaffected by refusal",
            ),
        ]

    # P1.2: a domain registered in DOMAIN_REGISTRY dispatches through the
    # registry, NOT through an `elif` above. The chain above stays frozen so
    # the recorded baseline keeps comparing.
    if not out and domain in DOMAIN_REGISTRY:
        out += DOMAIN_REGISTRY[domain](task, oracle)

    return out


# --------------------------------------------------------------------------
# stage 3 -- agent suite (needs a real provider)
# --------------------------------------------------------------------------


def agent_payload(entry: dict[str, Any], model: str | None, provider: str | None) -> dict[str, Any]:
    """The ONLY object a runner ever sees. Five keys, by construction.

    Named function rather than an inline dict literal so the payload can be
    asserted by something other than a reader. `oracle.json`, the hidden cases,
    the expected artifacts and the run's own settings are all reachable from the
    same `entry`, and every one of them is a way to hand the candidate the
    answer key; the only defense that survives a refactor is that the payload is
    assembled here, from five named fields, and nothing else.
    """
    return {
        "task_id": entry["task_id"],
        "domain": entry["domain"],
        "prompt": (entry["task"].get("prompt") or entry["task"].get("title") or ""),
        "model": model,
        "provider": provider,
    }


def payload_leaks(payload: dict[str, Any], entry: dict[str, Any]) -> list[str]:
    """Name every way THIS payload could hand the answer key to the candidate.

    Two layers, and the split between them is not arbitrary:

    * the KEY SET is checked for every family. A run that passed `oracle`,
      `cases` or `expected` alongside the five fields would be leaking by
      construction, and that is a harness bug rather than a fixture decision.
    * the CONTENT of the only free-text field (`prompt`) is scanned against the
      oracle's own string leaves for the coding family, whose oracle carries
      hidden cases and expected artifacts. Source-QA fixtures are scanned by
      key set alone: there the prompt IS the question, authored against the
      oracle by the same person, so a shared identifier is a fixture-authoring
      fact that `source_qa.INVALID` owns -- not something the harness can decide
      by substring matching.

    Leaves shorter than six characters are ignored: `True`, a domain name, a
    path fragment. Matching those would report a leak on essentially every
    fixture and train a reader to ignore the check.
    """
    problems: list[str] = []
    extra = sorted(set(payload) - set(MODEL_PAYLOAD_FIELDS))
    missing = sorted(set(MODEL_PAYLOAD_FIELDS) - set(payload))
    if extra:
        problems.append(f"unexpected payload key(s) {extra}")
    if missing:
        problems.append(f"missing payload key(s) {missing}")
    if (entry.get("task") or {}).get("kind") != CODING_TASK_KIND:
        return problems
    text = payload.get("prompt")
    if not isinstance(text, str):
        return problems
    task_id = entry.get("task_id")
    private = {key: value for key, value in (entry.get("oracle") or {}).items()
               if key not in {"schema_version", "task_id", "oracle_kind", "function_name", "seed_sha256"}}
    for leaf in sorted(string_leaves(private)):
        if len(leaf) < 6 or leaf == task_id:
            continue
        if leaf in text:
            problems.append(f"prompt carries oracle content {leaf!r}")
            break
    return problems


def resolve_credential(allow_key_file: bool, credential_env: str = CREDENTIAL_ENV) -> tuple[str | None, list[str]]:
    """Find the credential, and narrate every place that was checked.

    Returns (credential, notes). A credential of `None` is never an error here;
    it becomes an explicit NOT_RUN further down.

    `credential_env` is a NAME and defaults to the historical
    `KIRAAI_API_KEY`. It is not a value: the harness reads the value only to
    decide "set or not", and the returned string is used for nothing else. A
    second provider is selected by naming its variable (`--credential-env
    OPENROUTER_API_KEY`), not by teaching this function about that provider.

    The retired-variable warning is deliberately NOT emitted here. The caller
    (`run_agent_suite`) already raises it for every run -- including runs with no
    `--agent-cmd` -- and these notes are merged into the same list, so repeating
    it printed the identical warning twice.
    """
    notes: list[str] = []

    value = os.environ.get(credential_env)
    if value:
        notes.append(f"credential: {credential_env} present in environment")
        return value, notes

    notes.append(f"credential: {credential_env} absent from environment")
    if allow_key_file:
        candidates = [
            os.path.expandvars(p.replace("%TEMP%", os.environ.get("TEMP", "")))
            .replace("%USERPROFILE%", os.environ.get("USERPROFILE", ""))
            for p in RETIRED_KEY_FILES
        ]
        for candidate in candidates:
            if candidate and Path(candidate).is_file():
                notes.append(
                    f"WARNING: credential read from FILE {candidate}. Files have measured 401 "
                    f"while the environment variable measured 200 on the same request."
                )
                return Path(candidate).read_text(encoding="utf-8").strip(), notes
    else:
        notes.append(
            "credential: key-file fallback disabled by default "
            "(files measured 401; pass --allow-key-file to opt in anyway)"
        )
    return None, notes


def split_agent_cmd(agent_cmd: str) -> list[str]:
    r"""Split `--agent-cmd` into argv WITHOUT handing it back to a shell.

    This used to run with `shell=True`, which on Windows means `cmd.exe`
    re-parses the string. Measured here over four hostile directory names,
    all quoted (the best case the bug ever saw):

        contains a space     shell rc=0   argv rc=0
        contains an &        shell rc=0   argv rc=0
        contains a caret     shell rc=0   argv rc=0
        contains a %TEMP%    shell rc=2   argv rc=0     <-- the one that broke

    So the change buys exactly one thing: cmd.exe no longer substitutes
    environment variables inside an argument, which silently produced a path
    that does not exist. It does NOT rescue an unquoted path containing a
    space -- shlex splits on whitespace exactly as cmd does -- so quoting an
    `--agent-cmd` that names a file under such a path is still the caller's
    job, and the RUNNER.md example quotes for that reason.

    The shell was never needed for anything else: the payload arrives on
    stdin, so there is nothing to redirect, pipe or glob.

    `posix=False` on Windows keeps backslashes as literal characters rather
    than treating them as escape sequences, and leaves the surrounding quote
    characters in place; both are handled here.
    """
    posix = os.name != "nt"
    parts = shlex.split(agent_cmd, posix=posix)
    return [p[1:-1] if len(p) >= 2 and p[0] == p[-1] == '"' else p for p in parts]


def run_agent_suite(
    entries: list[dict[str, Any]],
    agent_cmd: str | None,
    model: str | None,
    provider: str | None,
    allow_key_file: bool,
    workers: int = 1,
    credential_env: str = CREDENTIAL_ENV,
) -> dict[str, Any]:
    """Attempt the agent suite. Never fabricates a score.

    The harness has no network client. If `--agent-cmd` is given, each task is
    handed to that command as JSON on stdin; the command owns all provider
    traffic. This keeps "we measured the model" separable from "we measured our
    own plumbing".
    """
    validate_execution_options(workers, credential_env)
    result: dict[str, Any] = {
        "executed": False,
        "status": "NOT_RUN",
        "reason": "",
        "score": None,
        "score_kind": None,
        # The runner's own self-description. `is_model_measurement` is the flag
        # that stops a local suite being quoted as a model number downstream,
        # so it has to survive the harness boundary -- see the capture below.
        "is_model_measurement": None,
        "provider_calls_made": 0,
        "provider_invocations": 0,
        "tasks_loaded": 0,
        "coverage": None,
        "model": model,
        "provider": provider,
        "workers": workers,
        "credential_env": credential_env,
        "per_task": [],
        "binaries": [],
        # The runner's declared run conditions, lifted from the first verdict's
        # optional `manifest` object. None means "the runner declared nothing",
        # which the manifest records as an explicit UNKNOWN rather than as a
        # null the reader has to interpret.
        "manifest_overrides": None,
        "notes": [],
    }

    # Surface a stale credential name even when no agent command is configured;
    # a `KIRA_API_KEY` left in the environment is a trap for the next run and
    # should not stay invisible until the day it is actually used.
    for name in RETIRED_CREDENTIAL_ENVS:
        if os.environ.get(name):
            result["notes"].append(
                f"WARNING: {name} is set but is NOT the working variable; it has measured 401."
            )

    if not agent_cmd:
        agent_argv: list[str] = []
        result["reason"] = (
            "no --agent-cmd supplied; this harness makes no provider call by design"
        )
        return result

    agent_argv = split_agent_cmd(agent_cmd)

    credential, notes = resolve_credential(allow_key_file, credential_env)
    result["notes"].extend(notes)
    if credential is None:
        result["reason"] = (
            f"credential {credential_env} is not set and no key file was used; "
            f"the provider suite was not reached. This is NOT a score of zero."
        )
        return result

    result["status"] = "RAN"
    passed = 0
    errors = 0
    def invoke(entry):
        payload = agent_payload(entry, model, provider)
        # Checked BEFORE the spawn, and the refusal is an exception rather than
        # a skip: the runner is never started, and the entry is booked as an
        # ERROR so the run ends as "nothing usable was measured" instead of
        # quietly measuring one task fewer than it published.
        leaks = payload_leaks(payload, entry)
        if leaks:
            return PayloadLeak(f"{entry['task_id']}: {leaks[0]}")
        try:
            return subprocess.run(
                agent_argv,
                input=json.dumps(payload),
                capture_output=True,
                text=True,
                encoding="utf-8",
                timeout=600,
            )
        except (OSError, subprocess.SubprocessError) as exc:
            return exc

    # Workers own only subprocess execution. Aggregate in population order on
    # this thread so scheduling cannot change identity or result ordering.
    with ThreadPoolExecutor(max_workers=workers) as executor:
        invocations = list(executor.map(invoke, entries))
    for entry, proc in zip(entries, invocations):
        # Counts task arms ENTERED, not processes spawned: a payload refused
        # above never reaches `subprocess.run`, and if it did not count here the
        # verdict logic below would read a leaked-payload refusal as ORACLE_ONLY
        # and exit 0. A refusal that is invisible is worse than one that is red.
        result["provider_invocations"] += 1
        if isinstance(proc, Exception):
            errors += 1
            result["per_task"].append(
                {"task_id": entry["task_id"], "outcome": "ERROR", "detail": str(proc)}
            )
            continue

        if proc.returncode != 0:
            errors += 1
            diagnostics = None
            for line in proc.stderr.splitlines():
                if line.startswith("WIND_BENCH_DIAGNOSTICS="):
                    try:
                        diagnostics = json.loads(line.split("=", 1)[1])
                    except json.JSONDecodeError:
                        pass
            result["per_task"].append(
                {
                    "task_id": entry["task_id"],
                    "outcome": "ERROR",
                    "detail": f"exit {proc.returncode}",
                    "stderr_tail": proc.stderr[-500:],
                    "diagnostics": diagnostics,
                }
            )
            continue

        try:
            verdict = json.loads(proc.stdout)
            if not isinstance(verdict, dict) or type(verdict.get("passed")) is not bool:
                raise ValueError("verdict must be an object with a boolean passed field")
        except (json.JSONDecodeError, ValueError) as exc:
            errors += 1
            result["per_task"].append(
                {"task_id": entry["task_id"], "outcome": "ERROR", "detail": f"unparseable verdict: {exc}"}
            )
            continue

        # Counted only once a verdict was actually parsed. An invocation that
        # died is not a measurement; counting it would turn "nothing was
        # measured" into a 0.0 that reads exactly like a real failure.
        result["provider_calls_made"] += 1

        # Carry the runner's own description of what it measured. Without this
        # the label dies here: a runner that emits `score_kind` /
        # `is_model_measurement` would still be read as a generic pass rate,
        # and `agent.score` would be indistinguishable from a model score.
        # Only the FIRST verdict is sampled -- the runner is one command for the
        # whole suite, so a later task disagreeing is itself worth surfacing.
        if verdict.get("score_kind"):
            if result["score_kind"] is None:
                result["score_kind"] = verdict["score_kind"]
            elif result["score_kind"] != verdict["score_kind"]:
                result["notes"].append(
                    f"runner reported score_kind {result['score_kind']!r} for earlier tasks "
                    f"but {verdict['score_kind']!r} for {entry['task_id']}"
                )
        if verdict.get("is_model_measurement") is not None:
            result["is_model_measurement"] = bool(verdict["is_model_measurement"])
        # The runner's own declaration of the knobs it ran under (max tokens,
        # request timeout, retry allowance, its network/filesystem/tool policy).
        # Those live as module constants inside a separate process, so the harness
        # CANNOT read them and must not guess them: writing DEFAULT_MAX_TOKENS
        # here from the harness side would be a fabrication, because the harness
        # does not know which runner --agent-cmd names. Absent key -> None, and the
        # manifest emits an explicit UNKNOWN with its impact instead.
        if verdict.get("manifest") and result["manifest_overrides"] is None:
            result["manifest_overrides"] = verdict["manifest"]
        # Which files the runner executed. The harness hashes only itself, so a
        # rebuild of the measured binaries changes no hash it records -- without
        # this, two runs of different builds are indistinguishable downstream.
        # Deduped by (exe, size, mtime_ns): 33 invocations each naming the
        # targets in their own slice would otherwise repeat one entry 33 times.
        for binary in verdict.get("binaries") or []:
            recorded = {
                "target": binary.get("target"),
                "exe": binary.get("exe"),
                "size": binary.get("size"),
                "mtime_ns": binary.get("mtime_ns"),
            }
            if recorded not in result["binaries"]:
                result["binaries"].append(recorded)

        ok = bool(verdict.get("passed"))
        passed += int(ok)
        recorded = {"task_id": entry["task_id"], "outcome": "PASS" if ok else "FAIL", "passed": ok}
        for key in ("answer", "reason", "diagnostics", "artifact", "artifact_changed", "oracle", "candidate_evidence"):
            if key in verdict:
                recorded[key] = verdict[key]
        # Preserve per-task facts rather than treating usable verdicts as requests.
        if isinstance(verdict.get("metrics"), dict):
            recorded["metrics"] = verdict["metrics"]
        recorded["is_model_measurement"] = verdict.get("is_model_measurement")
        recorded["score_kind"] = verdict.get("score_kind")
        # How the TURN ended, when the runner says. A FAIL whose turn ran to
        # completion and a FAIL whose turn gave up are different facts about the
        # model, and flattening both to "FAIL" is how a number starts describing
        # something the run never measured. Optional: a runner that does not
        # report it (agent_runner.py) simply has no key here, which is honest
        # rather than a gap in the harness.
        if verdict.get("turn_outcome"):
            recorded["turn_outcome"] = verdict["turn_outcome"]
            recorded["turn_failed_reason"] = verdict.get("turn_failed_reason")
        result["per_task"].append(recorded)

    population_size = len(entries)
    result["tasks_loaded"] = population_size
    result["coverage"] = (
        round(result["provider_calls_made"] / population_size, 6) if population_size else None
    )

    # The anti-fraud guard, in code: a suite whose verdicts do not account for
    # the whole population has no score. This is the check the roadmap names as
    # "0 that is real vs 0 that is empty -- look at model_requests before
    # extracting any number".
    #
    # The guard used to ask only "were there zero verdicts?". That misses the
    # case that actually bites. An invocation that exits non-zero, or whose
    # stdout will not parse, is recorded as an ERROR and is NOT a measurement
    # (see the increment at :1261 -- it happens only after json.loads
    # succeeds). So a suite where 32 of 33 invocations died and the one
    # survivor answered `passed: false` reported `score = 0/1 = 0.0` with a
    # clean selfcheck: the same glyph as 32 of 33 failing because the model is
    # wrong, over a sample of one. A rate over the survivors is
    # survivorship-biased, and the bias grows as coverage falls, so the only
    # honest denominator for "how did the agent do on this task set" is the
    # task set.
    #
    # Zero coverage gets its own message because it is the case the roadmap
    # named, and because it is the one where the absence is total.
    if result["provider_calls_made"] == 0:
        result["status"] = "NOT_RUN"
        result["executed"] = False
        result["score"] = None
        result["reason"] = (
            f"the agent command was invoked {result['provider_invocations']} time(s) but "
            f"produced 0 usable verdicts; no score is emitted because nothing was measured"
        )
        return result

    if result["provider_calls_made"] < population_size:
        result["status"] = "ERRORED"
        result["executed"] = True
        result["score"] = None
        result["score_kind"] = None
        result["tasks_passed"] = passed
        result["tasks_total"] = result["provider_calls_made"]
        result["task_errors"] = errors
        result["reason"] = (
            f"only {result['provider_calls_made']} of {population_size} task(s) produced a "
            f"usable verdict ({errors} errored); no score is emitted because a rate over "
            f"the survivors is not a rate over the task set"
        )
        return result

    result["executed"] = True
    total = result["provider_calls_made"]
    # Only a fallback. A runner that described itself keeps its own name -- a
    # local deterministic suite must not be relabelled "pass_rate", which reads
    # as though the same unit were comparable with a model's.
    if result["score_kind"] is None:
        result["score_kind"] = "pass_rate"
    result["score"] = round(passed / total, 6) if total else None
    result["tasks_passed"] = passed
    result["tasks_total"] = total
    result["task_errors"] = errors
    if errors:
        result["status"] = "ERRORED"
        result["reason"] = (
            f"{errors} of {result['provider_invocations']} task invocation(s) errored; "
            f"the score covers the {total} completed call(s) only"
        )
    return result


# --------------------------------------------------------------------------
# reporting
# --------------------------------------------------------------------------


def selfcheck(report: dict[str, Any]) -> list[str]:
    """Refuse to call a run successful unless its own evidence is present.

    This is the structural answer to the harness that "completes" having done
    nothing: the success condition is stated as data, not implied by control
    flow.

    Scope note: this checks *evidence integrity*, not whether the oracle gate
    passed. A coherence failure is the oracle verdict's business and is reported
    under ORACLE_REGRESSION, which is strictly more informative than folding it
    in here as a generic self-check failure.
    """
    problems: list[str] = []
    population = report.get("population") or {}
    oracle = report.get("oracle") or {}

    if not population.get("tasks_loaded"):
        problems.append("population.tasks_loaded is 0: nothing was loaded")
    if not population.get("task_set_digest"):
        problems.append("population.task_set_digest is empty")
    # Which family this run measured, asserted from BOTH sides. The run-level
    # refusal (validate_task_family) happens before anything is measured, so
    # nothing downstream of it can go wrong here -- which is exactly why this
    # check exists: a refactor that dropped the binding would otherwise leave a
    # coherent-looking report over the wrong corpus with nothing to notice.
    family = population.get("task_family")
    if family not in TASK_FAMILIES:
        problems.append(
            f"population.task_family is {family!r}, not one of {list(TASK_FAMILIES)}: a run "
            f"that does not name its corpus cannot be compared against another run"
        )
    else:
        wanted_kind = CODING_TASK_KIND if family == TASK_FAMILY_CODING_REPAIR else None
        if population.get("task_kind") != wanted_kind:
            problems.append(
                f"population.task_family is {family!r} but the fixtures declared "
                f"kind={population.get('task_kind')!r} (expected {wanted_kind!r}): the run "
                f"measured a population that does not belong to its own family"
            )
    if oracle.get("task_family") is not None and oracle.get("task_family") != family:
        problems.append(
            f"oracle.task_family ({oracle.get('task_family')!r}) disagrees with "
            f"population.task_family ({family!r})"
        )
    if not oracle.get("executed"):
        problems.append("oracle.executed is false: the oracle self-test never ran")
    if oracle.get("gate_checks", {}).get("total", 0) == 0:
        problems.append("oracle executed zero gate checks: a check population of 0 proves nothing")
    if not report.get("run", {}).get("started_at"):
        problems.append("run.started_at is missing: no timestamp")
    if not report.get("run", {}).get("harness", {}).get("sha256"):
        problems.append("run.harness.sha256 is missing: the result is not attributable")

    agent = report.get("agent") or {}
    if agent.get("status") == "NOT_RUN" and agent.get("score") is not None:
        problems.append(
            "agent.status is NOT_RUN but agent.score is set: a non-run cannot carry a score"
        )
    if agent.get("executed") and agent.get("provider_calls_made", 0) == 0:
        problems.append("agent.executed is true with 0 provider calls: 0-empty scored as 0-real")
    # The score's denominator must be the population that was supposed to be
    # measured. `run_agent_suite` refuses to emit one over a partial
    # population; this asserts that from the other side, so a refactor that
    # drops that refusal cannot reintroduce a survivorship-biased rate quietly.
    if agent.get("score") is not None:
        loaded = agent.get("tasks_loaded") or population.get("tasks_loaded") or 0
        made = agent.get("provider_calls_made", 0)
        if loaded and made != loaded:
            problems.append(
                f"agent.score is set but only {made} of {loaded} task(s) produced a verdict: "
                f"a rate over the survivors is not a rate over the task set"
            )
    # A run that scored without saying WHAT it ran cannot be compared against a
    # later run, and nothing else here notices: `harness.sha256` hashes only
    # this file, so it is unchanged by a rebuild of the measured binaries, and
    # the score stays 1.0 either way. Two runs on different builds are then
    # indistinguishable while looking identical. Measured, not hypothesised --
    # a runner omitting the key produced `status=RAN, score=1.0, binaries=[]`
    # and zero selfcheck complaints before this check existed.
    #
    # This is deliberately scoped to the RUNNER path (`adapters_runner.py`
    # reports which `.exe` files it executed). A model-driven agent calls a
    # provider and has no binaries to name, so an absent list there is correct,
    # not missing -- gate it on the runner's own self-description rather than
    # on `executed`, which the oracle-only path also sets.
    if agent.get("score_kind") == "local_deterministic_pass_rate" and not agent.get("binaries"):
        problems.append(
            "agent.score_kind is local_deterministic_pass_rate but agent.binaries is empty: "
            "a runner that reports a pass rate without naming the files it executed "
            "cannot be compared against any other run"
        )
    # `--no-arm` is legitimate for a pure oracle self-test, which measured
    # nothing an arm could distinguish. It is NOT legitimate for a run that
    # produced an agent score: that number was measured under some condition
    # (a model, a prompt, a runner), and an unnamed condition cannot be told
    # apart from another run's in any later artifact.
    if report.get("arm") is None and agent.get("status") not in (None, "NOT_RUN"):
        problems.append(
            f"arm is null but agent.status is {agent.get('status')!r}: a run that measured "
            f"an agent must name the arm it measured under. Use --arm <label>, or "
            f"--no-arm only if nothing was actually measured."
        )
    # Same shape as the arm rule, and the same reason. A run that measured an
    # agent is being kept for a parity comparison, and modes A/B/C answer
    # DIFFERENT questions (docs/roadmap/WIND_AGENT_V2.md:409-413). An unscored
    # oracle self-test belongs to no mode, so the rule is keyed on
    # agent.status exactly as the arm rule is -- that is what keeps a pure
    # oracle-only invocation legal rather than forcing a meaningless --mode.
    scored = agent.get("status") not in (None, "NOT_RUN")
    if scored and not report.get("mode"):
        problems.append(
            f"agent.status is {agent.get('status')!r} but no --mode was declared: a run that "
            f"measured an agent must say which parity comparison it serves (A harness, "
            f"B product, C cost-normalized). The three modes answer different questions and "
            f"must never be pooled into one parity claim."
        )
    # Mode C is cost-normalized, so an unpinned budget is not a small gap: the
    # whole claim is "solved per dollar", which is uncomputable without a
    # denominator the owner fixed BEFORE seeing the score. The flags therefore
    # default to None rather than to a number, and an unpinned mode C run is
    # refused rather than compared against another unpinned one.
    if scored and report.get("mode") == "C" and report.get("budget_per_task_usd") is None:
        problems.append(
            "mode C requires --budget-per-task-usd: a cost-normalized comparison whose "
            "per-task budget was not pinned cannot be differenced against anything, and "
            "pinning it after the score is known defeats the purpose of the mode"
        )
    # A split is only a split if the run says which one, and only a pin if it
    # says WHEN it was taken. Without these, "measured 27/33" is compatible with
    # every possible assignment -- including one picked after the score was
    # known, which is the only definition of a holdout that is worth nothing.
    splits = population.get("splits") or {}
    by_split = splits.get("by_split") or {}
    if not by_split:
        problems.append(
            "population.splits.by_split is empty: this run does not say which split each "
            "task was measured under, so its score cannot be read as a holdout number"
        )
    else:
        for name, block in sorted(by_split.items()):
            if name not in TASK_SPLITS:
                problems.append(
                    f"population.splits.by_split names {name!r}, which is not in the "
                    f"Rust-owned vocabulary {list(TASK_SPLITS)}"
                )
            elif not (block.get("task_ids") and block.get("digest")):
                problems.append(
                    f"population.splits.by_split[{name!r}] carries no task_ids or digest: "
                    "a split with no identity cannot be pinned"
                )
    if not splits.get("pinned_at"):
        problems.append("population.splits.pinned_at is missing: the split pin has no timestamp")
    if splits.get("pin_drift"):
        problems.append(
            f"population.splits.pin_drift is non-empty ({len(splits['pin_drift'])}): "
            "the fixtures moved between load and pin"
        )
    return problems


def compare(current: dict[str, Any], baseline: dict[str, Any]) -> dict[str, Any]:
    """Compare two runs, refusing to call a sub-check delta a change."""
    cur_tasks = current["population"]["tasks_loaded"]
    base_tasks = baseline["population"]["tasks_loaded"]

    if cur_tasks != base_tasks:
        return {
            "comparable": False,
            "reason": (
                f"population differs ({base_tasks} -> {cur_tasks} tasks); a rate delta "
                f"between different populations is not a result"
            ),
        }

    # Equal COUNT is not the same task SET. Editing one task.toml's prompt --
    # or swapping an oracle for a weaker one -- leaves the count identical, so
    # the check above passes and the delta below is then computed across two
    # different questions. The digest exists precisely to catch that; it was
    # written on every run and never read, which is why the roadmap lists this
    # rule as only half implemented.
    cur_digest = dig(current, "population", "task_set_digest", default="")
    base_digest = dig(baseline, "population", "task_set_digest", default="")
    if cur_digest != base_digest:
        return {
            "comparable": False,
            "reason": (
                f"task set differs while its size ({cur_tasks}) matches "
                f"({base_digest or 'absent'} -> {cur_digest or 'absent'}); two runs that ask "
                f"different questions cannot be differenced, whatever their scores"
            ),
        }

    cur_rate = current["oracle"]["rate"]
    base_rate = baseline["oracle"]["rate"]
    delta = round(cur_rate - base_rate, 6)
    # Resolution limit, in the unit the metric is actually measured in.
    # `oracle.rate` is passed_checks / total_checks over the GATE check
    # population, so the smallest difference the sample can express is one
    # CHECK flipping -- not one task. (Scoring this floor against the task count
    # silently inflated it by the checks-per-task ratio and swallowed real
    # oracle regressions: at 42 checks, 1/6 as a floor hides a delta of 0.0238,
    # which is one gate check failing.)
    cur_checks = dig(current, "oracle", "gate_checks", "total", default=0)
    noise_floor = round(1.0 / cur_checks, 6) if cur_checks else None

    # Strict `<`, not `<=`: a delta of exactly one check is the smallest REAL,
    # expressible change -- it is what an oracle regression looks like -- so it
    # must not be absorbed by the floor that defines it. Only a delta below the
    # resolution limit is noise.
    if noise_floor is not None and abs(delta) < noise_floor:
        verdict = "WITHIN_NOISE"
    elif delta > 0:
        verdict = "IMPROVED"
    elif delta < 0:
        verdict = "REGRESSED"
    else:  # pragma: no cover - unreachable while delta != 0
        verdict = "UNCHANGED"

    # `agent.score` is a different metric in a different unit: a rate over
    # TASKS, so its resolution limit is one task, not one gate check. Without
    # this the rule "n=10 is noise" had no mechanical expression anywhere --
    # `noise_floor` above is computed from `oracle.gate_checks.total` and
    # silently never applied to an agent number. 1/10 -> 2/10 is a delta of
    # exactly 0.1 over a floor of exactly 0.1: one task out of ten, which the
    # roadmap forbids reading as an improvement. It gets its own floor, in its
    # own unit, instead of borrowing the oracle's.
    #
    # `None` is carried through rather than coerced to 0.0: an absent
    # measurement is not a score of zero, and a comparison that printed 0.0
    # for a run that never called a provider would be the same survivorship
    # bug the harness already refuses elsewhere.
    cur_agent = current.get("agent") or {}
    base_agent = baseline.get("agent") or {}
    cur_score = cur_agent.get("score")
    base_score = base_agent.get("score")
    agent_cmp: dict[str, Any] = {
        "metric": "agent.score",
        "baseline": {
            "score": base_score,
            "tasks_total": base_agent.get("tasks_total"),
            "score_kind": base_agent.get("score_kind"),
        },
        "current": {
            "score": cur_score,
            "tasks_total": cur_agent.get("tasks_total"),
            "score_kind": cur_agent.get("score_kind"),
        },
    }
    if isinstance(cur_score, (int, float)) and isinstance(base_score, (int, float)):
        agent_delta = round(float(cur_score) - float(base_score), 6)
        agent_total = cur_agent.get("tasks_total") or base_agent.get("tasks_total") or cur_tasks
        agent_floor = round(1.0 / agent_total, 6) if agent_total else None
        agent_cmp["delta"] = agent_delta
        agent_cmp["noise_floor"] = agent_floor

        # Strictness follows the nature of the number, NOT the metric above.
        # `oracle.rate` is deterministic -- the same commit and fixtures give
        # the same answer twice -- so one flipped CHECK is a real difference and
        # must not be swallowed by the floor that defines it (`<`).
        #
        # An agent score usually is NOT deterministic. A model asked the same
        # task twice can answer differently, so one flipped TASK out of N is
        # indistinguishable from sampling. Judged with `<`, 1/10 -> 2/10 lands
        # exactly on the floor (delta 0.1, floor 0.1) and reports IMPROVED --
        # which is precisely the reading the roadmap forbids: "n=10 is noise,
        # do not treat 1/10 vs 2/10 as a comparison". It needs `<=` so a
        # one-task delta is noise, and a real change must clear the floor by at
        # least a whole task on top of it.
        #
        # The exception is a score that declares itself deterministic
        # (`local_deterministic_pass_rate`: prebuilt binaries, no sampling).
        # There the oracle reasoning does apply, and claiming a deterministic
        # one-task regression is noise would hide a real break. The runner
        # supplies `score_kind` precisely so this number can be read rather
        # than guessed. An unknown kind is treated as stochastic -- the
        # conservative direction, since it can only withhold a claim, never
        # invent one.
        cur_kind = cur_agent.get("score_kind") or base_agent.get("score_kind")
        deterministic = cur_kind == "local_deterministic_pass_rate"
        agent_cmp["deterministic"] = deterministic
        within = (
            abs(agent_delta) < agent_floor
            if deterministic
            else abs(agent_delta) <= agent_floor
        )
        if agent_floor is not None and within:
            agent_verdict = "WITHIN_NOISE"
        elif agent_delta > 0:
            agent_verdict = "IMPROVED"
        elif agent_delta < 0:
            agent_verdict = "REGRESSED"
        else:
            agent_verdict = "UNCHANGED"
        agent_cmp["verdict"] = agent_verdict
    else:
        # At least one side never produced a score. Say which, and refuse to
        # report a delta rather than inventing one from a None.
        agent_cmp["delta"] = None
        agent_cmp["noise_floor"] = None
        agent_cmp["verdict"] = "NOT_COMPARABLE"
        agent_cmp["reason"] = (
            "agent.score is absent on "
            + ("both" if cur_score is None and base_score is None else "one")
            + " side; an absent measurement is not 0.0 and yields no delta"
        )

    return {
        "comparable": True,
        "metric": "oracle.coherence_rate",
        "baseline": {
            "tasks": base_tasks,
            "checks": dig(baseline, "oracle", "gate_checks", "total", default=0),
            "rate": base_rate,
            "run_id": baseline["run"]["run_id"],
            "task_set_digest": base_digest,
        },
        "current": {
            "tasks": cur_tasks,
            "checks": cur_checks,
            "rate": cur_rate,
            "run_id": current["run"]["run_id"],
            "task_set_digest": cur_digest,
        },
        "delta": delta,
        "noise_floor": noise_floor,
        "verdict": verdict,
        "agent": agent_cmp,
    }


def _model_verdict(agent: dict[str, Any]) -> str:
    """Say in words whether `agent.score` is a model number.

    The flag comes from the runner, not from here: only the runner knows what it
    measured. When the runner sent nothing, say so rather than guessing -- a
    silent default of "yes" is exactly how a local suite gets quoted as a model
    score.
    """
    if agent.get("score") is None:
        return "no score to misread"
    flag = agent.get("is_model_measurement")
    if flag is None:
        return "UNKNOWN -- the runner did not say, so do not quote this as a model score"
    kind = agent.get("score_kind") or "unlabelled"
    return (
        f"yes ({kind})"
        if flag
        else f"NO -- {kind}; this is not a model score"
    )


def render(report: dict[str, Any], baseline_path: Path | None) -> str:
    run = report["run"]
    oracle = report["oracle"]
    agent = report["agent"]
    lines = [
        "",
        "=== WindAgent benchmark harness ===",
        f"run_id        : {run['run_id']}",
        f"started_at    : {run['started_at']}  (UTC)",
        f"finished_at   : {run['finished_at']}  (UTC)",
        f"duration_ms   : {run['duration_ms']}",
        f"harness       : {HARNESS_NAME} {HARNESS_VERSION}  sha256={run['harness']['sha256'][:23]}...",
        f"git           : commit={run['git']['commit']} dirty={run['git']['dirty']}",
        f"host          : {run['host']['platform']} / python {run['host']['python']}",
        "",
        "--- STAGE 1 LOAD -------------------------------------------------",
        f"task_family      : {report['population'].get('task_family')}"
        f"  (fixtures declare kind={report['population'].get('task_kind')!r})",
        f"tasks_loaded      : {report['population']['tasks_loaded']}",
        f"task_ids          : {', '.join(report['population']['task_ids'])}",
        f"task_set_digest   : {report['population']['task_set_digest']}",
        "",
        "--- SPLIT PIN (P1.2) ----------------------------------------------",
        f"pinned_at         : {(report['population'].get('splits') or {}).get('pinned_at')}",
        f"vocabulary owner  : {RUST_SPLIT_OWNER}",
    ]
    for split_name, block in ((report["population"].get("splits") or {}).get("by_split") or {}).items():
        lines.append(
            f"split {split_name:<12}: {block['tasks']} task(s)  "
            f"digest={block['digest'][:23]}...  ids={','.join(block['task_ids'])}"
        )
    # The drift record is printed, not gated -- see declared_split_drift().
    drift = ((report["population"].get("splits") or {}).get("declared_count_drift")) or []
    lines.append(f"declared drift    : {len(drift)} entr(ies) RECORDED, not gated")
    for item in drift:
        lines.append(f"  ! declared drift: {item.get('detail', item)}")
    lines += [
        "",
        "--- STAGE 2 ORACLE SELF-TEST (model-free) -------------------------",
        f"gate checks       : {oracle['gate_checks']['passed']}/{oracle['gate_checks']['total']} passed"
        f"  (failed {oracle['gate_checks']['failed']})",
        f"advisory checks   : {oracle['advisory_checks']['passed']}/{oracle['advisory_checks']['total']} passed"
        f"  (failed {oracle['advisory_checks']['failed']})",
        f"coherence rate    : {oracle['rate']}",
        f"tasks coherent    : {oracle['tasks_passed']}/{oracle['tasks_total']}",
        f"oracle contract   : {oracle.get('task_family')} "
        f"{oracle.get('family_version') or '(unversioned)'}",
        "",
        "--- STAGE 3 AGENT SUITE ------------------------------------------",
        f"status            : {agent['status']}",
        f"provider calls    : {agent['provider_calls_made']} completed"
        f" / {agent.get('provider_invocations', 0)} invoked",
        f"coverage          : {agent.get('coverage') if agent.get('coverage') is not None else '(none)'}"
        f" of {agent.get('tasks_loaded', 0)} task(s)",
        f"score             : {agent['score'] if agent['score'] is not None else '(none -- NOT a zero)'}",
        f"score_kind        : {agent.get('score_kind') or '(unlabelled by the runner)'}",
        f"is a model?       : {_model_verdict(agent)}",
        f"reason            : {agent['reason'] or '(suite completed)'}",
    ]
    for note in agent.get("notes") or []:
        lines.append(f"note              : {note}")

    lines += ["", "--- VERDICT ----------------------------------------------------"]
    lines.append(f"{report['verdict']['code']}: {report['verdict']['message']}")
    for problem in report["selfcheck_problems"]:
        lines.append(f"  ! {problem}")

    if baseline_path is not None and report.get("comparison"):
        cmp = report["comparison"]
        lines += ["", "--- COMPARISON ------------------------------------------------"]
        if cmp.get("comparable"):
            # An empty check population yields no resolution limit; formatting
            # None with `:.4f` would raise and cost the whole report.
            floor = cmp["noise_floor"]
            floor_text = f"+/-{floor:.4f} = one gate check" if floor is not None else "undefined (0 checks)"
            lines += [
                f"metric            : {cmp['metric']}",
                f"baseline          : {cmp['baseline']['rate']} "
                f"({cmp['baseline']['checks']} gate checks / {cmp['baseline']['tasks']} tasks)",
                f"current           : {cmp['current']['rate']} "
                f"({cmp['current']['checks']} gate checks / {cmp['current']['tasks']} tasks)",
                f"delta             : {cmp['delta']:+.4f}  (noise floor {floor_text})",
                f"verdict           : {cmp['verdict']}",
            ]
        else:
            lines.append(f"NOT COMPARABLE: {cmp['reason']}")
    return "\n".join(lines)


# --------------------------------------------------------------------------
# main
# --------------------------------------------------------------------------


def main(argv: list[str] | None = None) -> int:
    # Windows consoles default to a code page that cannot encode every glyph the
    # fixtures carry; a harness that dies on a print is a harness that reports
    # nothing. (Learned from a harbor run that crashed on UnicodeEncodeError.)
    for stream in (sys.stdout, sys.stderr):
        try:
            stream.reconfigure(encoding="utf-8", errors="replace")
        except (AttributeError, OSError):
            pass

    here = Path(__file__).resolve().parent
    parser = argparse.ArgumentParser(description="WindAgent benchmark harness")
    parser.add_argument("--repo-root", type=Path, default=None)
    parser.add_argument("--tasks-dir", type=Path, default=None)
    parser.add_argument("--out", type=Path, default=None, help="write the baseline JSON here")
    parser.add_argument("--compare", type=Path, default=None, help="baseline JSON to compare against")
    parser.add_argument("--agent-cmd", default=None, help="external command that runs one task")
    parser.add_argument("--model", default=None)
    parser.add_argument("--provider", default=None)
    parser.add_argument("--workers", type=int, default=1, help="bounded task workers (1..8); repeats stay sequential")
    parser.add_argument("--credential-env", default=CREDENTIAL_ENV, help="credential environment variable name, never its value")
    parser.add_argument("--allow-key-file", action="store_true", help="permit the retired key-file fallback")
    parser.add_argument(
        "--arm",
        default=None,
        help=(
            "label this run's experimental arm (e.g. 'manual', 'auto', 'r1', 'c1'). "
            "Required unless --no-arm: two runs that differ in arm are measured "
            "against different conditions and must never be pooled into one number."
        ),
    )
    parser.add_argument(
        "--no-arm",
        action="store_true",
        help=(
            "declare this run as having no arm, because it is a pure oracle self-test "
            "and therefore measured nothing an arm could distinguish. This is an "
            "explicit statement, not a default."
        ),
    )
    # Parity mode. Independent of --arm: the arm names WHICH experimental
    # condition, the mode names WHICH comparison the run exists to serve. A run
    # may be both (arm "r1", mode "B") and an oracle-only run is neither.
    # Mandatory exactly when an agent was actually measured -- see the
    # selfcheck rule below -- so a pure oracle self-test stays legal.
    parser.add_argument("--behavioral-oracle", action="store_true",
                        help="execute host Rust source-QA probes before any agent call")
    parser.add_argument(
        "--task-family",
        choices=sorted(TASK_FAMILIES),
        default=DEFAULT_TASK_FAMILY,
        help=(
            "which corpus and host oracle contract this run is about. "
            f"{TASK_FAMILY_SOURCE_QA!r} (default) is the unchanged historical path: "
            "evaluation/tasks, the source_qa admission dispositions, and "
            f"{SOURCE_QA_ENV}=1 for child runners. {TASK_FAMILY_CODING_REPAIR!r} "
            "measures fixtures that declare kind='coding-repair' and grades them with "
            "coding_repair.py, handing the adapter the task folder through "
            f"{CODING_TASKS_DIR_ENV}. The flag is fail-closed against the corpus: a "
            "population that does not belong to the family is refused, never graded "
            "by the other family's contract."
        ),
    )
    parser.add_argument(
        "--mode",
        choices=sorted(_manifest.MODES),
        default=None,
        help=(
            "which parity comparison this run serves (A harness, B product, "
            "C cost-normalized). Required when an agent was measured: a scored "
            "run that does not say which comparison it belongs to cannot be "
            "pooled with another run without the pooler knowing why both exist."
        ),
    )
    # Mode C's budget. Default None, deliberately NOT a number: the roadmap calls
    # $0.05/task and $0.10/task "candidate thresholds" that the owner pins BEFORE
    # the run (docs/roadmap/WIND_AGENT_V2.md:413). A numeric default would make it
    # possible to pick the threshold after seeing the score, which is the one
    # thing a cost-normalized comparison must not allow.
    parser.add_argument(
        "--budget-per-task-usd",
        type=float,
        default=None,
        help="mode C only: the per-task cost ceiling this run was pinned to. Omitted -> UNKNOWN, and an unpinned mode C run is not comparable.",
    )
    parser.add_argument(
        "--wall-time-cap-s",
        type=float,
        default=None,
        help="mode C only: the fixed wall-time cap for the whole run. Omitted -> UNKNOWN.",
    )
    # --parity-against is NOT --compare. --compare asks "did the oracle regress
    # against a pinned baseline" (one run vs one baseline, reports a delta);
    # this asks "may these two runs be differenced at all" (comparability). They
    # answer different questions and RUNNER.md:658-660 explicitly forbids widening
    # --compare with agreement-guard checks, because that would cost --compare
    # its regression-detection role.
    parser.add_argument(
        "--parity-against",
        type=Path,
        default=None,
        help="baseline JSON whose pinned run manifest this run is checked for comparability against. Writes report['parity']; does not compute a delta.",
    )
    args = parser.parse_args(argv)
    try:
        validate_execution_options(args.workers, args.credential_env)
    except ValueError as exc:
        print(f"LOAD FAILED: {exc}", file=sys.stderr)
        return EXIT_LOAD_FAILED

    # An unnamed run is the exact condition the anti-fraud rule exists to stop:
    # with no arm, two runs are indistinguishable in the artifact, so a later
    # aggregation cannot tell an A/B pair from two replicates of one condition
    # and pools them silently. Forcing the author to type "no arm" makes that
    # a claim they have to defend, rather than an absence nobody notices.
    if (args.arm is None) == (not args.no_arm):
        print(
            "exactly one of --arm <label> or --no-arm is required: a run must either "
            "name its experimental arm or declare that it has none",
            file=sys.stderr,
        )
        return EXIT_LOAD_FAILED

    started_at = utc_now()
    started = _dt.datetime.now(_dt.timezone.utc)

    family = args.task_family
    # The family's oracle contract is resolved BEFORE anything is loaded, so a
    # coding run asked for on a tree that has no contract yet is refused at the
    # door instead of after 30 fixtures have been read and hashed. The loader
    # import itself is lazy (load_coding_repair), which is what keeps this from
    # being an unconditional dependency of the source-QA suite.
    coding_module = None
    if family == TASK_FAMILY_CODING_REPAIR:
        coding_module, why = load_coding_repair()
        if coding_module is None:
            print(
                f"LOAD FAILED: --task-family {family} needs "
                f"{here / 'coding_repair.py'}, which is not usable ({why}). The family "
                f"refuses to run against a contract it does not have.",
                file=sys.stderr,
            )
            return EXIT_LOAD_FAILED

    try:
        repo_root = args.repo_root.resolve() if args.repo_root else find_repo_root(here)
    except FileNotFoundError as exc:
        print(f"LOAD FAILED: {exc}", file=sys.stderr)
        return EXIT_LOAD_FAILED

    # Default corpus per family, and only when --tasks-dir is absent: an
    # explicit --tasks-dir is the caller's decision and is never second-guessed.
    # The source-qa default is the historical one, byte-for-byte.
    if args.tasks_dir:
        tasks_dir = args.tasks_dir.resolve()
    else:
        tasks_dir = repo_root / "evaluation" / (
            CODING_TASKS_DIRNAME if family == TASK_FAMILY_CODING_REPAIR
            else SOURCE_QA_TASKS_DIRNAME
        )

    # Exactly one family's contract selector may reach a child runner, and it is
    # decided here rather than at the behavioural stage: a coding adapter needs
    # its task folder whether or not a behavioural oracle ran, and must not
    # inherit a stale read-only source-QA setting from the operator's shell.
    output_for_artifacts = args.out.resolve() if args.out else here / "baseline.json"
    set_family_environment(family, tasks_dir,
        output_for_artifacts.parent / "coding-artifacts" / output_for_artifacts.stem)

    # The crate index is built BEFORE admission now, because admission consults
    # it. It used to be built after loading, which made the order a pure
    # convenience: nothing needed it yet. Now an empty index is what separates
    # "every fixture is broken" from "the index could not be built at all", and
    # only admission is allowed to make that distinction.
    crate_index = build_crate_index(repo_root)
    print(f"[bench] crate index: {len(crate_index)} crate(s) resolved")

    # --- stage 1b: admission ----------------------------------------------
    #
    # Partitioning happens before anything is loaded, because the point is that
    # an excluded task never reaches a loader. `load_tasks` would have returned
    # all of them; calling it first and filtering afterwards would leave every
    # one of them already read, already hashed, and one refactor away from
    # already counted.
    #
    # Which INVALID_TASK classifier runs is a property of (family, --behavioral-
    # oracle) and of nothing else; see admission_classifier. Printing it is
    # deliberate: a run that excluded two fixtures under a source-QA disposition
    # table must say so on stdout, because the JSON alone does not name the
    # classifier that made the decision.
    invalid_classifier = admission_classifier(family, args.behavioral_oracle)
    print(
        "[bench] admission classifier: "
        + ("source_qa.classify_invalid" if invalid_classifier
           else "admission.classify_invalid (structural only)")
    )
    candidates = admission.discover_task_dirs(tasks_dir)
    result = admission.admit(candidates, repo_root, crate_index,
                             invalid_classifier=invalid_classifier)
    if not result.harness_failures:
        result.assert_partition(len(candidates))

    print(f"[bench] discovered {result.discovered} candidate(s) in {tasks_dir}")
    if result.excluded:
        print(result.render_exclusions())

    # A harness failure is NOT an exclusion. It refuses the run, because
    # admission already ruled these fixtures valid and a loader that cannot read
    # a vouched-for fixture is the instrument breaking -- dropping them here
    # would reintroduce survivorship bias one layer down, with a nicer log.
    if result.harness_failures:
        print(result.render_exclusions(), file=sys.stderr)
        print(
            f"HARNESS_FAILURE: {len(result.harness_failures)} admitted fixture(s) could "
            f"not be loaded. The instrument is at fault, not the corpus, so this run "
            f"measures nothing and is refused.",
            file=sys.stderr,
        )
        return EXIT_HARNESS_FAILURE

    if not result.admitted:
        print(result.render_exclusions(), file=sys.stderr)
        print(
            f"NO_VALID_TASKS: every one of the {result.discovered} discovered fixture(s) "
            f"was excluded. There is no population to measure, and 0/0 is not a score.",
            file=sys.stderr,
        )
        return EXIT_NO_VALID_TASKS

    try:
        entries = result.admitted_entries(tasks_dir)
        # Split rules apply to the ADMITTED population, not to every discovered
        # one: an excluded fixture cannot empty a split it was already removed
        # from. This is the same reason admission runs first.
        validate_split_assignment(entries)
        # ...and so does the FAMILY. A corpus that is well formed and belongs to
        # the other family is not a load failure -- every document parsed -- but
        # it is equally unmeasurable here, because this run's oracle contract is
        # not the one those documents were written against.
        task_kind = validate_task_family(entries, family)
    except TaskFamilyMismatch as exc:
        print(result.render_exclusions(), file=sys.stderr)
        print(f"LOAD FAILED: {exc}", file=sys.stderr)
        return EXIT_LOAD_FAILED
    except LoadFailure as exc:
        result.add_harness_failure(admission.classify_harness(exc, tasks_dir))
        print(result.render_exclusions(), file=sys.stderr)
        print(f"LOAD FAILED: {exc}", file=sys.stderr)
        print("A run that loaded nothing is a failure, not a pass.", file=sys.stderr)
        return EXIT_HARNESS_FAILURE

    # A second partition check AFTER loading: admission may have learned of a
    # harness failure while reading, and the population must still add up. This
    # is the only assertion standing between a refactor and a rate whose
    # denominator is a subset nobody chose.
    result.assert_partition(len(candidates))
    result.freeze()

    # The wording "[bench] loaded N task(s)" is kept byte-for-byte because
    # check_harness_contract.py parses that exact string off stdout to prove the
    # agent started once per task. Rewording it to "admitted" did not make the
    # harness more honest; it made the count unreadable to the thing that reads
    # it, which reported "canary invoked 33x for 0 task(s)" -- a real run with a
    # measured number of 0. Admission gets its own line instead.
    print(f"[bench] loaded {len(entries)} task(s) from {tasks_dir}")
    print(f"[bench] admitted {len(entries)} of {result.discovered} discovered; "
          f"population digest {result.digest()}")

    # The family's own contract version, recorded in the report rather than
    # re-derived by a reader. source_qa's VERSION is a module constant, so this
    # costs nothing; the coding one is whatever `coding_repair.VERSION` says,
    # which is why a run_p15 preflight can refuse a dataset pinned against a
    # different contract.
    family_version = (
        source_qa.VERSION if family == TASK_FAMILY_SOURCE_QA
        else getattr(coding_module, "VERSION", None)
    )

    # --- stage 2: oracle self-test ---------------------------------------
    per_task: list[dict[str, Any]] = []
    merged = Checks()
    for entry in entries:
        checks = oracle_checks(entry, crate_index, repo_root)
        merged.records.extend(checks.records)
        gate = checks.tally(CHECK_GATE)
        advisory = checks.tally(CHECK_ADVISORY)
        per_task.append(
            {
                "task_id": entry["task_id"],
                "domain": entry["domain"],
                "split": entry["split"],
                "oracle_kind": entry["oracle"].get("oracle_kind"),
                "task_digest": entry["task_digest"],
                "oracle_digest": entry["oracle_digest"],
                "gate_passed": gate["passed"],
                "gate_total": gate["total"],
                "coherent": gate["failed"] == 0 and gate["total"] > 0,
                "advisory_failed": advisory["failed"],
                "checks": checks.records,
            }
        )
        status = "ok" if per_task[-1]["coherent"] else "INCOHERENT"
        print(
            f"[bench] oracle {entry['task_id']}: gate {gate['passed']}/{gate['total']} "
            f"advisory {advisory['passed']}/{advisory['total']} -> {status}"
        )

    gate_tally = merged.tally(CHECK_GATE)
    advisory_tally = merged.tally(CHECK_ADVISORY)
    oracle_rate = (
        round(gate_tally["passed"] / gate_tally["total"], 6) if gate_tally["total"] else 0.0
    )
    tasks_coherent = sum(1 for t in per_task if t["coherent"])

    oracle_block = {
        "executed": True,
        "requires_provider": False,
        "scope": (
            "document coherence between task.toml and its oracle.json; "
            "this does NOT execute the Rust and is not a behavioural pass rate"
        ),
        # WHICH contract graded this population, named in the artifact. Without
        # it two artifacts over different corpora are two numbers with the same
        # shape, and `task_set_digest` is the only thing that would tell a
        # reader they are not comparable.
        "task_family": family,
        "family_version": family_version,
        "gate_checks": gate_tally,
        "advisory_checks": advisory_tally,
        "rate": oracle_rate,
        "tasks_passed": tasks_coherent,
        "tasks_total": len(entries),
        "per_task": per_task,
    }
    behavioral_ok = True
    if args.behavioral_oracle:
        if oracle_rate == 1.0:
            output = args.out.resolve() if args.out else here / "baseline.json"
            if family == TASK_FAMILY_CODING_REPAIR:
                # The behavioural oracle is the family's own preflight, and it is
                # what a coding run is gated on. A raised exception is recorded
                # as a refusal rather than escaping: a preflight that died is not
                # a preflight that passed, and the agent suite must not start
                # either way.
                try:
                    block = coding_module.preflight(
                        entries, repo_root, output.parent / (output.stem + "-preflight")
                    )
                except Exception as exc:  # noqa: BLE001 - a broken oracle is a refusal
                    block = {
                        "executed": False,
                        "version": family_version,
                        "tasks_total": 0,
                        "tasks_passed": 0,
                        "per_task": [],
                        "reason": f"coding_repair.preflight raised {type(exc).__name__}: {exc}",
                    }
                oracle_block["behavioral"] = block
                behavioral_ok = coding_preflight_authorises(block, len(entries))
            else:
                oracle_block["behavioral"] = source_qa.run(entries, repo_root, crate_index,
                                                           output.parent / (output.stem + "-probes"))
                behavioral_ok = oracle_block["behavioral"]["tasks_passed"] == len(entries)
        else:
            oracle_block["behavioral"] = {"executed": False, "reason": "coherence gate failed"}
            behavioral_ok = False
        # Child runtime runners select the same pinned host answer contract.
        # Only ever the family THIS run measured: the coding selector is already
        # in place (and its source-QA counterpart cleared) by
        # set_family_environment above.
        if family == TASK_FAMILY_SOURCE_QA:
            os.environ["WIND_BENCH_SOURCE_QA"] = "1"

    # --- stage 3: agent suite --------------------------------------------
    # Fail-closed on the oracle BEFORE spending anything on the agent. This used
    # to run the suite first and label the result afterwards, so an incoherent
    # oracle would let a full paid run complete and only then get relabelled
    # ORACLE_REGRESSION -- the tokens were already gone. The rule "the oracle
    # must be sound first" was written but not executed; this executes it.

    # --- P1.2: the split pin, taken HERE and re-read before the spend -----
    #
    # The pin is taken after the oracle is known sound and before the first
    # provider call, so "the run measured this split" and "these bytes were on
    # disk at that moment" are the same claim. The re-read happens immediately
    # after the pin rather than at the end of the run, because the useful
    # moment to catch drift is before it costs anything -- a run that spends
    # provider calls and THEN discovers a fixture moved has already produced
    # numbers nobody can attribute.
    pinned_at = utc_now()
    by_split = split_map(entries)
    declared_drift = declared_split_drift(entries)
    pin_drift = verify_split_pin(entries)

    # Drift between load and pin means the population this run would measure is
    # not the population it read. Same reasoning as the oracle gate, applied at
    # the same decision point, for the same reason: the alternative is to spend
    # first and notice later.
    if pin_drift:
        agent_block = {
            "executed": False,
            "status": "NOT_RUN",
            "reason": (
                f"the split pin is stale ({len(pin_drift)} fixture(s) moved between load and "
                f"pin): {pin_drift[0]}; the agent suite was not started because no number "
                f"measured over a population that moved is attributable"
            ),
            "score": None,
            "score_kind": None,
            "is_model_measurement": None,
            "provider_calls_made": 0,
            "provider_invocations": 0,
            "tasks_loaded": 0,
            "coverage": None,
            "model": args.model,
            "provider": args.provider,
            "per_task": [],
            "notes": ["agent suite skipped: the split pin drifted"],
        }
        print(f"[bench] agent suite SKIPPED: {len(pin_drift)} split pin drift(s)")
    elif oracle_rate != 1.0 or not behavioral_ok:
        agent_block = {
            "executed": False,
            "status": "NOT_RUN",
            "reason": (
                f"oracle coherence={oracle_rate:.6f}, behavioral_ok={behavioral_ok}; "
                f"the agent suite was not started, and no agent number measured after "
                f"this point would mean anything"
            ),
            "score": None,
            "score_kind": None,
            "is_model_measurement": None,
            "provider_calls_made": 0,
            "provider_invocations": 0,
            "tasks_loaded": 0,
            "coverage": None,
            "model": args.model,
            "provider": args.provider,
            "per_task": [],
            "notes": ["agent suite skipped: the oracle gate did not pass"],
        }
        print("[bench] agent suite SKIPPED: oracle coherence is below 1.0")
    else:
        agent_block = run_agent_suite(
            entries, args.agent_cmd, args.model, args.provider, args.allow_key_file,
            workers=args.workers, credential_env=args.credential_env,
        )
        print(
            f"[bench] agent suite: status={agent_block['status']} "
            f"provider_calls={agent_block['provider_calls_made']} "
            f"score={agent_block['score']}"
        )

    finished = _dt.datetime.now(_dt.timezone.utc)
    report: dict[str, Any] = {
        "schema_version": BASELINE_SCHEMA_VERSION,
        "kind": "windagent.bench.baseline",
        "run": {
            "run_id": str(uuid.uuid4()),
            "started_at": started_at,
            "finished_at": utc_now(),
            "duration_ms": int((finished - started).total_seconds() * 1000),
            "harness": {
                "name": HARNESS_NAME,
                "version": HARNESS_VERSION,
                "path": here.relative_to(repo_root).as_posix() if here.is_relative_to(repo_root) else str(here),
                "sha256": HARNESS_SHA256,
            },
            "git": git_provenance(repo_root),
            "host": {
                "platform": platform.platform(),
                "python": platform.python_version(),
            },
        },
        "population": {
            "tasks_dir": tasks_dir.relative_to(repo_root).as_posix()
            if tasks_dir.is_relative_to(repo_root)
            else str(tasks_dir),
            # The family this population was measured AS, and the `kind` its
            # fixtures actually declared. Both, because `validate_task_family`
            # binds them and a report that recorded only one of the two would
            # leave the binding uncheckable from the artifact.
            "task_family": family,
            "task_kind": task_kind,
            "tasks_loaded": len(entries),
            "task_ids": [e["task_id"] for e in entries],
            "task_set_digest": task_set_digest(entries),
            "splits": {
                # WHEN the pin was taken, not merely that one was. A pin without
                # a timestamp cannot be ordered against the artifact that used
                # it, so a later reader cannot tell whether it predates or
                # postdates the run it is quoted by.
                "pinned_at": pinned_at,
                "pin_drift": pin_drift,
                "vocabulary_owner": RUST_SPLIT_OWNER,
                "by_split": by_split,
                "declared_splits": {
                    e["task_id"]: e["task"]["splits"]
                    for e in entries
                    if isinstance((e["task"] or {}).get("splits"), dict)
                },
                "declared_count_drift": declared_drift,
            },
        },
        "arm": None if args.no_arm else args.arm,
        "admission": {"discovered": result.discovered, "valid": len(entries),
                      "excluded_counts": result.excluded_counts(),
                      "excluded": [r.as_dict() for r in result.excluded],
                      "digest": result.digest()},
        "mode": args.mode,
        "budget_per_task_usd": args.budget_per_task_usd,
        "wall_time_cap_s": args.wall_time_cap_s,
        "oracle": oracle_block,
        "agent": agent_block,
    }

    # The pinned run manifest (docs/roadmap/WIND_AGENT_V2.md:421-427). Built after
    # the report is otherwise complete so it can read what the run actually
    # recorded. Every one of the 23 fields is present; anything not established
    # becomes an explicit UNKNOWN carrying its impact, never an omitted key,
    # never a null, never a 0.
    report["parity_manifest"] = _manifest.build_manifest(
        dataset_sha=dig(report, "population", "task_set_digest"),
        task_ids=dig(report, "population", "task_ids"),
        # NOT copied from run.git.commit. git_provenance (run_bench.py:219-240)
        # resolves HEAD in the WINDAGENT repo, so that number is this harness's
        # own revision and not a target-under-test SHA. Reading it as the latter
        # would assert an equivalence nobody established.
        target_repo_sha=None,
        # The runner's declared knobs, or None -> UNKNOWN. Never guessed here.
        agent_sha_version=dig(agent_block, "manifest_overrides", "agent_sha_version"),
        model=agent_block.get("model"),
        provider=agent_block.get("provider"),
        context_limit=dig(agent_block, "manifest_overrides", "context_limit"),
        effort_reasoning=dig(agent_block, "manifest_overrides", "effort_reasoning"),
        timeout=dig(agent_block, "manifest_overrides", "timeout"),
        cost_token_ceiling=(
            f"{args.budget_per_task_usd} USD/task"
            if args.budget_per_task_usd is not None
            else None
        ),
        retry_allowance=dig(agent_block, "manifest_overrides", "retry_allowance"),
        network_policy=dig(agent_block, "manifest_overrides", "network_policy"),
        filesystem_policy=dig(agent_block, "manifest_overrides", "filesystem_policy"),
        tool_permissions=dig(agent_block, "manifest_overrides", "tool_permissions"),
        cpu_ram={
            "platform": dig(report, "run", "host", "platform"),
            "python": dig(report, "run", "host", "python"),
        },
        # No oracle version exists anywhere in the artifact. task_set_digest
        # already folds each task's oracle bytes into the digest (it hashes
        # task_id:task_digest:oracle_digest per entry, run_bench.py:379-384), so
        # a SWAPPED oracle is caught -- but an oracle that changed VERSION while
        # keeping its verdict semantics would not be.
        oracle_version=None,
        harness_version=dig(report, "run", "harness", "version"),
        run_count=1,
        random_seed=None,
        timestamp=dig(report, "run", "started_at"),
        arm_cohort=report.get("arm"),
        execution_traces={
            "per_task": [
                {"task_id": t.get("task_id"), "outcome": t.get("outcome")}
                for t in (agent_block.get("per_task") or [])
            ],
            "binaries_recorded": len(agent_block.get("binaries") or []),
        },
    )
    # Two of the fields above are UNKNOWN by construction on every run, and both
    # say so with a reason rather than a bare sentinel.
    for _field, _why in (
        (
            "target_repo_sha",
            "the harness records its OWN git provenance (run.git.commit), not a "
            "target-under-test revision; there is no target repo under test here",
        ),
        (
            "oracle_version",
            "no oracle version is recorded in the artifact; task_set_digest does "
            "fold per-task oracle bytes, so a swapped oracle changes the digest",
        ),
    ):
        if _manifest.is_unknown(report["parity_manifest"][_field]):
            report["parity_manifest"][_field] = _manifest.unknown(_why)

    # --- comparison -------------------------------------------------------
    baseline_path = args.compare.resolve() if args.compare else None
    if baseline_path is not None:
        if not baseline_path.is_file():
            print(f"compare baseline not found: {baseline_path}", file=sys.stderr)
            report["comparison"] = {"comparable": False, "reason": f"baseline not found: {baseline_path}"}
        else:
            try:
                report["comparison"] = compare(report, json.loads(baseline_path.read_text(encoding="utf-8")))
            except (OSError, json.JSONDecodeError, KeyError) as exc:
                report["comparison"] = {"comparable": False, "reason": f"baseline unreadable: {exc}"}

    # --- parity comparability (NOT --compare) -----------------------------
    # Deliberately a separate block writing a separate key. --compare answers
    # "did the oracle regress against a pinned baseline" and reports a delta;
    # this answers "may these two runs be differenced at all". RUNNER.md:658-660
    # forbids widening --compare with agreement-guard checks precisely because
    # that would cost it its regression-detection role, so compare() above is
    # untouched and the two never share code.
    parity_path = args.parity_against.resolve() if args.parity_against else None
    if parity_path is not None:
        if not parity_path.is_file():
            report["parity"] = {
                "verdict": _manifest.NOT_COMPARABLE,
                "comparable": False,
                "reason": f"parity baseline not found: {parity_path}",
                "blocking": [],
                "limitations": [],
            }
        else:
            try:
                baseline_doc = json.loads(parity_path.read_text(encoding="utf-8"))
                report["parity"] = _manifest.compare_manifests(
                    report["parity_manifest"],
                    _manifest.upgrade_legacy_manifest(baseline_doc),
                )
                report["parity"]["baseline"] = str(parity_path)
            except (OSError, json.JSONDecodeError) as exc:
                report["parity"] = {
                    "verdict": _manifest.NOT_COMPARABLE,
                    "comparable": False,
                    "reason": f"parity baseline unreadable: {exc}",
                    "blocking": [],
                    "limitations": [],
                }

    # --- verdict, then the self-check that gates it ----------------------
    if oracle_rate != 1.0 or not behavioral_ok:
        report["verdict"] = {
            "code": "ORACLE_REGRESSION",
            "message": (
                f"oracle coherence {oracle_rate:.4f} < 1.0; the harness is not sound, "
                f"so no agent number measured after this point would mean anything"
            ),
        }
    elif agent_block["status"] == "NOT_RUN":
        # NOT_RUN names two conditions that must not end the same way. One is
        # genuine: no --agent-cmd was supplied, or no credential resolved, so
        # the oracle ran alone and that is what was asked for -- CI's ci-bench
        # job is exactly this case, and exits 0 on purpose.
        #
        # The other is a broken agent arm. The harness invoked a command N times
        # and not one invocation came back with a usable verdict: a path that
        # does not resolve, a runner that dies on startup. Reporting that as
        # ORACLE_ONLY also exits 0, so a bench on which nothing was measured is
        # painted the same colour as a bench on which everything was -- and the
        # 0.0-vs-None guard above cannot catch it, because refusing to emit a
        # score is the correct behaviour in BOTH cases and is exactly what made
        # them indistinguishable. Observed, not reasoned: a `--agent-cmd` whose
        # argv[0] was a relative path written with forward slashes produced 33
        # WinError 2 spawn failures and exit 0.
        #
        # `provider_invocations` is incremented before each spawn and
        # `provider_calls_made` only once a verdict has parsed, so "invoked, and
        # nothing usable came back" is exactly "> 0 and no score". No matching
        # on the reason string, which can say anything.
        if agent_block["provider_invocations"] > 0:
            report["verdict"] = {
                "code": "AGENT_ERRORED",
                "message": (
                    f"oracle coherence {oracle_rate:.4f} across {len(entries)} task(s); "
                    f"the agent command was invoked "
                    f"{agent_block['provider_invocations']} time(s) and produced no usable "
                    f"verdict -- a failed agent arm, not an oracle-only run "
                    f"({agent_block['reason']})"
                ),
            }
        else:
            report["verdict"] = {
                "code": "ORACLE_ONLY",
                "message": (
                    f"oracle coherence {oracle_rate:.4f} across {len(entries)} task(s); "
                    f"agent suite NOT_RUN ({agent_block['reason']}) -- no agent score exists"
                ),
            }
    elif agent_block["status"] == "ERRORED":
        report["verdict"] = {
            "code": "AGENT_ERRORED",
            "message": agent_block["reason"] or "the agent suite errored",
        }
    else:
        report["verdict"] = {
            "code": "MEASURED",
            "message": (
                f"oracle {oracle_rate:.4f}; agent {agent_block['score']} "
                f"over {agent_block['provider_calls_made']} completed provider call(s)"
            ),
        }

    report["selfcheck_problems"] = selfcheck(report)
    if report["selfcheck_problems"]:
        report["verdict"] = {
            "code": "HARNESS_SELFCHECK_FAILED",
            "message": "the run's own evidence check failed; this run is not a result",
        }

    print(render(report, baseline_path))

    # --- exit code, decided BEFORE the write ------------------------------
    # The baseline must record the code it is about to exit with; a result that
    # cannot say how it ended is not self-describing.
    report["exit_code"] = {
        "ORACLE_ONLY": EXIT_OK,
        "MEASURED": EXIT_OK,
        "ORACLE_REGRESSION": EXIT_ORACLE_REGRESSION,
        "AGENT_ERRORED": EXIT_AGENT_FAILED,
        "HARNESS_SELFCHECK_FAILED": EXIT_HARNESS_SELFCHECK,
    }[report["verdict"]["code"]]

    # --- emit -------------------------------------------------------------
    out_path = args.out.resolve() if args.out else here / "baseline.json"
    out_path.parent.mkdir(parents=True, exist_ok=True)
    # Explicit encoding: on Windows a bare `>` writes UTF-16 and a default
    # Set-Content writes a BOM, either of which breaks strict JSON readers.
    payload = json.dumps(report, indent=2, ensure_ascii=False, sort_keys=False) + "\n"
    out_path.write_text(payload, encoding="utf-8")
    print(f"[bench] baseline -> {out_path}")

    return report["exit_code"]


if __name__ == "__main__":
    sys.exit(main())
