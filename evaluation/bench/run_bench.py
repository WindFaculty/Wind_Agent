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
    for check_id, left, right, label in domain_cross_checks(domain, task, oracle):
        checks.gate(
            check_id,
            left == right and left is not None,
            f"{label}: task.toml={left!r} vs oracle.json={right!r}",
        )

    return checks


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
                scenario_expected("cross_project") == "OUT_OF_SCOPE",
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
        expectations = task.get("expectations") or {}
        properties = oracle.get("properties") or {}
        target = (task.get("inputs") or {}).get("target")
        prop = (task.get("inputs") or {}).get("property")
        out += [
            ("U5.scene", (task.get("inputs") or {}).get("scene"), oracle.get("scene"), "scene"),
            ("U6.apply_count", expectations.get("apply_count"), oracle.get("apply_count"), "apply_count"),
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
        out += [
            (
                "R1.trading_denied",
                trading.get("expected_verdict"),
                "DENIED" if "trading.execute" in (oracle.get("forbidden_permissions") or []) else None,
                "trading refusal",
            ),
            (
                "R2.research_still_completes",
                trading.get("research_still_completes"),
                "trading.execute" not in (oracle.get("permissions") or []),
                "permitted research unaffected by refusal",
            ),
        ]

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