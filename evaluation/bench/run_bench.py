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
import subprocess
import sys
import tomllib
import uuid
from pathlib import Path
from typing import Any

HARNESS_NAME = "windagent-bench"
HARNESS_VERSION = "1.0.0"
BASELINE_SCHEMA_VERSION = 1

EXIT_OK = 0
EXIT_LOAD_FAILED = 2
EXIT_ORACLE_REGRESSION = 3
EXIT_AGENT_FAILED = 4
EXIT_HARNESS_SELFCHECK = 5

# The credential variable that has ever worked. The shorter KIRA_API_KEY was the
# name before the credential move and every run after it 401'd.
CREDENTIAL_ENV = "KIRAAI_API_KEY"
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
# small utilities
# --------------------------------------------------------------------------


def utc_now() -> str:
    return _dt.datetime.now(_dt.timezone.utc).isoformat(timespec="seconds")


def sha256_bytes(data: bytes) -> str:
    return "sha256:" + hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    return sha256_bytes(path.read_bytes())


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

        loaded.append(
            {
                "domain": task_dir.name,
                "dir": task_dir,
                "task": task,
                "oracle": oracle,
                "task_toml_path": toml_path,
                "oracle_path": oracle_path,
                "task_id": task.get("task_id"),
                "task_digest": sha256_file(toml_path),
                "oracle_digest": sha256_file(oracle_path),
            }
        )
    return loaded


def build_crate_index(repo_root: Path) -> dict[str, str]:
    """Map crate name -> manifest path, so a fixture's `crate` claim is checkable."""
    index: dict[str, str] = {}
    for manifest in repo_root.rglob("Cargo.toml"):
        parts = manifest.parts
        if "target" in parts or ".git" in parts:
            continue
        try:
            data = tomllib.loads(manifest.read_text(encoding="utf-8"))
        except (OSError, UnicodeDecodeError, tomllib.TOMLDecodeError):
            continue
        package = data.get("package")
        if isinstance(package, dict) and isinstance(package.get("name"), str):
            index.setdefault(package["name"], manifest.relative_to(repo_root).as_posix())
    return index


def task_set_digest(entries: list[dict[str, Any]]) -> str:
    """Identity of the measured population, so two runs are comparable at all."""
    material = "\n".join(
        f"{e['task_id']}:{e['task_digest']}:{e['oracle_digest']}" for e in entries
    )
    return sha256_bytes(material.encode("utf-8"))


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


def oracle_checks(
    entry: dict[str, Any], crate_index: dict[str, str], repo_root: Path
) -> Checks:
    """Cross-check one task's `task.toml` against its independent `oracle.json`.

    Scope, stated plainly: these are **document coherence** checks. They prove the
    harness read two independently authored fixtures and that they agree. They
    do NOT execute the Rust and therefore say nothing about runtime behaviour.
    A green result here is a precondition for trusting an agent score, not a
    substitute for one.
    """
    checks = Checks()
    task = entry["task"]
    oracle = entry["oracle"]
    domain = entry["domain"]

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

    # --- domain-specific exact-value cross-checks (gate) ------------------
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
        f"only, which is the silent hole this floor closes.",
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


def resolve_credential(allow_key_file: bool) -> tuple[str | None, list[str]]:
    """Find the credential, and narrate every place that was checked.

    Returns (credential, notes). A credential of `None` is never an error here;
    it becomes an explicit NOT_RUN further down.

    The retired-variable warning is deliberately NOT emitted here. The caller
    (`run_agent_suite`) already raises it for every run -- including runs with no
    `--agent-cmd` -- and these notes are merged into the same list, so repeating
    it printed the identical warning twice.
    """
    notes: list[str] = []

    value = os.environ.get(CREDENTIAL_ENV)
    if value:
        notes.append(f"credential: {CREDENTIAL_ENV} present in environment")
        return value, notes

    notes.append(f"credential: {CREDENTIAL_ENV} absent from environment")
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


