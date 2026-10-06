#!/usr/bin/env python3
"""P1.5 -- measure a real model, repeat it, and publish what it does not say.

WHY THIS IS A SCRIPT AND NOT A COMMAND LINE

    P1.5 asks for six things the harness does not produce on its own: a repeat
    protocol, run-to-run variance, a raw numerator/denominator rather than a
    rate, per-split identity, the red task IDs, and an uncertainty interval.
    Typing that by hand is how a baseline ends up quoted without the interval
    that decides whether the interval is even worth quoting.

WHAT MAKES A NUMBER QUOTABLE HERE

    A run is promoted to a baseline only if all of the following hold. Each is a
    refusal, not a warning, because the failure mode being defended against is a
    number that looks as finished as a real one:

      1. `is_model_measurement` is true. Under the shipped scripted provider
         this is false and the score describes the runtime path only.
      2. `coverage == 1.0` -- every task in the population produced a verdict.
         A partial run has `score: None` from run_bench.py, not a low score.
      3. Every task has a positive physical-attempt count from runtime telemetry.
         `provider_calls_made` is only a usable-verdict counter.
      4. An executed behavioral oracle passed every VALID task; document
         coherence alone cannot authorize measurement.
      5. The repeat protocol completed: >= MIN_REPEATS runs on ONE harness
         sha256, one subset digest and one binary record.
      6. The gate actually ran, as opposed to being skipped by a missing flag.

WHAT IT WILL NOT DO

    It never averages across instruments. runtime_runner and agent_runner
    answer different questions -- one drives `wind`, one drives a Python tool
    loop -- so their numbers are kept in separate files with separate labels and
    are never pooled. Pooling them would produce a figure describing neither.
    It also never reads, copies, prints or compares a credential value: the only
    thing it reports about KIRAAI_API_KEY is whether it is set.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import statistics
import subprocess
import sys
import datetime as dt
import tomllib
import source_qa
import run_bench
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent.parent
BENCH = REPO / "evaluation" / "bench"
RUNNER = BENCH / "run_bench.py"
SUBSET = BENCH / "tasks-source-qa"
MANIFEST = BENCH / "tasks-source-qa.manifest.json"
SOURCE_QA_SUBSET = SUBSET
SOURCE_QA_MANIFEST = MANIFEST
BASELINES = REPO / "evaluation" / "baselines" / "p15"
REPORTS = REPO / "evaluation" / "reports"
BENCH_POLICY = REPO / "config" / "policy.bench.toml"

# The measured provider is a FLAG, not a constant. These two defaults keep the
# historical P1.5 invocation byte-for-byte identical (`--model kira/...`,
# `--provider kira`, KiraAI profile, `KIRAAI_API_KEY`), so a run measured on
# KiraAI and a run measured on OpenRouter go through the SAME code and are
# comparable on everything except the two fields the report names.
DEFAULT_PROVIDER_CONFIG = REPO / "config" / "providers.kira-mimo.toml"
DEFAULT_CREDENTIAL_ENV = "KIRAAI_API_KEY"

# Bounded parallelism. A worker is one task invocation = one `wind.exe` in its
# own `mkdtemp` workspace (`runtime_runner.make_workspace`), so workers are
# isolated by construction, but the count is still capped: the provider profile
# and the gateway ceiling are what make a fan-out survivable, and an unbounded
# fan-out is not a measurement anyone can afford.
DEFAULT_WORKERS = 1
MAX_WORKERS = 8

# The roadmap sets N >= 30 as a COVERAGE floor and says in the same breath that
# it is not a statistical-power guarantee. Two runs cannot describe run-to-run
# variance at all -- with n=2 any spread is indistinguishable from one task
# flipping -- so the floor here is 3, and the report says PRELIMINARY whatever
# the numbers look like.
MIN_REPEATS = 3

# z for a 95% two-sided interval. Hardcoded rather than imported so the
# interval does not change meaning when a dependency does.
Z_95 = 1.959963984540054

def agent_cmd_for(runner: Path) -> str:
    """The `--agent-cmd` string for one instrument, with NATIVE separators.

    `as_posix()` is wrong here and it fails quietly. Windows CreateProcess with
    `lpApplicationName=NULL` resolves argv[0] treating only `\\` as a directory
    separator, so a `/` path is not found EVEN WHEN IT IS ABSOLUTE -- measured
    2026-10-05 as WinError 2 on `D:/code_ca_nhan/WindAgent/.venv/Scripts/
    python.exe`. Every task would spawn-fail, and `--dry-run` cannot see it
    because a dry run spawns nothing at all.

    Quoted because run_bench.py splits this with shlex at a space; an unquoted
    path under a directory with a space in its name would be cut in two there
    and nowhere else.
    """
    return f'"{os.fspath(Path(sys.executable))}" "{os.fspath(runner)}"'


INSTRUMENTS = {
    "runtime": {
        "cmd": agent_cmd_for(BENCH / "runner" / "runtime_runner.py"),
        "label": "WindAgent runtime (wind.exe drives the model, host grades)",
        "score_kind": "runtime_path_pass_rate",
        "needs_provider_config": True,
        # `wind` reads config/policy.toml from the workspace it was given. The
        # shipped one sets default_mutation = "ASK", and `wind run` has no flag
        # that grants an approval (apps/cli/src/lib.rs:132-146), so an ASK is
        # unreachable here: the turn exits 11 and the task leaves the
        # denominator unscored. The benchmark policy removes only that ASK.
        "needs_bench_policy": True,
    },
    "agent": {
        "cmd": agent_cmd_for(BENCH / "runner" / "agent_runner.py"),
        "label": "Harness tool loop (Python grep/read_file, host grades)",
        "score_kind": "agent_tool_loop_pass_rate",
        "needs_provider_config": False,
        # No wind process, no policy broker, no policy file. Setting this True
        # would install a config nothing reads and then record it as the reason
        # the score means what it means.
        "needs_bench_policy": False,
    },
    "coding": {
        "cmd": agent_cmd_for(BENCH / "runner" / "coding_runtime_runner.py"),
        "runner": "coding_runtime_runner.py",
        "label": "WindAgent Python pure-function repair (file artifacts graded by host)",
        "score_kind": "coding_repair_pass_rate",
        "task_family": "coding-repair",
        "needs_provider_config": True,
        "needs_bench_policy": True,
    },
}


def sha256_file(path: Path) -> str:
    return "sha256:" + hashlib.sha256(path.read_bytes()).hexdigest()


def experiment_snapshot(instrument: str, provider_config: Path = DEFAULT_PROVIDER_CONFIG) -> dict:
    paths = [Path(__file__).resolve(), RUNNER, BENCH / "admission.py", BENCH / "manifest.py",
             BENCH / "source_qa.py", BENCH / "build_task_subset.py", REPO / "Cargo.lock",
             BENCH / "runner" / INSTRUMENTS[instrument].get("runner", f"{instrument}_runner.py"), MANIFEST,
             provider_config, BENCH_POLICY,
              REPO / "target" / "debug" / "wind.exe",
              REPO / "docs" / "architecture" / "capability-catalog.json"]
    paths.extend(sorted(SUBSET.rglob("*")))
    if instrument == "coding":
        paths.append(BENCH / "coding_repair.py")
    paths.extend(sorted((REPO / "config").glob("*.toml")))
    # The agent reads sources, while the host executes Rust probes. Both are
    # part of the experiment identity, including test code and excluded tasks.
    paths.extend(sorted((REPO / "evaluation" / "tasks").rglob("*")))
    tracked = subprocess.run(["git", "ls-files", "*.rs", "*Cargo.toml"], cwd=REPO,
                             capture_output=True, text=True, check=True).stdout.splitlines()
    paths.extend(REPO / relative for relative in tracked)
    # New source files are experiment inputs even before they are tracked.
    for root in ("core", "agent", "runtime", "services", "features", "infrastructure",
                 "apps", "integrations", "evaluation", "tests"):
        paths.extend(sorted((REPO / root).rglob("*.rs")))
        paths.extend(sorted((REPO / root).rglob("CAPABILITY.toml")))
    return {(p.relative_to(REPO).as_posix() if p.is_relative_to(REPO) else str(p)): sha256_file(p)
            for p in paths if p.is_file()}


def git(*args: str) -> str:
    try:
        out = subprocess.run(["git", *args], cwd=REPO, capture_output=True, text=True, timeout=60)
    except (OSError, subprocess.SubprocessError):
        return ""
    return out.stdout.strip()


def wilson(solved: int, n: int, z: float = Z_95) -> tuple:
    """Wilson score interval. NOT the normal approximation.

    The normal approximation on p-hat needs n*p and n*(1-p) both well above 5,
    which a 30-task binary suite breaks at any rate worth reporting: at 3/30 the
    lower bound underflows to 0 and the interval silently stops meaning what its
    midpoint says. Wilson stays inside [0, 1] and behaves at small n, which is
    the entire regime this suite lives in.
    """
    if n == 0:
        return (0.0, 0.0)
    p = solved / n
    denom = 1 + z * z / n
    centre = (p + z * z / (2 * n)) / denom
    half = z * math.sqrt(p * (1 - p) / n + z * z / (4 * n * n)) / denom
    return (max(0.0, centre - half), min(1.0, centre + half))


def preflight(model: str, provider: str, require_credential: bool = True,
              provider_config: Path = DEFAULT_PROVIDER_CONFIG,
              credential_env: str = DEFAULT_CREDENTIAL_ENV,
              task_family: str = "source-qa") -> list[str]:
    """Every reason this run must not start. Returned, not raised, so the
    operator sees all of them at once instead of fixing them one per run."""
    problems: list[str] = []

    if require_credential and not os.environ.get(credential_env):
        # Set/unset only. The value is never read into this process's output.
        problems.append(
            f"{credential_env} is not set in this shell. The runner resolves it as "
            f"env://{credential_env} and never reads it here; set it and re-run."
        )
    if not SUBSET.is_dir():
        problems.append(f"{SUBSET} is missing. Run: python evaluation/bench/build_task_subset.py")
    if not MANIFEST.is_file():
        problems.append(f"{MANIFEST} is missing -- the subset has no receipt for what it excluded")
    exe = REPO / "target" / "debug" / "wind.exe"
    if not exe.is_file():
        problems.append(f"{exe} is missing. cargo build -p wind-cli --locked")
    if not provider_config.is_file():
        problems.append(
            f"{provider_config} is missing; the runtime run has no live profile to install"
        )
    # The policy is installed by the same mechanism as the provider config, so a
    # missing file fails at provision() time -- once per task, thirty times,
    # after the money is already spent. It is a preflight refusal instead.
    if not BENCH_POLICY.is_file():
        problems.append(
            f"{BENCH_POLICY} is missing; the runtime run would fail to provision on every task"
        )
    if not RUNNER.is_file():
        problems.append(f"{RUNNER} is missing")
    profile = provider_config
    if profile.is_file():
        with profile.open("rb") as handle:
            config = tomllib.load(handle)
        if model != config.get("agent", {}).get("model") or provider not in {
            i.get("provider") for i in config.get("instance", [])
        }:
            problems.append("model/provider differs from the installed live profile")
        # The credential NAME is a property of the profile, not of this script:
        # the runtime resolves `credential_ref`, so a run whose profile points at
        # one variable while preflight checked another would pass here and fail
        # once per task, after the money is spent.
        refs = {str(i.get("credential_ref", "")) for i in config.get("instance", [])}
        wanted = f"env://{credential_env}"
        if refs and wanted not in refs:
            problems.append(
                f"credential env {credential_env!r} does not match any credential_ref in "
                f"{profile.name} ({sorted(refs)})"
            )
    if task_family == "coding-repair":
        if MANIFEST.is_file() and SUBSET.is_dir():
            receipt = json.loads(MANIFEST.read_text(encoding="utf-8"))
            import coding_repair
            included = receipt.get("included", [])
            if receipt.get("answer_contract_version") != coding_repair.VERSION:
                problems.append("coding dataset does not pin the current host oracle contract")
            if len(included) < 30 or receipt.get("included_count") != len(included) or receipt.get("excluded"):
                problems.append("coding dataset must pin >=30 tasks without undeclared exclusions")
            actual = {p.parent.name for p in SUBSET.glob("*/task.toml")}
            if actual != {t["domain"] for t in included}:
                problems.append("coding task directories differ from the manifest")
            for task in included:
                folder = SUBSET / task["domain"]
                for filename, key in (("task.toml", "task_digest"), ("oracle.json", "oracle_digest"),
                                      ("solution.py", "solution_digest")):
                    path = folder / filename
                    if not path.is_file() or sha256_file(path) != task.get(key):
                        problems.append(f"coding digest mismatch: {task['task_id']}/{filename}")
        return problems
    if MANIFEST.is_file() and SUBSET.is_dir():
        receipt = json.loads(MANIFEST.read_text(encoding="utf-8"))
        included = receipt.get("included", [])
        if receipt.get("answer_contract_version") != source_qa.VERSION:
            problems.append("subset does not pin the current source-QA contract")
        excluded = receipt.get("excluded", [])
        if {t["domain"] for t in excluded} != set(source_qa.INVALID):
            problems.append("excluded tasks differ from the predeclared INVALID_TASK dispositions")
        for task in excluded:
            if task.get("status") != "INVALID_TASK" or task.get("reason") != source_qa.INVALID.get(task["domain"]):
                problems.append(f"{task['task_id']}: exclusion lacks the pinned admission reason")
        if receipt.get("included_count") != len(included) or receipt.get("excluded_count") != len(excluded):
            problems.append("manifest population counts disagree with its records")
        actual = {p.parent.name for p in SUBSET.glob("*/task.toml")}
        if actual != {t["domain"] for t in included}:
            problems.append("subset directories differ from the pinned manifest")
        for task in included:
            folder = SUBSET / task["domain"]
            for filename, key in (("task.toml", "task_digest"),
                                  (task["oracle"], "oracle_digest")):
                path = folder / filename
                if not path.is_file() or sha256_file(path) != task[key]:
                    problems.append(f"subset digest mismatch: {task['task_id']}/{filename}")
        committed = {p.parent.name for p in (REPO / "evaluation" / "tasks").glob("*/task.toml")}
        if actual | {t["domain"] for t in excluded} != committed:
            problems.append("manifest does not account for every committed task")
    return problems


def oracle_preflight(out_path: Path, task_family: str = "source-qa") -> tuple[dict, list[str]]:
    """Execute the existing host oracle without an agent or provider call."""
    proc = subprocess.run(
        [sys.executable, "-X", "utf8", str(RUNNER), "--tasks-dir",
         str(SUBSET if task_family == "coding-repair" else REPO / "evaluation" / "tasks"),
         "--out", str(out_path), "--no-arm", "--behavioral-oracle",
         "--task-family", task_family], cwd=REPO, capture_output=True,
        encoding="utf-8", timeout=3600,
    )
    if proc.returncode != 0:
        out_path.with_suffix(".log").write_text(proc.stdout + proc.stderr, encoding="utf-8")
        return {}, [f"oracle preflight failed (exit {proc.returncode}); see {out_path.with_suffix('.log')}"]
    payload = json.loads(out_path.read_text(encoding="utf-8"))
    out_path.with_suffix(".log").write_text(proc.stdout + proc.stderr, encoding="utf-8")
    oracle = payload.get("oracle", {})
    problems = []
    manifest = json.loads(MANIFEST.read_text(encoding="utf-8"))
    if set(payload.get("population", {}).get("task_ids", [])) != {t["task_id"] for t in manifest["included"]}:
        problems.append("host admission does not match the pinned VALID subset")
    if oracle.get("executed") is not True or oracle.get("rate") != 1.0:
        problems.append("host oracle was not executed successfully on all admitted tasks")
    behavioral = oracle.get("behavioral") or {}
    if (behavioral.get("executed") is not True or behavioral.get("tasks_total", 0) <= 0
            or behavioral.get("tasks_passed") != payload.get("population", {}).get("tasks_loaded")
            or behavioral.get("tasks_total") != behavioral.get("tasks_passed")):
        problems.append("behavioral oracle evidence missing: document coherence is only a precheck")
    return payload, problems


def load_run_artifact(out_path: Path) -> dict:
    """Recover observed process evidence without changing the raw harness JSON."""
    receipt = json.loads(out_path.with_suffix(".process.json").read_text(encoding="utf-8"))
    if receipt.get("artifact_sha256") != sha256_file(out_path):
        raise ValueError("harness artifact differs from its process receipt")
    if type(receipt.get("exit_code")) is not int:
        raise ValueError("process receipt lacks an observed integer exit code")
    payload = json.loads(out_path.read_text(encoding="utf-8"))
    payload.update(_harness_exit=receipt["exit_code"], _started=receipt["started_at"],
                   _expected_arm=receipt["expected_arm"], _stdout_tail=receipt["stdout_tail"],
                   _raw_path=str(out_path.resolve()))
    return payload


def run_once(instrument: str, model: str, provider: str, out_path: Path, arm: str, mode: str,
             provider_config: Path = DEFAULT_PROVIDER_CONFIG,
             credential_env: str = DEFAULT_CREDENTIAL_ENV,
             workers: int = DEFAULT_WORKERS) -> dict:
    """One harness run. Returns the parsed baseline JSON, or a refusal."""
    spec = INSTRUMENTS[instrument]
    family = spec.get("task_family", "source-qa")
    argv = [
        sys.executable, "-X", "utf8", str(RUNNER),
        "--tasks-dir", str(SUBSET),
        "--out", str(out_path),
        "--agent-cmd", spec["cmd"],
        "--model", model,
        "--provider", provider,
        "--arm", arm,
        "--mode", mode,
        "--behavioral-oracle",
        "--task-family", family,
        # Bounded task parallelism, inside ONE harness process. Repeats stay
        # sequential on purpose: each repeat re-checks the experiment identity
        # before it starts, and a repeat that overlaps another would let one
        # repeat's snapshot drift describe all of them.
        "--workers", str(workers),
        "--credential-env", credential_env,
    ]
    env = dict(os.environ)
    env["PYTHONIOENCODING"] = "utf-8"
    if family == "source-qa":
        env["WIND_BENCH_SOURCE_QA"] = "1"
    else:
        env.pop("WIND_BENCH_SOURCE_QA", None)
    if spec["needs_provider_config"]:
        env["WIND_BENCH_PROVIDER_CONFIG"] = str(provider_config)
    if spec["needs_bench_policy"]:
        env["WIND_BENCH_POLICY_CONFIG"] = str(BENCH_POLICY)
    started = dt.datetime.now(dt.timezone.utc)
    try:
        proc = subprocess.run(argv, cwd=REPO, env=env, capture_output=True, text=True, timeout=14400)
    except subprocess.TimeoutExpired:
        return {"_refused": f"{instrument}/{arm}: the harness exceeded 4h and was killed"}
    try:
        payload = json.loads(out_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        return {"_refused": f"{instrument}/{arm}: no readable baseline at {out_path} ({exc})"}
    receipt = {"artifact_sha256": sha256_file(out_path), "exit_code": proc.returncode,
               "started_at": started.isoformat(), "expected_arm": arm,
               "stdout_tail": (proc.stdout or "").strip().splitlines()[-6:]}
    out_path.with_suffix(".process.json").write_text(
        json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
    return load_run_artifact(out_path)


def promote(payload: dict, instrument: str, arm: str) -> tuple:
    """The six refusals from the module docstring. Returns (ok, problems).

    The blocks are read by their real key -- `agent` and `oracle` in the report
    run_bench.py writes (run_bench.py:2357-2358, :2217) -- not by hunting for
    whatever happens to contain `provider_calls_made`. A search would keep
    working after the harness renamed the field, and would then quietly read
    whichever block happened to match first.

    It also reads the harness's own `verdict`, `selfcheck_problems` and
    `_harness_exit`, so the admission decision is REPRODUCIBLE from the stored
    artifact rather than from state that only exists inside `run_once()`.
    """
    problems: list[str] = []
    suite = payload.get("agent") or {}
    oracle = payload.get("oracle") or {}
    population = payload.get("population") or {}
    # The exit code is read with `type(...) is not int`, never with a default.
    # run_bench.py writes its report and returns before anything is injected
    # here, so the baseline file on disk carries NO `_harness_exit` at all --
    # `run_once()` adds it to the in-memory dict only. A `.get(..., 0)` default
    # therefore reads a stored artifact whose harness exited 5
    # (HARNESS_SELFCHECK -- "this run is not a result") as a clean run, and a
    # gate that a reader cannot reproduce from the artifact it published is a
    # gate that only holds while nobody re-reads it.
    exit_code = payload.get("_harness_exit")
    if type(exit_code) is not int or exit_code != 0:
        problems.append(
            f"_harness_exit={exit_code!r} is not 0: the exit code is process evidence the "
            f"stored artifact does not carry, so an absent one is a refusal, never a pass"
        )
    # The harness states its own verdict and its own evidence complaints IN the
    # artifact (run_bench.py:2836-2847). promote() read `agent` and `oracle` and
    # ignored both, so a report the instrument had already declared "not a
    # result" could be promoted on its score fields alone. MEASURED is exactly
    # what the checks in this function already demand -- oracle rate 1.0,
    # behavioral oracle passing, coverage 1.0, agent status RAN -- so this adds
    # no new way to refuse a run the rest of promote() would have accepted.
    verdict_code = (payload.get("verdict") or {}).get("code")
    if verdict_code != "MEASURED":
        problems.append(
            f"harness verdict is {verdict_code!r}, not MEASURED: the run refused itself, and "
            f"the instrument's own verdict is not this script's to overrule"
        )
    selfcheck_problems = payload.get("selfcheck_problems")
    if selfcheck_problems:
        problems.append(
            f"harness selfcheck reported {len(selfcheck_problems)} problem(s): "
            f"{selfcheck_problems[0]}"
        )
    if not arm or payload.get("arm") != arm or payload.get("_expected_arm", arm) != arm:
        problems.append("arm differs from the pinned run")
    if not population.get("task_set_digest"):
        problems.append("population identity is missing")
    if oracle.get("executed") is not True or oracle.get("rate") != 1.0:
        problems.append("oracle gate did not execute and pass")
    behavioral = oracle.get("behavioral") or {}
    if (behavioral.get("executed") is not True
            or behavioral.get("tasks_total", 0) <= 0
            or behavioral.get("tasks_passed") != population.get("tasks_loaded")
            or behavioral.get("tasks_total") != behavioral.get("tasks_passed")):
        problems.append("behavioral oracle did not pass every VALID task")

    if oracle.get("rate") is not None and oracle.get("rate") < 1.0:
        incoherent = [
            t.get("task_id") for t in oracle.get("per_task", [])
            if not t.get("coherent")
        ]
        problems.append(
            f"oracle coherence {oracle['rate']} < 1.0 on {incoherent or 'unknown tasks'}. "
            f"A harness whose own fixtures disagree has no sound agent number to contribute."
        )
    if suite.get("is_model_measurement") is not True:
        problems.append(
            f"is_model_measurement={suite.get('is_model_measurement')!r}. Under the shipped "
            f"scripted provider the number describes the runtime path, not a model: "
            f"{suite.get('reason') or suite.get('notes')}"
        )
    loaded = suite.get("tasks_loaded") or 0
    calls = suite.get("provider_calls_made") or 0
    if type(loaded) is not int or type(calls) is not int:
        problems.append("task/verdict counts must be integers")
        loaded, calls = 0, 0
    if loaded < 30 or loaded != population.get("tasks_loaded"):
        problems.append("population must match the pinned VALID count and meet the N>=30 floor")
    if calls < 1:
        problems.append("no usable verdicts (provider_calls_made is not a request counter)")
    coverage = suite.get("coverage")
    if coverage != 1.0 or loaded <= 0 or calls != loaded:
        problems.append(
            f"coverage={coverage} ({calls}/{loaded} verdicts). A partial run yields score=None, "
            f"not a low score."
        )
    if suite.get("score") is None:
        problems.append(f"score is null: status={suite.get('status')!r}")
    elif type(suite["score"]) not in (int, float) or not math.isfinite(suite["score"]):
        problems.append("score must be a finite number")
    if suite.get("score_kind") != INSTRUMENTS[instrument]["score_kind"]:
        problems.append(
            f"score_kind={suite.get('score_kind')!r}, expected {INSTRUMENTS[instrument]['score_kind']!r}"
        )
    tasks = suite.get("per_task") or []
    ids = [t.get("task_id") for t in tasks]
    if (len(tasks) != loaded or len(set(ids)) != loaded
            or set(ids) != set(population.get("task_ids") or [])):
        problems.append("per-task verdicts do not exactly cover the pinned population")
    for task in tasks:
        metrics = task.get("metrics") or {}
        count = metrics.get("actual_model_request_count")
        if (task.get("is_model_measurement") is not True
                or task.get("score_kind") != INSTRUMENTS[instrument]["score_kind"]
                or type(task.get("passed")) is not bool
                or task.get("outcome") != ("PASS" if task.get("passed") else "FAIL")
                or type(count) is not int or count <= 0):
            problems.append(f"{task.get('task_id')}: no complete model measurement with actual requests")
        if instrument == "coding":
            host_oracle = task.get("oracle") or {}
            evidence = task.get("candidate_evidence") or {}
            if host_oracle.get("version") != "coding-repair-v1" or type(host_oracle.get("checks")) is not int or host_oracle["checks"] <= 0:
                problems.append(f"{task.get('task_id')}: coding oracle evidence is missing")
            status = evidence.get("status")
            if status == "SAVED":
                try:
                    raw = Path(payload["_raw_path"])
                    root = raw.parent / "coding-artifacts" / raw.stem
                    candidate = Path(evidence["path"])
                    if candidate.is_symlink() or not candidate.resolve().is_relative_to(root.resolve()):
                        raise ValueError("candidate outside campaign artifact root")
                    digest = hashlib.sha256(candidate.read_bytes()).hexdigest()
                    if digest != evidence.get("sha256") or digest != (task.get("artifact", {}).get("primary") or {}).get("sha256"):
                        raise ValueError("candidate artifact digest mismatch")
                except (OSError, KeyError, ValueError, TypeError):
                    problems.append(f"{task.get('task_id')}: candidate evidence unavailable or changed")
            elif status not in ("MISSING_OR_SYMLINK", "OVERSIZED") or task.get("passed") is True:
                problems.append(f"{task.get('task_id')}: coding candidate evidence is absent")
    if tasks and type(suite.get("score")) in (int, float):
        expected = sum(t.get("passed") is True for t in tasks) / len(tasks)
        if not math.isclose(suite["score"], expected, abs_tol=1e-6):
            problems.append("reported score differs from raw solved/VALID")
    return (not problems), problems


def summarise(runs: list[dict], instrument: str) -> dict:
    """Raw counts, rate, Wilson interval, run-to-run spread, red task IDs.

    Every element here is computed from raw per-task outcomes carried out of
    each run. Nothing is averaged from a reported rate: averaging rates and
    counting tasks disagree whenever runs differ in coverage, and only the
    latter is the number the roadmap asks for.
    """
    scored = [r for r in runs if not r.get("_refused")
              and promote(r, instrument, r.get("arm"))[0]]
    fingerprints = {
        json.dumps({"digest": r.get("population", {}).get("task_set_digest"),
                    "harness": r.get("run", {}).get("harness", {}).get("sha256"),
                    "binaries": r.get("agent", {}).get("binaries"),
                    "model": r.get("agent", {}).get("model"),
                    "provider": r.get("agent", {}).get("provider"), "mode": r.get("mode"),
                    "workers": r.get("agent", {}).get("workers", 1),
                    "credential_env": r.get("agent", {}).get("credential_env", DEFAULT_CREDENTIAL_ENV),
                    "arm": r.get("arm")}, sort_keys=True)
        for r in scored
    }
    if len(fingerprints) > 1:
        scored = []
    per_run = []
    red_task_ids: dict[str, list[int]] = {}
    for run_index, run in enumerate(scored, 1):
        suite = run.get("agent") or {}
        per_task = suite.get("per_task") or []
        solved = sum(1 for t in per_task if t.get("passed"))
        n = len(per_task)
        red = [t["task_id"] for t in per_task if not t.get("passed")]
        for task_id in red:
            red_task_ids.setdefault(task_id, []).append(run_index)
        metrics = [t.get("metrics") or {} for t in per_task]
        costs = [m.get("cost_usd") for m in metrics]
        total_cost = sum(costs) if costs and all(c is not None for c in costs) else None
        durations = [m.get("duration_ms") for m in metrics]
        per_run.append(
            {
                "arm": run.get("arm"),
                "started": run.get("_started"),
                # The harness's own account of how the run ended, carried into the
                # summary so a reader never has to re-open r1.json..rN.json to find
                # out whether a promotable-looking run was one the harness refused.
                "harness_exit": run.get("_harness_exit"),
                "verdict_code": (run.get("verdict") or {}).get("code"),
                "solved": solved,
                "n": n,
                "rate": round(solved / n, 6) if n else None,
                "wilson95": [round(v, 4) for v in wilson(solved, n)] if n else None,
                "coverage": suite.get("coverage"),
                "provider_calls_made": suite.get("provider_calls_made"),
                "score_kind": suite.get("score_kind"),
                "is_model_measurement": suite.get("is_model_measurement"),
                "binaries": suite.get("binaries"),
                "red_task_ids": red,
                "actual_model_request_count": sum(m["actual_model_request_count"] for m in metrics),
                "cost_usd": total_cost,
                "cost_per_task_usd": total_cost / n if total_cost is not None and n else None,
                "cost_per_solved_usd": total_cost / solved if total_cost is not None and solved else None,
                "latency_ms": durations,
                "mean_latency_ms": statistics.mean(durations) if durations and all(d is not None for d in durations) else None,
                "by_split": {
                    split: {"solved": sum(t.get("passed") is True for t in per_task if t["task_id"] in pin["task_ids"]),
                            "n": sum(t["task_id"] in pin["task_ids"] for t in per_task)}
                    for split, pin in run.get("population", {}).get("splits", {}).get("by_split", {}).items()
                },
            }
        )

    rates = [r["rate"] for r in per_run if r["rate"] is not None]
    pooled_solved = sum(r["solved"] for r in per_run)
    pooled_n = sum(r["n"] for r in per_run)
    # UNKNOWN rather than True when nothing was scored. `len(fingerprints) <= 1`
    # is vacuously satisfied by an empty set, so a campaign whose every run was
    # refused used to publish `identity_consistent: true` next to `run_count: 0`
    # -- a positive identity claim about zero runs, which is the same shape as a
    # score of 0 that means "nothing was measured".
    if len(fingerprints) > 1:
        identity_consistent: bool | None = False
    elif per_run:
        identity_consistent = True
    else:
        identity_consistent = None
    return {
        "instrument": instrument,
        "label": INSTRUMENTS[instrument]["label"],
        "runs": per_run,
        "run_count": len(per_run),
        "meets_repeat_protocol": len(per_run) >= MIN_REPEATS,
        "identity_consistent": identity_consistent,
        "pooled_solved": pooled_solved,
        "pooled_n": pooled_n,
        "pooled_rate": round(pooled_solved / pooled_n, 6) if pooled_n else None,
        # Repeated outcomes on the same tasks are not independent Bernoulli trials.
        "pooled_wilson95": None,
        "uncertainty_method": "per-run Wilson 95%; repeats are not independent tasks",
        "run_rate_min": min(rates) if rates else None,
        "run_rate_max": max(rates) if rates else None,
        "run_rate_spread": round(max(rates) - min(rates), 6) if rates else None,
        "run_rate_stdev": round(statistics.stdev(rates), 6) if len(rates) > 1 else None,
        # Equal rates across runs do NOT mean the runs agree: the same score can
        # come from different tasks passing. Reported separately so a reader is
        # not allowed to read "stable" into a number that only hides churn.
        "all_runs_agree_on_task_set": (len({tuple(sorted(r["red_task_ids"])) for r in per_run}) == 1) if per_run else None,
        "tasks_ever_red": {k: v for k, v in sorted(red_task_ids.items())},
    }


def main() -> int:
    global SUBSET, MANIFEST
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--instrument", choices=sorted(INSTRUMENTS), default="runtime")
    parser.add_argument("--model", default="kira/mimo-v2.6-flash-sale")
    parser.add_argument("--provider", default="kira")
    parser.add_argument(
        "--provider-config", type=Path, default=DEFAULT_PROVIDER_CONFIG,
        help="live provider profile installed per workspace (a PATH, never a secret). "
             "Default keeps the historical KiraAI P1.5 run identical.",
    )
    parser.add_argument(
        "--credential-env", default=DEFAULT_CREDENTIAL_ENV,
        help="environment variable the runtime resolves as env://<name>. Checked for "
             "presence only; the value is never read, copied or logged here.",
    )
    parser.add_argument(
        "--workers", type=int, default=DEFAULT_WORKERS,
        help=f"task-level parallelism inside each run (1..{MAX_WORKERS}). Each worker gets "
             "its own provisioned workspace; result order stays the population order. "
             "Repeats remain sequential.",
    )
    parser.add_argument("--repeats", type=int, default=MIN_REPEATS)
    parser.add_argument("--arm-prefix", default="p15-source-qa-read-only")
    # Mode A is the only mode P1.5 can honestly declare, and the default is A
    # rather than a required flag for the same reason: the roadmap's mode A is
    # "same model/provider, different orchestration" (WIND_AGENT_V2.md:409-413),
    # which is exactly what the two INSTRUMENTS entries are -- wind.exe driving
    # the model, versus a Python tool loop driving the same model. The run
    # measures one arm; the mode says which comparison that arm serves.
    #
    # It is still a flag because a mode is a CLAIM. Declaring C here would be a
    # lie the harness would rightly refuse: mode C is cost-normalized and needs
    # a per-task budget pinned BEFORE the score is known (run_bench.py:1883-1888),
    # and this script pins no budget.
    parser.add_argument(
        "--mode", default="A", choices=["A"],
        help="parity comparison this run serves. Only A is available: mode C needs a "
        "per-task budget pinned before the run, which this script does not pin.",
    )
    parser.add_argument(
        "--dry-run", action="store_true",
        help="run every preflight and write the identity pin, but make NO provider call",
    )
    args = parser.parse_args()
    family = INSTRUMENTS[args.instrument].get("task_family", "source-qa")
    SUBSET = REPO / "evaluation/tasks-coding" if family == "coding-repair" else SOURCE_QA_SUBSET
    MANIFEST = BENCH / "tasks-coding.manifest.json" if family == "coding-repair" else SOURCE_QA_MANIFEST
    contract_version = source_qa.VERSION
    contract_problem = None
    if family == "coding-repair":
        try:
            import coding_repair
            contract_version = coding_repair.VERSION
        except (ImportError, AttributeError) as exc:
            contract_version = None
            contract_problem = f"coding repair contract unavailable: {type(exc).__name__}"

    # Campaign directories are append-only: a dry run never overwrites a live pin.
    campaign = dt.datetime.now(dt.timezone.utc).strftime("%Y%m%dT%H%M%S%fZ")
    report_dir = REPORTS / "p15" / campaign
    report_dir.mkdir(parents=True, exist_ok=False)
    provider_config = args.provider_config
    if not provider_config.is_absolute():
        provider_config = (Path.cwd() / provider_config).resolve()
    try:
        run_bench.validate_execution_options(args.workers, args.credential_env)
    except ValueError as exc:
        print(f"REFUSING TO SPEND -- {exc}")
        return 1
    try:
        problems = preflight(args.model, args.provider, require_credential=not args.dry_run,
                             provider_config=provider_config, credential_env=args.credential_env,
                             task_family=family)
    except (OSError, ValueError, KeyError) as exc:
        problems = [f"invalid preflight input: {type(exc).__name__}"]
    if contract_problem:
        problems.append(contract_problem)
    if not (BENCH / "runner" / INSTRUMENTS[args.instrument].get("runner", f"{args.instrument}_runner.py")).is_file():
        problems.append("selected runner is unavailable")
    snapshot = experiment_snapshot(args.instrument, provider_config)
    oracle_payload = {}
    if RUNNER.is_file() and SUBSET.is_dir():
        try:
            oracle_payload, oracle_problems = oracle_preflight(report_dir / "oracle-preflight.json", task_family=family)
            problems.extend(oracle_problems)
        except (OSError, ValueError, subprocess.SubprocessError) as exc:
            problems.append(f"oracle preflight could not complete: {type(exc).__name__}")
    if experiment_snapshot(args.instrument, provider_config) != snapshot:
        problems.append("experiment identity changed during oracle preflight")
    if args.repeats < MIN_REPEATS:
        problems.append(f"repeat protocol requires at least {MIN_REPEATS} runs")
    if args.instrument not in ("runtime", "coding"):
        problems.append(f"{source_qa.VERSION} requires the runtime instrument; the Python agent runner has no equivalent telemetry/answer contract")
    gate_report = {
        "status": "BLOCKED" if problems else "READY_TO_MEASURE",
        "model": args.model, "provider": args.provider, "instrument": args.instrument,
        "task_family": family,
        "repeats": args.repeats, "mode": args.mode, "provider_calls_made": 0,
        "provider_config": str(provider_config), "credential_env": args.credential_env,
        "workers": args.workers,
        "score": None, "baseline_accepted": False, "blockers": problems,
        "oracle_evidence": "oracle-preflight.json" if oracle_payload else None,
        "experiment_snapshot": snapshot,
        "admission": oracle_payload.get("admission"),
    }
    (report_dir / "preflight.json").write_text(json.dumps(gate_report, indent=2) + "\n", encoding="utf-8")
    if problems:
        print("REFUSING TO SPEND -- fix these first:\n")
        for p in problems:
            print(f"  - {p}")
        print(f"[p15] gate evidence -> {report_dir / 'preflight.json'}")
        return 1

    baseline_dir = BASELINES / campaign
    baseline_dir.mkdir(parents=True, exist_ok=False)
    REPORTS.mkdir(parents=True, exist_ok=True)
    stem = f"p15-{args.instrument}-{args.model.replace('/', '_')}"

    identity = {
        "what": f"P1.5 baseline -- {INSTRUMENTS[args.instrument]['label']}",
        "model": args.model,
        "provider": args.provider,
        "instrument": args.instrument,
        "runtime_profile": "python-pure-function-repair" if family == "coding-repair" else "source-qa-read-only",
        "repeats": args.repeats,
        "mode": args.mode,
        # Parallelism is part of the identity, not an operational detail: two
        # runs at different worker counts are two conditions, and a reader must
        # be able to refuse to compare them.
        "workers": args.workers,
        "harness_sha256": sha256_file(RUNNER),
        "runner_sha256": sha256_file(BENCH / "runner" / INSTRUMENTS[args.instrument].get("runner", f"{args.instrument}_runner.py")),
        "subset_manifest_sha256": sha256_file(MANIFEST),
        "provider_config": provider_config.relative_to(REPO).as_posix()
        if provider_config.is_relative_to(REPO) else str(provider_config),
        "provider_config_sha256": sha256_file(provider_config),
        # NAME only. This script checks presence and never reads the value.
        "credential_env": args.credential_env,
        # Only the runtime instrument has a policy at all: it drives `wind`,
        # which reads the workspace's config/policy.toml. The `agent` instrument
        # is a Python tool loop with no wind process and no policy broker, so
        # naming one there would be a claim about a file nothing reads. Recorded
        # by name AND digest because it changes what the number MEANS: mutation
        # is ALLOW rather than ASK, so no task can die WAITING_APPROVAL. Every
        # hard deny is unchanged, and the measured agent still cannot read the
        # repository it was copied out of. A reader who skipped this field would
        # take a benchmark-policy score for a shipped-config one.
        "policy_config": (
            "config/policy.bench.toml"
            if INSTRUMENTS[args.instrument]["needs_bench_policy"]
            else None
        ),
        "policy_config_sha256": (
            sha256_file(BENCH_POLICY)
            if INSTRUMENTS[args.instrument]["needs_bench_policy"]
            else None
        ),
        "policy_is_shipped_config": False if INSTRUMENTS[args.instrument]["needs_bench_policy"] else None,
        "git_commit": git("rev-parse", "HEAD"),
        "git_dirty": bool(git("status", "--porcelain")),
        "wind_exe": {
            p.name: {"size": p.stat().st_size, "mtime_ns": p.stat().st_mtime_ns,
                     "sha256": sha256_file(p)}
            for p in [REPO / "target" / "debug" / "wind.exe"] if p.is_file()
        },
        "subset": json.loads(MANIFEST.read_text(encoding="utf-8")),
        "measured_at": dt.datetime.now(dt.timezone.utc).isoformat(),
        "verdict_label": "PRELIMINARY",
        "experiment_snapshot": gate_report["experiment_snapshot"],
        "admission": gate_report["admission"],
        "answer_contract_version": contract_version,
        "task_family": family,
        "measurement_scope": "Python pure-function repair through WindAgent; not production repo/editor parity" if family == "coding-repair" else "source identifier QA through the WindAgent runtime, not general code repair",
        "why_preliminary": (
            f"N={sum(1 for d in SUBSET.iterdir() if (d / 'task.toml').is_file())} binary tasks "
            f"on one model, repeated {args.repeats}x. "
            "The roadmap states N>=30 is a COVERAGE floor, not a statistical-power guarantee, "
            "and forbids a strong conclusion from small-n differences. Nothing here licenses "
            "comparing this model against another on a margin the interval cannot separate."
        ),
    }
    (baseline_dir / f"{stem}-identity.json").write_text(
        json.dumps(identity, indent=2) + "\n", encoding="utf-8"
    )
    print(f"[p15] identity pinned -> {baseline_dir / f'{stem}-identity.json'}")

    if args.dry_run:
        print("[p15] --dry-run: preflight passed and the identity pin is written.")
        print("[p15] No provider call was made. Remove --dry-run to measure.")
        return 0

    runs: list[dict] = []
    for i in range(1, args.repeats + 1):
        # Repeats measure one arm; the artifact filename identifies the repeat.
        arm = f"{args.arm_prefix}-{args.instrument}"
        out_path = baseline_dir / f"{stem}-r{i}.json"
        if experiment_snapshot(args.instrument, provider_config) != identity["experiment_snapshot"]:
            runs.append({"_refused": f"{arm}: experiment identity changed before run"})
            break
        print(f"[p15] run {i}/{args.repeats} arm={arm} workers={args.workers} ...")
        payload = run_once(args.instrument, args.model, args.provider, out_path, arm, args.mode,
                           provider_config=provider_config, credential_env=args.credential_env,
                           workers=args.workers)
        if payload.get("_refused"):
            print(f"[p15]   REFUSED: {payload['_refused']}")
            runs.append(payload)
            break
        ok, why = promote(payload, args.instrument, arm)
        if experiment_snapshot(args.instrument, provider_config) != identity["experiment_snapshot"]:
            why.append("experiment identity changed during run")
            ok = False
        if not ok:
            payload["_refused"] = f"{arm}: " + "; ".join(why)
        suite = payload.get("agent") or {}
        print(
            f"[p15]   solved={sum(1 for t in suite.get('per_task', []) if t.get('passed'))}"
            f"/{len(suite.get('per_task', []))}"
            f" coverage={suite.get('coverage')} score={suite.get('score')}"
            f" {'PROMOTABLE' if ok else 'NOT PROMOTABLE'}"
        )
        for p in why:
            print(f"[p15]     - {p}")
        runs.append(payload)
        if not ok:
            # An external or harness failure is not permission to spend two more runs.
            break

    summary = summarise(runs, args.instrument)
    summary["identity"] = identity
    summary["refused_runs"] = [r["_refused"] for r in runs if r.get("_refused")]
    summary["baseline_accepted"] = summary["meets_repeat_protocol"] and not summary["refused_runs"]
    summary["status"] = "PRELIMINARY" if summary["baseline_accepted"] else "BLOCKED"
    summary_path = report_dir / f"{stem}-summary.json"
    summary_path.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")

    print(f"\n[p15] summary -> {summary_path}")
    print(f"[p15] pooled  : {summary['pooled_solved']}/{summary['pooled_n']}"
          f" = {summary['pooled_rate']}"
          + (f"  wilson95={summary['pooled_wilson95']}" if summary["pooled_wilson95"] else ""))
    print(f"[p15] spread  : {summary['run_rate_spread']} across {summary['run_count']} run(s)")
    print(f"[p15] verdict : {summary['status']}")
    if not summary["all_runs_agree_on_task_set"] and summary["run_count"] > 1:
        print("[p15] NOTE: runs disagree on WHICH tasks passed, not just on the rate.")
    return 0 if summary["baseline_accepted"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
