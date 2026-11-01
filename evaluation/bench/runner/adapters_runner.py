#!/usr/bin/env python3
"""Agent-suite runner that measures `wind-adapters` WITHOUT cargo and WITHOUT a provider.

What this is
------------
`run_bench.py` stage 3 shells out to `--agent-cmd` once per task, writes a JSON
payload on stdin, and parses the child's ENTIRE stdout with `json.loads`
(run_bench.py:1551-1588). This module is that child.

It answers a different question than "is the model good?". It runs the
ALREADY-BUILT `wind-adapters` test binaries and reports whether every test in
this task's assigned slice passed. No network call happens anywhere in this
file; there is no HTTP client and no credential read.

THE NUMBER IS NOT A MODEL SCORE. `run_bench.py` calls the result `score` and
`pass_rate` (run_bench.py:1694-1695) because it has no vocabulary for "a local
deterministic suite was executed". Read it as: **local deterministic pass rate
of a prebuilt binary slice**. See RUNNER.md section "Score này đo cái gì".

Anti-fraud properties this file is built to preserve
---------------------------------------------------
1. **No oracle access.** The oracle is the answer key. This runner never opens
   `oracle.json` or any file under `evaluation/tasks/`. It reads only the
   payload on stdin and cargo's own depfiles under `target/debug/deps`. The
   pass/fail it reports is produced by executing test binaries, not by
   comparing against an expected verdict.
2. **A dead call is not a measurement.** If no target in the slice could be
   run, this process exits NON-ZERO and prints NO verdict object, so
   `run_bench.py` records an ERROR and does not increment
   `provider_calls_made` (run_bench.py:1575-1599). That is what keeps
   "measured nothing" from being rendered as a 0.0 that reads like a real
   failure.
3. **A stale binary is a failure, not a pass.** A binary older than the crate
   sources it was built from measures code that no longer exists. That is
   reported as an error, never as a green slice.
4. **Only the verdict reaches stdout.** See EMISSION below.

Stdout contract
---------------
`run_bench.py` does `json.loads(proc.stdout)` on the whole stream
(run_bench.py:2157). One stray `print` anywhere on stdout turns every task into
an ERROR and collapses the run to NOT_RUN. Therefore: everything else --
progress, per-target output, warnings -- goes to stderr, and a per-task
evidence record is written to disk under `--evidence-dir`.

EMISSION is the single place stdout is written. If you add output, add it to
stderr, not stdout.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import time
import tomllib
from pathlib import Path
from typing import Any

# Cargo names build artifacts `<target>-<16 hex>.exe`. The depfile carries the
# same stem, which is the authoritative target name.
CARGO_HASH_SUFFIX = re.compile(r"-[0-9a-f]{16}$")

# Only crates whose sources are under this path are measured. A depfile that
# merely mentions "wind-adapters" as a transitive dependency of something else
# must not drag that other crate's suite into this measurement.
ADAPTERS_PATH_MARKER = os.path.join("adapters", "wind-adapters")

# Where the crate's integration-test sources live, derived from the marker above
# so the two cannot drift apart.
ADAPTERS_TESTS_DIR = Path("infrastructure") / ADAPTERS_PATH_MARKER / "tests"

# Parsed out of libtest's own summary line, e.g.
#   "test result: ok. 8 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; ..."
LIBTEST_SUMMARY = re.compile(
    r"test result:\s*(?P<status>ok|FAILED)\.\s*"
    r"(?P<passed>\d+)\s+passed;\s*"
    r"(?P<failed>\d+)\s+failed;\s*"
    r"(?P<ignored>\d+)\s+ignored"
)

# Per-target wall-clock ceiling. The whole slice must fit inside the harness's
# own 600 s per-task timeout (run_bench.py:2114) with room to spare, so this is
# deliberately well under that: `p21_acceptance` alone measured 182.82 s.
TARGET_TIMEOUT_S = 420


class RunnerError(Exception):
    """The slice could not be measured. Never a pass; never a silent zero."""


def log(message: str) -> None:
    """All human-facing chatter. stderr, never stdout -- see EMISSION."""
    print(f"[adapters-runner] {message}", file=sys.stderr, flush=True)


# --------------------------------------------------------------------------
# payload
# --------------------------------------------------------------------------


def read_payload() -> dict[str, Any]:
    """Read the harness payload from stdin.

    The harness passes `json.dumps(payload)` (run_bench.py:1579) with default
    `ensure_ascii=True`, so the bytes arriving here are pure ASCII even when a
    task title carries non-Latin text. Decoding as UTF-8 is therefore safe, and
    it is the right choice regardless: it is a superset of ASCII, so it also
    survives a caller that does NOT set ensure_ascii.
    """
    raw = sys.stdin.read()
    if not raw.strip():
        raise RunnerError("no payload on stdin; the harness writes one JSON object per task")
    try:
        payload = json.loads(raw)
    except json.JSONDecodeError as exc:
        raise RunnerError(f"stdin is not valid JSON: {exc}") from exc
    if not isinstance(payload, dict):
        raise RunnerError(f"payload must be a JSON object, got {type(payload).__name__}")
    return payload


# --------------------------------------------------------------------------
# target discovery
# --------------------------------------------------------------------------


def find_repo_root(start: Path) -> Path:
    for candidate in [start, *start.parents]:
        if (candidate / "Cargo.toml").is_file() and (candidate / "evaluation").is_dir():
            return candidate
    raise RunnerError(f"repo root not found above {start}")


def _source_alive(name: str, depfile_text: str, tests_dir: Path | None) -> bool:
    r"""False only when this is an integration test target whose source is gone.

    Deleting a test file does not delete what cargo already built:
    `target/debug/deps/<name>-<hash>.{d,exe,pdb}` survive, and a depfile-based
    scan cannot tell those from a live target. Counting one adds a target that
    is no longer part of the suite, which shifts the whole task -> target
    partition and moves the red task without any code changing.

    An integration test target names its own source in its depfile, so that is
    what identifies one; lib / bench / example targets do not appear under
    `tests\` and are always kept. If `tests_dir` cannot be located we keep
    everything -- dropping targets on a guess would be the worse failure.
    """
    if tests_dir is None:
        return True
    normalised = depfile_text.replace("/", os.sep)
    if f"tests{os.sep}{name}.rs" not in normalised:
        return True
    return (tests_dir / f"{name}.rs").is_file() or (tests_dir / name / "main.rs").is_file()


def adapters_targets(deps_dir: Path, repo_root: Path | None = None) -> dict[str, Path]:
    """Map cargo target name -> newest prebuilt .exe for the `wind-adapters` crate.

    Discovery is by depfile: cargo writes `target/debug/deps/<target>-<hash>.d`
    for every test target it builds, and the depfile stem gives the target name
    back exactly. Two traps this avoids:

    * Parsing the depfile BODY for a source path is wrong on Windows. The first
      line is `D:\\...\\foo.d: <sources>`; splitting on `:` yields the drive
      letter, not a path. The stem has no such problem.
    * Two `<target>-<hash>` pairs exist for several targets here (different
      feature sets / profiles). Newest-wins picks the most recent build; ties
      break on name so the choice is deterministic.
    """
    if not deps_dir.is_dir():
        raise RunnerError(
            f"{deps_dir} does not exist. This runner never builds: run "
            f"`cargo test -p wind-adapters --no-run` on a machine that may take "
            f"the build lock first, then re-run this."
        )

    newest: dict[str, tuple[float, str, Path]] = {}
    tests_dir: Path | None = None
    if repo_root is not None:
        candidate = repo_root / ADAPTERS_TESTS_DIR
        if candidate.is_dir():
            tests_dir = candidate
        else:
            log(
                f"WARNING: {candidate} not found; keeping every prebuilt target "
                "because a dead-target filter cannot be applied safely"
            )

    for depfile in deps_dir.glob("*.d"):
        try:
            text = depfile.read_text(encoding="utf-8", errors="replace")
        except OSError:
            continue
        # The depfile body lists this target's own sources. Requiring the
        # crate's own path here is what keeps the selection scoped to
        # wind-adapters rather than to every crate that depends on it.
        if ADAPTERS_PATH_MARKER not in text.replace("/", os.sep):
            continue
        exe = deps_dir / f"{depfile.stem}.exe"
        if not exe.is_file():
            continue
        name = CARGO_HASH_SUFFIX.sub("", depfile.stem)
        if not _source_alive(name, text, tests_dir):
            log(
                f"skipping dead target {name!r}: its test source was deleted but "
                f"{depfile.stem}.exe is still in {deps_dir.name}; counting it "
                "would shift the task->target partition"
            )
            continue
        key = (exe.stat().st_mtime, exe.name, exe)
        if name not in newest or key[:2] > newest[name][:2]:
            newest[name] = key
    return {name: exe for name, (_, _, exe) in newest.items()}


def discover_task_ids(tasks_dir: Path) -> list[str]:
    """List every task id the harness will invoke, in the harness's own order.

    The partition must be a pure function of the task POPULATION, not of the
    one task this invocation happens to be handed: the runner is called once per
    task in separate processes, so two invocations that each guessed a slice
    from their own id would cover different targets and the run would measure
    the crate twice over.

    `run_bench.py` builds that population from `sorted(tasks_dir.glob("*/task.toml"))`
    and reads `task_id` out of each file (run_bench.py:297, 340). This mirrors
    that exactly: sorted glob, then the same key. If the two ever disagree, the
    partition silently shifts -- so a task id this function cannot find is an
    error rather than a guess.

    Only `task.toml` is read. `oracle.json` is never opened: it is the answer
    key, and a runner that consults it would be grading itself against its own
    answers.
    """
    if not tasks_dir.is_dir():
        raise RunnerError(f"tasks dir not found: {tasks_dir}")
    task_ids: list[str] = []
    for task_toml in sorted(tasks_dir.glob("*/task.toml")):
        try:
            parsed = tomllib.loads(task_toml.read_bytes().decode("utf-8"))
        except (OSError, UnicodeDecodeError, tomllib.TOMLDecodeError) as exc:
            raise RunnerError(f"unreadable task fixture {task_toml}: {exc}") from exc
        task_id = parsed.get("task_id")
        if not isinstance(task_id, str) or not task_id:
            raise RunnerError(f"{task_toml}: no task_id declared")
        task_ids.append(task_id)
    if not task_ids:
        raise RunnerError(f"no task.toml under {tasks_dir}; nothing to measure")
    return task_ids


def newest_crate_input(crate_dir: Path) -> tuple[float, Path]:
    """Newest mtime among EVERY `.rs` in the crate, plus the manifest.

    This is the conservative bound. It is not the one used in the normal path --
    see [`newest_shared_input`] -- but it is the fallback whenever a target's
    own depfile cannot be read, so weakening the fast path can never leave the
    guard weaker than this.
    """
    inputs = [p for p in crate_dir.rglob("*.rs") if p.is_file()]
    manifest = crate_dir / "Cargo.toml"
    if manifest.is_file():
        inputs.append(manifest)
    if not inputs:
        raise RunnerError(f"no Rust sources under {crate_dir}")
    newest = max((p.stat().st_mtime, p) for p in inputs)
    return newest


def newest_shared_input(crate_dir: Path) -> tuple[float, Path]:
    """Newest mtime among inputs every test target in this crate was built from.

    A test binary older than the sources it was built from reports on code that
    is no longer in the tree. Running it anyway would produce a confident,
    well-formed, wrong number -- the exact failure mode this whole phase exists
    to prevent -- so staleness is an error, not a pass.

    Two scopes, not one, because neither alone is correct:

    * `src/` is shared: every integration test links the crate, so an edit
      anywhere under it invalidates every binary. It is NOT in the per-target
      depfile (cargo writes only the target's own test source there), so a
      depfile-only check would silently stop catching production edits -- the
      most important thing this guard does.
    * `tests/` is not shared: `p21_acceptance` does not include
      `windows_sandbox.rs`, and its depfile proves it. Comparing it against a
      sibling test's mtime forced a full 34-target rebuild after every edit to
      any test file, and refused to measure binaries that were perfectly fresh.
    """
    src = crate_dir / "src"
    inputs = [p for p in src.rglob("*.rs") if p.is_file()] if src.is_dir() else []
    manifest = crate_dir / "Cargo.toml"
    if manifest.is_file():
        inputs.append(manifest)
    if not inputs:
        # No `src/` tree to reason about: fall back rather than assume freshness.
        return newest_crate_input(crate_dir)
    return max((p.stat().st_mtime, p) for p in inputs)


def staleness_bound(
    exe: Path, crate_dir: Path, repo_root: Path, shared: tuple[float, Path]
) -> tuple[float, Path, str]:
    """The (mtime, path, scope) `exe` must postdate, or its own mtime if fresh.

    Kept separate from `run` so it can be tested directly. A guard that can only
    be reached by running a whole benchmark is a guard nobody exercises.
    """
    own = depfile_sources(exe, repo_root)
    if own is None:
        mtime, path = newest_crate_input(crate_dir)
        return mtime, path, "crate-wide fallback (depfile unreadable)"
    own_newest = max((p.stat().st_mtime, p) for p in own)
    if own_newest[0] > shared[0]:
        return own_newest[0], own_newest[1], "own depfile"
    return shared[0], shared[1], "shared src/ + manifest"


def depfile_sources(exe: Path, repo_root: Path) -> list[Path] | None:
    """Sources cargo recorded for this exact target, or None if unknowable.

    None means "cannot tell", and the caller must fall back to the conservative
    crate-wide bound. Returning None is never the same as returning []: an
    empty list would be read as "this target depends on nothing", which is
    exactly the wrong inference to act on.
    """
    depfile = exe.with_suffix(".d")
    try:
        text = depfile.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return None
    # The body starts after the FIRST `.d:` -- paths here are Windows and full
    # of colons, so splitting on `:` would yield the drive letter, not a path.
    marker = text.find(".d:")
    if marker < 0:
        return None
    sources: list[Path] = []
    for token in text[marker + len(".d:") :].split():
        candidate = Path(token)
        if not candidate.is_absolute():
            candidate = repo_root / candidate
        if candidate.is_file() and ADAPTERS_PATH_MARKER in str(candidate).replace("/", os.sep):
            sources.append(candidate)
    return sources or None


# --------------------------------------------------------------------------
# slice assignment
# --------------------------------------------------------------------------

# Measured wall-clock cost per cargo target, in seconds.
#
# WHY THIS IS DATA AND NOT A GUESS: the harness gives each task 600 s
# (run_bench.py:2114) and one target, `p21_acceptance`, measured 182.82 s on
# this machine. A partition that ignored cost could stack three heavy targets
# into one task and time the whole run out. Costs were measured with one
# sequential run per target, `--test-threads=1`; the full table is in RUNNER.md.
#
# The numbers only steer BALANCING. They never enter a verdict: `passed` is
# computed from libtest's own summary line (see run_target), so a machine three
# times slower than this one still produces a correct score, just a slower one.
# A target absent from this table is treated as expensive (SLOW_TARGET_COST_S)
# so an unmeasured new suite is never assumed cheap.
MEASURED_COST_S: dict[str, float] = {
    "p21_acceptance": 182.82,
    "p21_mutation_gate": 75.53,
    "p21_closed_loop": 74.33,
    "gateway_pipeline": 2.42,
    "tool_pipeline": 1.78,
    "planner_routing": 1.5,
    "delegation_plan": 1.06,
    "delegation_persistence": 0.84,
    "agent_cas": 0.19,
    "context_evidence": 0.0,
    "artifacts": 0.32,
    "p20_symbol_tools": 0.61,
    "code_index_rust": 0.15,
    "code_index_python": 0.14,
    "code_index_incremental": 0.36,
    "sqlite_bootstrap": 0.30,
    "workspace_registry": 0.01,
    "wind_adapters": 0.11,
}
SLOW_TARGET_COST_S = 60.0


def target_cost(name: str) -> float:
    return MEASURED_COST_S.get(name, SLOW_TARGET_COST_S)


def plan_partition(
    task_ids: list[str], available: set[str]
) -> dict[str, list[str]]:
    """Deal every cargo target to exactly one task, heaviest first.

    The harness calls the runner once per task and there is no way to ask it
    for "all tasks at once", so the crate's suite has to be cut into one piece
    per task. Three properties matter, and all three are checked below:

    * COMPLETE -- every discovered target lands in exactly one slice, so the
      task verdicts jointly cover the whole crate instead of an arbitrary
      subset. A target left out would be a test that silently never runs.
    * DISJOINT -- no target runs twice, so the total work is the suite's cost
      and nothing is double-counted in the evidence.
    * BALANCED -- targets are dealt heaviest-first round-robin over tasks in
      sorted order, which keeps one 182 s target from landing on the same task
      as another expensive one.

    Determinism: with the same task population and the same target set, the
    partition is identical. It is a pure function of (task_ids, available).
    Note the corollary -- ADDING a task reshuffles the whole deal, so scores
    from two different task populations are not comparable. That is what
    `population.task_set_digest` in the harness report is for.
    """
    if not task_ids:
        raise RunnerError("the harness presented no tasks; nothing to measure")

    ordered_tasks = sorted(set(task_ids))
    ordered_targets = sorted(available, key=lambda n: (-target_cost(n), n))

    partition: dict[str, list[str]] = {task: [] for task in ordered_tasks}
    for index, target in enumerate(ordered_targets):
        partition[ordered_tasks[index % len(ordered_tasks)]].append(target)

    # Fail loudly rather than quietly reporting a score over a subset.
    covered = [t for names in partition.values() for t in names]
    if len(covered) != len(set(covered)):
        raise RunnerError("internal partition bug: a target was dealt to two tasks")
    if set(covered) != available:
        missing = sorted(available - set(covered))
        raise RunnerError(f"internal partition bug: targets never dealt: {missing}")
    empty = [t for t, names in partition.items() if not names]
    if empty:
        raise RunnerError(
            f"{len(empty)} task(s) received no target because there are fewer "
            f"cargo targets ({len(available)}) than tasks ({len(ordered_tasks)}); "
            f"those tasks cannot be measured honestly. First few: {empty[:5]}"
        )
    return partition


def resolve_partition(
    task_ids: list[str], available: set[str], task_id: str
) -> list[str]:
    """The target list this task is responsible for."""
    partition = plan_partition(task_ids, available)
    names = partition.get(task_id)
    if names is None:
        raise RunnerError(
            f"task_id {task_id!r} is not part of the measured task population "
            f"({len(task_ids)} task(s)); it cannot be assigned a slice"
        )
    return names


# --------------------------------------------------------------------------
# execution
# --------------------------------------------------------------------------


def run_target(name: str, exe: Path) -> dict[str, Any]:
    """Execute one prebuilt test binary and parse libtest's own summary line.

    The verdict is read out of the child's summary rather than inferred from
    the exit code alone: a binary killed by the OS (e.g. STATUS_DLL_INIT_FAILED
    under AppContainer) can exit non-zero without ever printing a summary, and
    that case must read as "did not measure", not as "assertion failed".
    """
    started = time.monotonic()
    try:
        proc = subprocess.run(
            [str(exe), "--test-threads=1"],
            capture_output=True,
            text=True,
            timeout=TARGET_TIMEOUT_S,
            errors="replace",
        )
    except subprocess.TimeoutExpired:
        return {
            "target": name,
            "status": "TIMEOUT",
            "ok": False,
            "measured": False,
            "detail": f"exceeded {TARGET_TIMEOUT_S}s",
            "seconds": round(time.monotonic() - started, 2),
        }
    except OSError as exc:
        return {
            "target": name,
            "status": "NOT_RUN",
            "ok": False,
            "measured": False,
            "detail": f"could not launch: {exc}",
            "seconds": round(time.monotonic() - started, 2),
        }

    elapsed = round(time.monotonic() - started, 2)
    match = None
    for line in reversed((proc.stdout or "").splitlines()):
        match = LIBTEST_SUMMARY.search(line)
        if match:
            break

    if match is None:
        # No summary line: the binary died before reporting. Treat as
        # unmeasured so it cannot be laundered into a pass or into a real 0.
        return {
            "target": name,
            "status": "NO_SUMMARY",
            "ok": False,
            "measured": False,
            "detail": f"exit {proc.returncode} without a libtest summary line",
            "stderr_tail": (proc.stderr or "")[-400:],
            "seconds": elapsed,
        }

    passed = int(match.group("passed"))
    failed = int(match.group("failed"))
    ok = match.group("status") == "ok" and proc.returncode == 0 and failed == 0
    return {
        "target": name,
        "status": "PASS" if ok else "FAIL",
        "ok": ok,
        # A summary line with zero tests is not evidence of anything. It is the
        # 0-empty case wearing a 0-real costume: `--list` can disagree with a
        # run because a stray shell glob handed libtest a filter argument.
        "measured": passed + failed > 0,
        "passed": passed,
        "failed": failed,
        "ignored": int(match.group("ignored")),
        "exit": proc.returncode,
        "seconds": elapsed,
    }


# --------------------------------------------------------------------------
# evidence
# --------------------------------------------------------------------------


def write_evidence(evidence_dir: Path | None, task_id: str, record: dict[str, Any]) -> None:
    """Persist the per-task record to disk.

    stdout carries the verdict and nothing else (see EMISSION), so the full
    record -- per-target counts, timings, the binary path that was actually
    executed -- has to land somewhere durable or it is lost. That file is also
    what makes the run auditable: the verdict says `passed`, this says why.
    """
    if evidence_dir is None:
        return
    try:
        evidence_dir.mkdir(parents=True, exist_ok=True)
        safe = re.sub(r"[^A-Za-z0-9._-]", "_", task_id)
        target = evidence_dir / f"{safe}.json"
        target.write_text(
            json.dumps(record, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
        )
    except OSError as exc:
        log(f"WARNING: could not write evidence to {evidence_dir}: {exc}")


# --------------------------------------------------------------------------
# main
# --------------------------------------------------------------------------


def run(payload: dict[str, Any], args: argparse.Namespace) -> dict[str, Any]:
    task_id = payload.get("task_id")
    if not isinstance(task_id, str) or not task_id:
        raise RunnerError(f"payload has no usable task_id: {task_id!r}")
    domain = payload.get("domain")

    repo_root = args.repo_root.resolve() if args.repo_root else find_repo_root(Path(__file__).resolve().parent)
    crate_dir = repo_root / "infrastructure" / "adapters" / "wind-adapters"
    deps_dir = args.deps_dir.resolve() if args.deps_dir else repo_root / "target" / "debug" / "deps"

    available = adapters_targets(deps_dir, repo_root)
    if not available:
        raise RunnerError(
            f"no prebuilt wind-adapters test binary found in {deps_dir}; "
            f"nothing would be measured, so no verdict is emitted"
        )

    newest_mtime, newest_path = newest_shared_input(crate_dir)
    tasks_dir = args.tasks_dir.resolve() if args.tasks_dir else repo_root / "evaluation" / "tasks"
    task_ids = discover_task_ids(tasks_dir)
    slice_names = resolve_partition(task_ids, set(available), task_id)

    log(f"task {task_id} (domain={domain}) -> {len(slice_names)} target(s): {', '.join(slice_names)}")

    records: list[dict[str, Any]] = []
    # What was actually executed, recorded rather than inferred. Two runs of
    # this harness agree on `harness_sha256` (which covers only run_bench.py) and
    # on `task_set_digest` while differing in the binaries they measured -- a
    # rebuild after a source edit changes nothing the harness hashes. Without
    # this list, `check_run_agreement.py` cannot tell a pre-fix run from a
    # post-fix one, which is the exact confusion it exists to refuse.
    measured_binaries: list[dict[str, Any]] = []
    for name in slice_names:
        exe = available[name]
        # Staleness gate. Refusing here is deliberate: a stale binary answers a
        # question about code that is gone, and answering it confidently is
        # worse than answering nothing.
        #
        # The bound is per target, not per crate: this binary must postdate both
        # the shared inputs (`src/`, the manifest) AND the sources its own
        # depfile names. A sibling test file's mtime is deliberately NOT in the
        # bound -- `p21_acceptance` does not link `windows_sandbox.rs`, and
        # refusing it on that basis cost a 34-target rebuild per edit while
        # telling us nothing. When the depfile is unreadable we fall back to the
        # whole-crate bound, so the guard is never weaker than it was.
        bound_mtime, bound_path, scope = staleness_bound(
            exe, crate_dir, repo_root, (newest_mtime, newest_path)
        )
        if exe.stat().st_mtime < bound_mtime:
            raise RunnerError(
                f"target {name} is stale [{scope}]: {exe.name} was built before "
                f"{bound_path.relative_to(repo_root).as_posix()}. Rebuild before measuring; "
                f"a stale binary would report on code that is no longer in the tree."
            )
        record = run_target(name, exe)
        record["exe"] = exe.name
        stat = exe.stat()
        measured_binaries.append(
            {"target": name, "exe": exe.name, "size": stat.st_size, "mtime_ns": stat.st_mtime_ns}
        )
        records.append(record)
        log(
            f"  {name}: {record['status']} "
            f"passed={record.get('passed', 0)} failed={record.get('failed', 0)} "
            f"{record['seconds']}s"
        )

    measured = [r for r in records if r["measured"]]
    unmeasured = [r for r in records if not r["measured"]]
    failures = [r for r in records if r["measured"] and not r["ok"]]

    evidence = {
        "task_id": task_id,
        "domain": domain,
        "score_kind": "local_deterministic_pass_rate",
        "is_model_measurement": False,
        "requires_provider": False,
        "requires_cargo": False,
        "newest_crate_input": newest_path.relative_to(repo_root).as_posix(),
        "targets_measured": len(measured),
        "targets_unmeasured": len(unmeasured),
        "targets_failed": len(failures),
        "tests_passed": sum(r.get("passed", 0) for r in records),
        "tests_failed": sum(r.get("failed", 0) for r in records),
        "binaries": sorted(measured_binaries, key=lambda b: b["target"]),
        "per_target": records,
    }

    # No target produced a real measurement -> emit nothing at all. Exiting
    # non-zero here is what stops `run_bench.py` from counting this as a call:
    # an invocation that dies is not a measurement (run_bench.py:1596-1599).
    if not measured:
        write_evidence(args.evidence_dir, task_id, evidence)
        raise RunnerError(
            f"slice for {task_id} produced 0 measured targets "
            f"({len(unmeasured)} unmeasured); no verdict is emitted because "
            f"nothing was measured"
        )

    evidence["passed"] = not failures and not unmeasured
    evidence["reason"] = (
        f"{len(measured)}/{len(records)} target(s) ran; "
        f"{len(failures)} failed, {len(unmeasured)} unmeasured"
    )
    write_evidence(args.evidence_dir, task_id, evidence)
    return evidence


def main(argv: list[str] | None = None) -> int:
    # Windows consoles do not default to a UTF-8 code page; reconfigure rather
    # than let an encode error kill the run (same defensive move as
    # run_bench.py:2106-2113).
    for stream in (sys.stdout, sys.stderr):
        try:
            stream.reconfigure(encoding="utf-8", errors="replace")
        except (AttributeError, OSError):
            pass

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo-root", type=Path, default=None)
    parser.add_argument("--deps-dir", type=Path, default=None)
    parser.add_argument(
        "--tasks-dir",
        type=Path,
        default=None,
        help="task fixture dir; only task.toml is read, never oracle.json",
    )
    parser.add_argument(
        "--evidence-dir",
        type=Path,
        default=None,
        help="directory for the per-task JSON record (stderr and stdout stay clean)",
    )
    args = parser.parse_args(argv)

    try:
        payload = read_payload()
        result = run(payload, args)
    except RunnerError as exc:
        # Deliberately NO stdout output on this path. Emitting anything at all
        # here would either be misparsed as a verdict or break the JSON parse;
        # a non-zero exit with a clean stdout is the only shape that means
        # "this invocation measured nothing" to run_bench.py.
        log(f"ERROR: {exc}")
        return 1

    # ============================ EMISSION =============================
    # The ONLY write to stdout in this file. run_bench.py parses the child's
    # entire stdout with json.loads (run_bench.py:2157), so this must be a bare
    # JSON object and nothing may follow it -- no banner, no trailing debug
    # line, no newline beyond the JSON's own. `score_kind` travels inside the
    # verdict so the "this is not a model number" label cannot be lost between
    # here and whoever reads the baseline.
    # =====================================================================
    verdict = {
        "passed": bool(result["passed"]),
        "score_kind": result["score_kind"],
        "is_model_measurement": result["is_model_measurement"],
        "targets_measured": result["targets_measured"],
        "targets_failed": result["targets_failed"],
        "tests_passed": result["tests_passed"],
        "tests_failed": result["tests_failed"],
        "reason": result["reason"],
        # Must be in the VERDICT, not only in the per-task evidence file: the
        # harness reads nothing but this object's stdout (run_bench.py:2157), so
        # an omitted key here is not "no binaries were measured" downstream --
        # it is silence, and the field it writes into reads as "did not run".
        # Provenance belongs on the one record the orchestrator actually keeps.
        "binaries": result["binaries"],
    }
    sys.stdout.write(json.dumps(verdict, ensure_ascii=True))
    sys.stdout.flush()
    return 0


if __name__ == "__main__":
    sys.exit(main())