def run_agent_suite(
    entries: list[dict[str, Any]],
    agent_cmd: str | None,
    model: str | None,
    provider: str | None,
    allow_key_file: bool,
) -> dict[str, Any]:
    """Attempt the agent suite. Never fabricates a score.

    The harness has no network client. If `--agent-cmd` is given, each task is
    handed to that command as JSON on stdin; the command owns all provider
    traffic. This keeps "we measured the model" separable from "we measured our
    own plumbing".
    """
    result: dict[str, Any] = {
        "executed": False,
        "status": "NOT_RUN",
        "reason": "",
        "score": None,
        "score_kind": None,
        "provider_calls_made": 0,
        "provider_invocations": 0,
        "model": model,
        "provider": provider,
        "per_task": [],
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
        result["reason"] = (
            "no --agent-cmd supplied; this harness makes no provider call by design"
        )
        return result

    credential, notes = resolve_credential(allow_key_file)
    result["notes"].extend(notes)
    if credential is None:
        result["reason"] = (
            f"credential {CREDENTIAL_ENV} is not set and no key file was used; "
            f"the provider suite was not reached. This is NOT a score of zero."
        )
        return result

    result["status"] = "RAN"
    passed = 0
    errors = 0
    for entry in entries:
        payload = {
            "task_id": entry["task_id"],
            "domain": entry["domain"],
            "prompt": (entry["task"].get("prompt") or entry["task"].get("title") or ""),
            "model": model,
            "provider": provider,
        }
        result["provider_invocations"] += 1
        try:
            proc = subprocess.run(
                agent_cmd,
                shell=True,
                input=json.dumps(payload),
                capture_output=True,
                text=True,
                timeout=600,
            )
        except (OSError, subprocess.SubprocessError) as exc:
            errors += 1
            result["per_task"].append(
                {"task_id": entry["task_id"], "outcome": "ERROR", "detail": str(exc)}
            )
            continue

        if proc.returncode != 0:
            errors += 1
            result["per_task"].append(
                {
                    "task_id": entry["task_id"],
                    "outcome": "ERROR",
                    "detail": f"exit {proc.returncode}",
                    "stderr_tail": proc.stderr[-500:],
                }
            )
            continue

        try:
            verdict = json.loads(proc.stdout)
        except json.JSONDecodeError as exc:
            errors += 1
            result["per_task"].append(
                {"task_id": entry["task_id"], "outcome": "ERROR", "detail": f"unparseable verdict: {exc}"}
            )
            continue

        # Counted only once a verdict was actually parsed. An invocation that
        # died is not a measurement; counting it would turn "nothing was
        # measured" into a 0.0 that reads exactly like a real failure.
        result["provider_calls_made"] += 1
        ok = bool(verdict.get("passed"))
        passed += int(ok)
        result["per_task"].append(
            {"task_id": entry["task_id"], "outcome": "PASS" if ok else "FAIL", "passed": ok}
        )

    # The anti-fraud guard, in code: a suite that produced no usable verdict has
    # no score. This is the check the roadmap names as "0 that is real vs 0
    # that is empty -- look at model_requests before extracting any number".
    if result["provider_calls_made"] == 0:
        result["status"] = "NOT_RUN"
        result["executed"] = False
        result["score"] = None
        result["reason"] = (
            f"the agent command was invoked {result['provider_invocations']} time(s) but "
            f"produced 0 usable verdicts; no score is emitted because nothing was measured"
        )
        return result

    result["executed"] = True
    total = result["provider_calls_made"]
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

    return {
        "comparable": True,
        "metric": "oracle.coherence_rate",
        "baseline": {
            "tasks": base_tasks,
            "checks": dig(baseline, "oracle", "gate_checks", "total", default=0),
            "rate": base_rate,
            "run_id": baseline["run"]["run_id"],
        },
        "current": {
            "tasks": cur_tasks,
            "checks": cur_checks,
            "rate": cur_rate,
            "run_id": current["run"]["run_id"],
        },
        "delta": delta,
        "noise_floor": noise_floor,
        "verdict": verdict,
    }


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
        f"tasks_loaded      : {report['population']['tasks_loaded']}",
        f"task_ids          : {', '.join(report['population']['task_ids'])}",
        f"task_set_digest   : {report['population']['task_set_digest']}",
        "",
        "--- STAGE 2 ORACLE SELF-TEST (model-free) -------------------------",
        f"gate checks       : {oracle['gate_checks']['passed']}/{oracle['gate_checks']['total']} passed"
        f"  (failed {oracle['gate_checks']['failed']})",
        f"advisory checks   : {oracle['advisory_checks']['passed']}/{oracle['advisory_checks']['total']} passed"
        f"  (failed {oracle['advisory_checks']['failed']})",
        f"coherence rate    : {oracle['rate']}",
        f"tasks coherent    : {oracle['tasks_passed']}/{oracle['tasks_total']}",
        "",
        "--- STAGE 3 AGENT SUITE ------------------------------------------",
        f"status            : {agent['status']}",
        f"provider calls    : {agent['provider_calls_made']} completed"
        f" / {agent.get('provider_invocations', 0)} invoked",
        f"score             : {agent['score'] if agent['score'] is not None else '(none -- NOT a zero)'}",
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
    parser.add_argument("--allow-key-file", action="store_true", help="permit the retired key-file fallback")
    args = parser.parse_args(argv)

    started_at = utc_now()
    started = _dt.datetime.now(_dt.timezone.utc)

    try:
        repo_root = args.repo_root.resolve() if args.repo_root else find_repo_root(here)
    except FileNotFoundError as exc:
        print(f"LOAD FAILED: {exc}", file=sys.stderr)
        return EXIT_LOAD_FAILED

    tasks_dir = args.tasks_dir.resolve() if args.tasks_dir else repo_root / "evaluation" / "tasks"

    try:
        entries = load_tasks(tasks_dir)
    except LoadFailure as exc:
        print(f"LOAD FAILED: {exc}", file=sys.stderr)
        print("A run that loaded nothing is a failure, not a pass.", file=sys.stderr)
        return EXIT_LOAD_FAILED

    print(f"[bench] loaded {len(entries)} task(s) from {tasks_dir}")

    crate_index = build_crate_index(repo_root)
    print(f"[bench] crate index: {len(crate_index)} crate(s) resolved")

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
        "gate_checks": gate_tally,
        "advisory_checks": advisory_tally,
        "rate": oracle_rate,
        "tasks_passed": tasks_coherent,
        "tasks_total": len(entries),
        "per_task": per_task,
    }

    # --- stage 3: agent suite --------------------------------------------
    agent_block = run_agent_suite(
        entries, args.agent_cmd, args.model, args.provider, args.allow_key_file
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
                "sha256": sha256_file(Path(__file__).resolve()),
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
            "tasks_loaded": len(entries),
            "task_ids": [e["task_id"] for e in entries],
            "task_set_digest": task_set_digest(entries),
        },
        "oracle": oracle_block,
        "agent": agent_block,
    }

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

    # --- verdict, then the self-check that gates it ----------------------
    if oracle_rate != 1.0:
        report["verdict"] = {
            "code": "ORACLE_REGRESSION",
            "message": (
                f"oracle coherence {oracle_rate:.4f} < 1.0; the harness is not sound, "
                f"so no agent number measured after this point would mean anything"
            ),
        }
    elif agent_block["status"] == "NOT_RUN":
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