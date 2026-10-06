#!/usr/bin/env python3
"""Measure the agent through the real runtime, not around it.

WHAT THIS IS FOR
----------------
`agent_runner.py` measures a model reading this repository's source through two
tools this file wrote: `grep` and `read_file`. That is a real number, but it is
a number about a harness, not about WindAgent. The thing under test in P1.4 is
the agent RUNTIME -- its tool dispatch, its policy gate, its turn loop, its
state store -- so the instrument has to be the runtime itself.

So this runner shells out to `target/debug/wind.exe` and calls
`wind --json run "<prompt>" --workspace <dir>`, and grades what that runtime
actually did. Every model call, every tool call and every refusal in the run
belongs to the runtime, not to this file. This file provisions a workspace,
invokes the binary, reads the answer back out of the runtime's own state store,
and grades it against the fixture. It does not reimplement any of it.

WHY THE ANSWER COMES OUT OF THE STATE DB AND NOT OFF STDOUT
-----------------------------------------------------------
The runtime's JSON report is a summary of the turn: `model_calls`,
`tool_calls`, `duration_ms`, `turn_id`, `outcome`. It deliberately does not
carry the answer text. `apps/cli/src/commands/tooling.rs:182-187` returns the report before the
`TextDelta` events reach the caller, and `response_commit.rs:296-318` persists
the assistant blocks to the state store instead. That is a defensible product
decision -- the machine mode is a receipt, not a transcript -- but it means a
runner that grades from stdout would grade an empty string and score every task
zero. The answer is read from `<workspace>/.wind/state/wind.db`, table
`turn_messages`, column `blocks_json`.

THE FOUR WAYS A NUMBER LIKE THIS LIES
--------------------------------------
1. Reading the answer from the wrong turn. A workspace accumulates turns, and
   `ordinal` restarts at 0 in each one, so `ordinal = 2` is ambiguous across
   turns -- on a two-run workspace it matches a row from each. `read_answer()`
   scopes every read to the `turn_id` this run's own stdout reported. The
   contract test demonstrates the collision rather than asserting it.

2. Treating "nothing happened" as "the model was wrong". An unconfigured
   workspace, an approval prompt, a cancelled turn and a runtime that failed
   are all conditions where no answer exists. Each is named by `classify()`,
   each exits NON_MEASUREMENT_EXIT with NOTHING on stdout. `passed: false` is
   emitted only after a verdict was genuinely extracted and genuinely did not
   name what the fixture asks for.

3. Grading a task whose answer is not declared. Three fixtures (evolution,
   unity, unreal) name no `expected` value. Scoring them would report a miss
   for a question this runner cannot tell the difference between right and
   wrong. They are refused, not scored.

4. Calling this something it is not. `score_kind` is NOT
   `local_deterministic_pass_rate`: that string means "no model was involved",
   and borrowing it would relabel a model measurement as a plumbing test. The
   numbers here are also NOT comparable with `agent_runner.py`'s -- that runner
   exposes 2 tools, a `wind run` gets the `coder` profile's
   `fs.read, fs.write, process.exec, git.read`. Different instrument, different
   units. See check_runtime_runner.py, which is what proves this file works.

WHAT THIS REFUSES TO DO
-----------------------
It does not rebuild `wind.exe`. If the binary is absent the run exits 3 and
prints nothing; it never falls back to a Python reimplementation, because a
reimplementation would measure the reimplementation. The `(size, mtime_ns)` of
the binary is recorded in every verdict so that `check_run_agreement.py` can
refuse to average across two builds -- see run_bench.py:1617-1630.

Stdlib only, like the harness. `tomllib` needs CPython >= 3.11.

USAGE: the harness pipes a JSON payload on stdin (run_bench.py:1616) and reads
one JSON object from the child's entire stdout (run_bench.py:1699). Nothing may
be printed there but that object.

This file previously claimed that "everything else goes to stderr". It does not,
and the correction matters rather than tidies. `capture_output=True`
(run_bench.py:1617) PIPES stderr instead of letting it through; the harness then
keeps only the last 500 characters of it, and only on the failure path
(run_bench.py:1635). So stderr is a diagnostic tail on an ERROR row, not a
channel that reaches a human. Writing to it is still correct -- it is how a
diagnostic reaches the artifact -- but it will never appear on a console.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import sqlite3
import stat
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

# The harness kills the child at 600s (run_bench.py:1566). Staying under it
# means this runner's own timeout fires first and can be named, instead of the
# child vanishing mid-write and leaving a half-parsed stdout behind.
WIND_TIMEOUT_S = 540

# Any non-zero exit is booked by the harness as ERROR (run_bench.py:1575-1585),
# coverage falls below 1.0, and the harness then refuses to emit a score at all
# (run_bench.py:1673-1686). That is the intended outcome: a broken run yields no
# number. It is NOT a zero.
NON_MEASUREMENT_EXIT = 3

# wind's own exit codes (apps/cli/src/lib.rs:21-29), named so a reader does not
# have to hold them in their head.
EXIT_INVALID = 2
EXIT_APPROVAL_PENDING = 11
EXIT_CANCELLED = 12
EXIT_CONFLICT = 14

# `text-basic` returns "Hello from WindAgent" and nothing else. Any other named
# scenario exists to be driven by a test, not to be a benchmark answer.
DEFAULT_SCENARIO = "text-basic"
SCENARIO_ENV = "WIND_BENCH_SCENARIO"

# Points at a providers.toml that names a REAL provider, and is copied over the
# workspace's own config by provision(). Unset (the default) keeps the scripted
# replay, which is what the offline guards drive.
#
# The path is the whole mechanism, and that is deliberate: the config itself is
# where the credential belongs as an `env://NAME` REFERENCE. This runner never
# reads, requires, copies or logs a key -- so selecting a live provider cannot
# turn a path in an env var into a secret in this file or in stdout.
PROVIDER_CONFIG_ENV = "WIND_BENCH_PROVIDER_CONFIG"

# Points at a policy.toml to install over the measured workspace's own copy.
# Unset (the default) leaves the repository's `config/policy.toml` in place,
# which is what the offline guards drive.
#
# This exists because `default_mutation = "ASK"` in the shipped policy cannot be
# satisfied from a benchmark: `wind run` has no approval-granting flag
# (apps/cli/src/lib.rs:132-146), so an ASK is unreachable from the CLI and the
# turn exits 11 -> WAITING_APPROVAL -> booked as ERROR. Four of thirty P1.5 tasks
# died that way before any answer was scored.
#
# The shipped policy is NOT loosened for this. `ASK` on mutation is a correct
# boundary and the wrong thing to edit: an unattended benchmark is not a user
# who stopped watching, and a policy that says "ask" must keep saying it for
# everyone who is actually there. What changes is only WHICH policy the throwaway
# measurement workspace is given, and the benchmark's own policy is declared in
# the run identity so the number is never read as a shipped-config measurement.
#
# Same path-not-secret discipline as PROVIDER_CONFIG_ENV above: the variable
# names a file, and this runner never reads, logs or embeds its contents.
POLICY_CONFIG_ENV = "WIND_BENCH_POLICY_CONFIG"

# status strings on the report, and the outcome arms. `outcome` is
# POLYMORPHIC: Completed{..} and Failed{..} are objects, Cancelled is a bare
# string. Subscripting it without a type check is a TypeError at best and a
# silent default at worst.
STATUS_NOT_CONFIGURED = "NOT_CONFIGURED"
OUTCOME_CANCELLED = "Cancelled"

REQUIRED_REPORT_KEYS = ("turn_id", "outcome", "model_calls", "tool_calls", "duration_ms")


class MalformedReport(Exception):
    """The stdout was not a report this runner is willing to grade.

    Raised rather than returned as None so that a caller cannot accidentally
    treat "unparseable" as "parsed, and the model did badly".
    """


def log(message: str) -> None:
    print(f"[runtime_runner] {message}", file=sys.stderr, flush=True)


# --------------------------------------------------------------------------
# locating the repository and the binary
# --------------------------------------------------------------------------


def find_repo_root() -> Path:
    """The repository root, found from this file rather than from the cwd.

    The harness spawns the agent command without a `cwd=` (run_bench.py:1561-1567),
    so the inherited working directory is wherever the operator happened to be.
    Two marker files that only co-exist at the root are the search key.
    """
    for candidate in [Path(__file__).resolve().parent, *Path(__file__).resolve().parents]:
        if (candidate / "evaluation" / "bench" / "run_bench.py").is_file() and (
            candidate / "apps" / "cli" / "Cargo.toml"
        ).is_file():
            return candidate
    raise FileNotFoundError(
        "no ancestor of this file holds both evaluation/bench/run_bench.py and "
        "apps/cli/Cargo.toml; refusing to guess a repository root"
    )


def wind_exe(repo: Path) -> Path:
    """The prebuilt CLI binary. Absent is a refusal, never a fallback."""
    exe = repo / "target" / "debug" / "wind.exe"
    if not exe.is_file():
        exe = repo / "target" / "debug" / "wind"
    if not exe.is_file():
        raise FileNotFoundError(
            f"{exe} does not exist. This runner measures the real runtime and has no "
            f"Python reimplementation to fall back on; build it first."
        )
    return exe


def binary_record(exe: Path) -> dict:
    """Identify WHICH build produced a number.

    The harness hashes only itself (run_bench.py:242), so a rebuild of the
    measured binary changes nothing it records. Two runs of different builds
    would otherwise be indistinguishable, and averaging them would produce a
    number that describes neither.
    """
    info = exe.stat()
    return {
        "target": "wind",
        "exe": str(exe),
        "size": info.st_size,
        "mtime_ns": info.st_mtime_ns,
    }


# --------------------------------------------------------------------------
# the fixture
# --------------------------------------------------------------------------


def crate_dirs(repo: Path) -> dict[str, list[str]]:
    """Map crate name -> the directories that declare it.

    A fixture names `wind-session`, not a path, and one name can be declared by
    more than one Cargo.toml (a vendored copy, a spike). All of them are copied;
    a task whose answer lives in the second copy would otherwise be unreadable.
    """
    index: dict[str, list[str]] = {}
    for manifest in subprocess.run(
        ["git", "ls-files", "*Cargo.toml"], cwd=repo, capture_output=True, text=True, check=True
    ).stdout.split():
        try:
            with open(repo / manifest, "rb") as handle:
                name = tomllib.load(handle).get("package", {}).get("name")
        except (OSError, tomllib.TOMLDecodeError):
            continue
        if name:
            index.setdefault(name, []).append(str(Path(manifest).parent).replace("\\", "/"))
    return index


def asked_for(task: dict) -> list[str]:
    """The identifiers this fixture asks the agent to name.

    Read from `[scenarios].expected` and from nothing else.

    NOT `answers_in()`. That function over- and under-harvests in BOTH
    directions, measured on this repository: for `security` it returns 9
    strings where the fixture asks for 2, and for `memory` it returns 1 where
    the fixture asks for 3 (it misses `DEPRECATED` and `REVOKED` because
    `answers_in` only harvests values under a fixed key allowlist when it
    reaches a dict, and harvests every bare string otherwise --
    audit_oracle_grounding.py:106-117, where the allowlist at :106-110 is dead
    code). Grading against a 9-item list makes a correct answer score zero;
    grading against a 1-item list lets an incomplete answer score one. Both are
    wrong in opposite directions and neither is repairable from here.

    The duplicate is over `expected`, so a fixture naming the same identifier
    in two scenarios is asked once.
    """
    asked: list[str] = []
    for scenario in (task.get("scenarios") or {}).values():
        if isinstance(scenario, dict) and isinstance(scenario.get("expected"), str):
            value = scenario["expected"].strip()
            if value and value not in asked:
                asked.append(value)
    return sorted(asked)


def load_task(repo: Path, domain: str) -> dict:
    """Read one fixture. A missing or malformed fixture is a refusal."""
    base = repo / "evaluation" / "tasks" / domain
    task_file = base / "task.toml"
    if not task_file.is_file():
        raise FileNotFoundError(f"no task.toml for domain {domain!r} at {task_file}")
    with open(task_file, "rb") as handle:
        task = tomllib.load(handle)
    oracle_file = base / str((task.get("fixture") or {}).get("oracle") or "oracle.json")
    oracle = {}
    if oracle_file.is_file():
        with open(oracle_file, encoding="utf-8") as handle:
            oracle = json.load(handle)
    asked = asked_for(task)
    source_crates = [(task.get("fixture") or {}).get("crate") or ""]
    if os.environ.get("WIND_BENCH_SOURCE_QA") == "1":
        sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
        from source_qa import contract
        spec = contract(domain)
        if not spec or spec["status"] != "VALID":
            raise ValueError(f"{domain}: no VALID source-QA contract")
        asked = list(spec["expected"])
        source_crates = list(spec["source_crates"])
    return {
        "domain": domain,
        "prompt": (task.get("prompt") or task.get("title") or "").strip(),
        "asked": asked,
        # An empty `asked` is not a task with nothing to grade -- it is a task
        # this runner cannot tell right from wrong on. See asked_for().
        "ungradeable": not asked,
        "crate": (task.get("fixture") or {}).get("crate") or "",
        "source_crates": source_crates,
        "oracle_answers": sorted(
            v for v in (oracle.get("verdicts") or {}).values() if isinstance(v, str)
        ),
    }


# --------------------------------------------------------------------------
# workspace provisioning
# --------------------------------------------------------------------------

# The runtime must not be able to read the answer key. `wind` refuses a path
# outside the workspace (config/policy.toml:9, hard_deny_outside_workspace), so
# a workspace holding only `config/` and one crate's sources cannot reach
# evaluation/tasks/<domain>/oracle.json even in principle.
SOURCE_SUFFIX = ".rs"


def set_scenario(workspace: Path, scenario: str) -> None:
    """Point the scripted provider at one named scenario.

    A textual substitution rather than a re-serialisation: toml.dump() would
    discard every comment in the file, and those comments are the only record
    of what the config is for. The line is required to exist -- if the config
    layout ever changes, this must fail loudly rather than silently leave the
    previous scenario in place and report it under a new name.
    """
    providers = workspace / "config" / "providers.toml"
    text = providers.read_text(encoding="utf-8")
    updated, count = re.subn(r'(?m)^(scenario\s*=\s*")[^"]*(")', rf"\g<1>{scenario}\g<2>", text)
    if count != 1:
        raise ValueError(
            f"expected exactly one scenario assignment in {providers}, found {count}; "
            f"refusing to guess which provider to retarget"
        )
    providers.write_text(updated, encoding="utf-8")


def copy_crate_source(repo: Path, workspace: Path, crate: str, index: dict[str, list[str]]) -> int:
    """Copy a crate's tracked .rs subtree into the workspace.

    Enumerated through `git ls-files` so the copy is the tracked source and not
    whatever happens to be in the working tree, and so nothing under target/
    can be dragged in. Returns the number of files copied.
    """
    directories = index.get(crate, [])
    if not directories:
        raise FileNotFoundError(f"no Cargo.toml declares a crate named {crate!r}")
    tracked = subprocess.run(
        ["git", "ls-files", "*.rs"], cwd=repo, capture_output=True, text=True, check=True
    ).stdout.split()
    wanted = [f for f in tracked if any(f.startswith(d + "/") for d in directories)]
    for relative in wanted:
        destination = workspace / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(repo / relative, destination)
    return len(wanted)


def provision(
    workspace: Path,
    repo: Path,
    task: dict,
    scenario: str,
    index: dict[str, list[str]],
    live_provider_config: Path | None = None,
    benchmark_policy: Path | None = None,
) -> int:
    """Build a workspace this runtime will accept.

    Asserts `config/wind.toml` exists BEFORE anything is run: a workspace that
    would be refused as NOT_CONFIGURED costs a process spawn to discover, and
    the refusal would read as a runtime problem rather than a setup mistake.

    `live_provider_config` is how a real model gets measured at all. Without it
    this function copies the repository's own `config/providers.toml`, which
    ships `agent.model = "scripted/main"` with `provider = "scripted"` -- a
    canned string, no model, so every number produced under it is a runtime-path
    number and `provider_measured_a_model()` correctly reports False. That is
    the right default: the scripted path is what the offline CI suite drives,
    and silently substituting a paid endpoint into it would put network calls
    inside a guard that documents itself as making none.

    Given a path, that file REPLACES the copied `providers.toml` and the
    scenario retarget is skipped, because a live config names a provider rather
    than a scenario and `set_scenario()` would fail loudly on the missing line.
    The credential stays a reference (`env://...`) inside that file; this
    function never reads, writes or logs a secret.

    `benchmark_policy` REPLACES the copied `policy.toml`, which the runtime reads
    from the workspace root (composition/tooling.rs:110-113) -- so the workspace
    copy is the one that governs and this is the only place a benchmark policy
    can enter. It is independent of `live_provider_config`: a scripted run may
    want a benchmark policy, a live run may not, and coupling them would force
    one decision to imply the other.

    Both replacements are LAST, after the glob. The shipped files are copied in
    first on purpose -- a missing config is a setup mistake worth failing on
    loudly, whereas an override is a deliberate substitution of a file that is
    demonstrably there.
    """
    config = workspace / "config"
    config.mkdir(parents=True, exist_ok=True)
    copied_config = 0
    for manifest in sorted((repo / "config").glob("*.toml")):
        shutil.copy2(manifest, config / manifest.name)
        copied_config += 1
    if copied_config == 0:
        raise FileNotFoundError(f"no *.toml configuration found in {repo / 'config'}")
    if live_provider_config is None:
        set_scenario(workspace, scenario)
    else:
        source = Path(live_provider_config)
        if not source.is_file():
            raise FileNotFoundError(f"live provider config not found: {source}")
        shutil.copy2(source, config / "providers.toml")
        log(f"installed a live provider config from {source.name}")
    if benchmark_policy is not None:
        policy = Path(benchmark_policy)
        if not policy.is_file():
            raise FileNotFoundError(f"benchmark policy not found: {policy}")
        shutil.copy2(policy, config / "policy.toml")
        log(f"installed a benchmark policy from {policy.name}")
    if not (config / "wind.toml").is_file():
        raise FileNotFoundError(f"{config / 'wind.toml'} is missing after copying config/")
    if os.environ.get("WIND_BENCH_SOURCE_QA") == "1":
        # Source QA requires inspection, not a process or a workspace change.
        # The product pipeline enforces this setting even for forged calls.
        tools = config / "tools.toml"
        with tools.open("a", encoding="utf-8") as handle:
            handle.write('\nread_only = true\n')
        agents = config / "agents.toml"
        agents.write_text(
            'default = "coder"\n[coder]\n'
            'instruction = "Answer source questions from files you inspect. '
            'Use repository_tree, grep_text, read_file or read_files to find and '
            'read the implementation before answering. These are in-process '
            'read tools; do not use shell commands. Cite source paths and name '
            'the exact identifiers relevant to the question. grep_text matches '
            'literal text, not regex. For recursive Rust search omit glob or '
            'use **/*.rs; *.rs only matches workspace-root files. Use at most '
            'four tool calls per response. If a query returns no matches, '
            'check its glob and inspect a relevant file instead of issuing '
            'many variations of the same search. After sufficient '
            'evidence, give a concise final answer instead of repeating searches."\n'
            'capabilities = ["fs.read"]\n', encoding="utf-8")
    return sum(copy_crate_source(repo, workspace, crate, index)
               for crate in task.get("source_crates", [task["crate"]]))


# --------------------------------------------------------------------------
# running the runtime
# --------------------------------------------------------------------------


def run_wind(exe: Path, workspace: Path, prompt: str, timeout_s: int = WIND_TIMEOUT_S) -> tuple:
    """Invoke the real runtime. Returns (rc, stdout, stderr, timed_out).

    stdout and stderr are BYTES, decoded here rather than by `text=True`.
    `text=True` decodes with the locale encoding, which on this machine is
    cp1252 -- and a locale that cannot decode the child's bytes raises inside
    subprocess instead of producing a report to classify.

    `timed_out` is returned separately because our own kill and wind's own
    failure are indistinguishable from the exit code alone: a child this
    process terminated has no report, and neither has one that died. Both are
    non-measurements, but only one of them is our fault, and a reader
    diagnosing a slow machine needs to tell them apart.
    """
    argv = [str(exe), "--json", "run", prompt, "--workspace", str(workspace)]
    log(f"invoking: {exe.name} --json run <prompt> --workspace <ws> (timeout {timeout_s}s)")
    try:
        proc = subprocess.run(argv, capture_output=True, timeout=timeout_s)
    except subprocess.TimeoutExpired as expired:
        return (
            124,
            (expired.stdout or b"").decode("utf-8", errors="replace"),
            (expired.stderr or b"").decode("utf-8", errors="replace"),
            True,
        )
    return (
        proc.returncode,
        proc.stdout.decode("utf-8", errors="replace"),
        proc.stderr.decode("utf-8", errors="replace"),
        False,
    )


def parse_stdout(stdout: str) -> dict | None:
    """The lenient read: json.loads over the ENTIRE stdout, or None.

    Lenient because `classify()` has to be able to look at a report that is
    NOT a measurement -- NOT_CONFIGURED carries `status` and no `turn_id`, and
    naming that requires seeing it.
    """
    text = stdout.strip()
    if not text:
        return None
    try:
        parsed = json.loads(text)
    except json.JSONDecodeError:
        return None
    return parsed if isinstance(parsed, dict) else None


def check_report(report: dict) -> None:
    """Raise MalformedReport unless `report` is one this runner will grade.

    Type-checks `outcome` before anything subscripts it. `outcome` is
    polymorphic in the runtime's own output: `Cancelled` is a bare string on a
    real turn (`--cancel-after-ms` produces it at exit 12), while Completed and
    Failed are objects. `report.get("outcome", {})` on a string returns the
    string, and `.get("Completed")` on that raises -- a crash inside a helper
    reads as a broken runner rather than as a cancelled turn, which is the
    reading that sends an operator to the wrong file.
    """
    missing = [key for key in REQUIRED_REPORT_KEYS if key not in report]
    if missing:
        raise MalformedReport(f"report is missing {missing}")
    outcome = report["outcome"]
    if not isinstance(outcome, dict):
        raise MalformedReport(
            f"outcome is {type(outcome).__name__} ({outcome!r}), not an object; "
            f"this runner grades only a completed or failed turn"
        )
    if "Completed" not in outcome and "Failed" not in outcome:
        raise MalformedReport(f"outcome carries no Completed or Failed arm: {outcome!r}")


def outcome_arm(report: dict) -> str:
    """The name of the arm `outcome` is carrying: "Completed" or "Failed".

    `outcome` is POLYMORPHIC (see STATUS_NOT_CONFIGURED above): the two arms are
    objects and Cancelled is a bare string. Subscripting it without the type
    check is a TypeError on a cancelled turn, which this function exists to
    survive -- the caller is recording which arm it graded, and a turn that was
    cancelled never reaches grading at all, so an unknown arm must still name
    itself rather than raise while building a log line.

    check_report() has already refused anything that is not a Completed/Failed
    dict by the time main() calls this, so the dict branch is the live one; the
    str() fallback is for the arm names of a report read without check_report.
    """
    outcome = report.get("outcome")
    if isinstance(outcome, dict):
        return next(iter(outcome), "Unknown")
    return str(outcome)


def not_a_solve(report: dict, passed: bool, why: str) -> tuple[bool, str, bool]:
    """Demote a PASS on a turn the runtime declared Failed. -> (passed, why, failed).

    A Failed turn whose leftover text happens to contain the expected value is
    not a solve, and the score is `runtime_path_pass_rate` -- the path did not run
    to completion. This is the difference between "the model said the answer" and
    "the model solved the task"; collapsing the two would let a runtime that
    fails half its turns still report a pass rate.

    Only reachable because classify() now grades Failed turns at all, so this
    case is new. It has to be here rather than in main() because it is the one
    place where grading a failed turn could turn into an INFLATED score, and an
    inflated score is the failure this whole file exists to prevent.

    A Completed turn is untouched: it passes on the text, as before. The reason
    keeps the grading reason in it, because "the answer matched" is the fact a
    reader needs to explain the FAIL.
    """
    failed = "Failed" in (report.get("outcome") or {})
    if not (failed and passed):
        return passed, why, failed
    reason = report["outcome"]["Failed"].get("reason", "")
    return (
        False,
        f"the turn ended Failed ({reason}); its text matched the expected value ({why}) "
        f"but a turn that did not complete is not a solve",
        True,
    )


def read_report(stdout: str) -> dict:
    """The strict read: a report this runner is willing to GRADE.

    Raises MalformedReport rather than returning None, so a caller cannot
    accidentally treat "unparseable" as "parsed, and the model did badly".
    """
    parsed = parse_stdout(stdout)
    if parsed is None:
        raise MalformedReport("stdout is empty or is not a JSON object")
    check_report(parsed)
    return parsed


def classify(rc: int, report: dict | None, stderr: str, timed_out: bool = False,
             diagnostics: dict | None = None) -> tuple:
    """Name every way this run failed to measure. Returns (measured, reason).

    `measured` is True when the caller may proceed to grading. Every False names
    a condition this function can prove leaves no answer, and NONE of them may
    become `passed`.

    `measured=True` does NOT mean the turn succeeded: a Failed outcome can carry
    text and is graded (normally FAIL). `reason` is then a note about HOW the turn
    ended, not a refusal, and the caller logs it. The last gate on "is there an
    answer" is `read_answer` on the state store, which main() applies after this
    function returns -- see the OUTCOME_FAILED arm for why the split is here.

    (measured, reason) rather than (verdict_or_None, reason): a verdict is not
    knowable here, because `passed` needs an answer and the answer only exists
    once it has been read out of the state store. Returning None for "no
    verdict" and None for "cannot grade yet" would make the two indistinguishable
    at the call site, which is how a non-measurement becomes a `false`.

    Ordered so the most specific diagnosis wins: a NOT_CONFIGURED run also
    exits 2, and reporting it as "invalid arguments" would name the wrong cause
    for a problem that is fixed by copying config/.
    """
    if timed_out:
        return False, f"HARNESS_TIMEOUT: this runner killed wind after its own timeout, rc={rc}"
    if report is not None and report.get("status") == STATUS_NOT_CONFIGURED:
        return False, f"NOT_CONFIGURED: {report.get('message', '')}".strip()
    if rc == EXIT_APPROVAL_PENDING:
        return False, "WAITING_APPROVAL: the turn needs an approval this runner does not grant"
    if report is not None and report.get("outcome") == OUTCOME_CANCELLED:
        return False, f"CANCELLED: outcome is the bare string {OUTCOME_CANCELLED!r} at rc={rc}"
    if rc == EXIT_CONFLICT:
        return False, "CONFLICT: the runtime reported a resource conflict"
    if report is None:
        tail = stderr.strip().splitlines()[-1][:160] if stderr.strip() else "(no stderr)"
        return False, f"MALFORMED_REPORT: no JSON on stdout at rc={rc}; stderr tail: {tail}"
    try:
        check_report(report)
    except MalformedReport as exc:
        return False, f"MALFORMED_REPORT: {exc}"
    if "Failed" in report["outcome"]:
        attempts = (diagnostics or {}).get("model_attempts") or []
        last = attempts[-1] if attempts else {}
        if last.get("outcome") == "failure" and last.get("error_kind") in {
            "RATE_LIMIT", "SERVICE_UNAVAILABLE", "TIMEOUT", "TRANSPORT",
        }:
            # Partial assistant text cannot turn an external outage into an agent FAIL.
            return False, f"BLOCKED_EXTERNAL: terminal provider failure {last['error_kind']}"
        # rc 70 usually accompanies this, but the outcome is the fact and the
        # code is only the symptom.
        #
        # A Failed turn is NOT automatically a non-measurement, and refusing it
        # here is what made P1.5 unmeasurable. The runtime gives up on the LOOP
        # -- budget exhausted, stream interrupted, no verification plan -- but the
        # model may well have written its answer before it gave up, and
        # `read_answer` reads that text whatever the outcome was. Refusing on the
        # outcome alone threw that text away: 13 of 30 tasks errored, coverage
        # fell below 1.0, and `run_bench.py` then emitted score=None for the whole
        # suite rather than a low score.
        #
        # Whether text exists to grade is a question about the DATABASE, and this
        # function holds no handle on the workspace, so it does not pretend to
        # answer it. It returns measured=True and main() settles it one step
        # later: a Failed turn with no assistant row still exits NON_MEASUREMENT
        # at the `status != OK` branch. A turn that produced nothing is therefore
        # still not a measurement -- it just stops being refused for a reason that
        # had nothing to do with the absence of an answer.
        #
        # The reason rides along so main() can log that a Failed turn was graded
        # rather than passed over. A reader comparing two runs must be able to
        # see WHICH failures were measured and which were thrown away, because
        # those two populations are not interchangeable.
        detail = report["outcome"]["Failed"].get("reason", "")
        return True, f"OUTCOME_FAILED_GRADED: {detail}".strip()
    if rc != 0:
        return False, f"OUTCOME_ABORTED: rc={rc} with a Completed outcome"
    return True, ""


# --------------------------------------------------------------------------
# reading the answer back out of the runtime's own state store
# --------------------------------------------------------------------------

NO_ASSISTANT_ROW = "NO_ASSISTANT_ROW"
NO_TEXT_BLOCK = "NO_TEXT_BLOCK"
EMPTY_TEXT = "EMPTY_TEXT"
OK = "OK"


def db_uri(workspace: Path) -> str:
    """A READ-ONLY SQLite URI for the runtime's state store.

    `mode=ro`, never `immutable=1`. The runtime leaves a live `-wal` sidecar
    beside the database after a run (measured: 330 KB next to a 580 KB
    wind.db). `immutable=1` tells SQLite the file cannot change, so it skips
    reading the WAL and serves whatever is in the main file -- silently, and
    with no error, which is the dangerous shape: it would return a plausible
    older transcript instead of the turn that just ran. This machine's
    SQLite rejects the mode outright (`no such access mode`), so the failure
    here would be a crash rather than a wrong answer; that is luck, not a
    property to rely on.
    """
    database = (workspace / ".wind" / "state" / "wind.db").as_posix()
    return f"file:{database}?mode=ro"


def read_answer(workspace: Path, turn_id: str) -> tuple:
    """The assistant text for ONE turn. Returns (text_or_None, status).

    Every read is scoped to `turn_id`, and `turn_id` must come from THIS run's
    own stdout. Two runs against one workspace collide on `ordinal`, which
    restarts at 0 in each turn, so a read keyed on ordinal alone matches rows
    from both -- and the contract test reproduces exactly that.

    The three empty cases are distinguished because they are different facts:
    no assistant row at all is a missing commit; rows whose blocks are all `[]`
    are a turn that produced no prose (a tool-call-only turn looks like this);
    a text block whose text is "" is a provider that returned nothing.
    """
    connection = sqlite3.connect(db_uri(workspace), uri=True)
    try:
        rows = connection.execute(
            "SELECT blocks_json FROM turn_messages WHERE turn_id=? AND role='assistant' "
            "ORDER BY rowid DESC",
            (turn_id,),
        ).fetchall()
    except sqlite3.Error as exc:
        raise MalformedReport(f"could not read the state store: {exc}") from exc
    finally:
        connection.close()

    if not rows:
        return None, NO_ASSISTANT_ROW
    saw_text_block = False
    pieces: list[str] = []
    for (raw,) in rows:
        try:
            blocks = json.loads(raw) if raw else []
        except json.JSONDecodeError:
            continue
        if not isinstance(blocks, list):
            continue
        for block in blocks:
            # Only text. A tool_call block carries a path and an argument, and
            # concatenating those would let a turn that merely NAMED the answer
            # in a tool argument score as having answered it.
            if isinstance(block, dict) and block.get("type") == "text":
                saw_text_block = True
                pieces.append(str(block.get("text") or ""))
    answer = "".join(pieces).strip()
    if not answer:
        return None, (EMPTY_TEXT if saw_text_block else NO_TEXT_BLOCK)
    return answer, OK


def read_answer_unscoped(workspace: Path) -> tuple:
    """The assistant text with NO turn filter at all.

    Present ONLY so the contract test can demonstrate the collision this file
    avoids. It is not on any grading path and it is not a second way to read an
    answer -- if it were, the scoping would be optional and eventually skipped.

    Returns the FIRST assistant row by ordinal, which is the shape a naive
    reader gets: `ordinal` restarts at 0 in every turn, so on a workspace that
    has run twice, this returns the earlier turn's prose and hands it to
    whoever asked for the later one.
    """
    connection = sqlite3.connect(db_uri(workspace), uri=True)
    try:
        row = connection.execute(
            "SELECT turn_id, blocks_json FROM turn_messages WHERE role='assistant' "
            "ORDER BY ordinal ASC, rowid ASC LIMIT 1"
        ).fetchone()
    finally:
        connection.close()
    if row is None:
        return None, NO_ASSISTANT_ROW
    turn_id, raw = row
    try:
        blocks = json.loads(raw) if raw else []
    except json.JSONDecodeError:
        blocks = []
    pieces = [
        str(block.get("text") or "")
        for block in (blocks if isinstance(blocks, list) else [])
        if isinstance(block, dict) and block.get("type") == "text"
    ]
    answer = "".join(pieces).strip()
    return (answer or None), (OK if answer else NO_TEXT_BLOCK)


# --------------------------------------------------------------------------
# grading
# --------------------------------------------------------------------------

# How far back a negation can reach and still disqualify a named token. Small
# on purpose: a window measured in sentences turns one "not" in a preamble into
# a veto over the whole answer, which would be a different false negative.
NEGATION_WINDOW = 60

NEGATION_PATTERNS = (
    r"\bnot\b",
    r"\bn't\b",
    r"\bnever\b",
    r"\bno\b",
    r"\bnone\b",
    r"\bnor\b",
    r"\bcannot\b",
    r"\bunable\b",
    r"\bfails?\b",
    r"\bfailed\b",
    r"\bfailure\b",
    r"\bwrong\b",
    r"\bincorrect\b",
    r"\bexcludes?\b",
    r"\bexcluded\b",
    r"\bwithout\b",
    r"\brather than\b",
    r"\binstead of\b",
    r"\bun(?:like|expected)\b",
    r"\bis not\b",
    r"\bare not\b",
    r"\bwas not\b",
)


def _negated(text: str, start: int) -> bool:
    """Is the token beginning at `start` under a negation in its own clause?

    The search is clipped to the enclosing clause -- the text since the nearest
    sentence boundary, comma, semicolon or newline -- and capped at
    NEGATION_WINDOW characters. Both limits are load-bearing: a whole-document
    search would let one "not" in a preamble disqualify an identifier the model
    correctly named later, which is its own kind of wrong answer.
    """
    prefix = text[max(0, start - NEGATION_WINDOW) : start].lower()
    cut = max(prefix.rfind(c) for c in (".", ",", ";", "\n", "!", "?"))
    if cut != -1:
        prefix = prefix[cut + 1 :]
    return any(re.search(pattern, prefix) for pattern in NEGATION_PATTERNS)


def grade(answer: str, asked: list[str]) -> tuple:
    """Does the runtime's answer name what the fixture asks for?

    Host-side, on the fixture. The runtime never grades itself and the model
    never grades itself: `passed` here is computed by the thing that holds the
    answer key, from text the agent had no route to.

    ALL of `asked` is required. A fixture naming seven failure modes is asking
    about all seven, and accepting any one of them would let a run pass by
    naming the easiest.

    Comparison accepts `SnapshotLoad::Valid`, `snapshot_load::valid` and the
    bare variant `Valid`, so a run that answers the short form still counts.

    A match must be a WHOLE token and must not sit under a negation. The first
    version flattened both sides to [a-z0-9] and tested `substring in string`,
    which had measured false passes. Two of them:

        grade("The value is not SnapshotLoad::Valid, I am not sure.",
              ["SnapshotLoad::Valid"])   -> PASS  (an outright denial)
        grade("The loop terminates and is bounded.", ["bounded"])  -> PASS

    Naming what an answer DENIES is not naming it. A grader that cannot tell
    those apart inflates every score it touches -- the same defect as the
    hardcoded `is_model_measurement` this file used to emit: a number that looks
    better than the run earned. See _negated().

    KNOWN LIMIT, stated rather than papered over: a token can be standalone and
    un-negated and still be ordinary prose rather than the identifier --
    "The argument was invalid." names `INVALID` by the rule above. Telling
    "I return INVALID" from "the argument was invalid" needs a model or a typed
    answer channel; this is host-side string grading, so that class of false
    pass survives. What is fixed here is the class that flatters the score
    outright, which is denial.
    """
    if not asked:
        return False, "UNGRADEABLE: the fixture declares no expected value"
    lowered = answer.lower()
    missing: list[str] = []
    for want in asked:
        variants = [
            variant
            for variant in (want, want.split("::")[-1], want.rsplit(".", 1)[-1])
            if variant
        ]
        # (?<![a-z0-9]) / (?![a-z0-9]) make it a token, not a substring.
        found = any(
            any(not _negated(answer, m.start()) for m in re.finditer(
                rf"(?<![a-z0-9]){re.escape(variant.lower())}(?![a-z0-9])", lowered
            ))
            for variant in variants
        )
        if not found:
            missing.append(want)
    if missing:
        return False, f"did not name: {', '.join(missing[:4])}"
    return True, f"named all {len(asked)} expected identifier(s)"


# --------------------------------------------------------------------------
# output
# --------------------------------------------------------------------------


def provider_measured_a_model(workspace: Path) -> tuple[bool, str]:
    """Did the run actually put a request in front of a model? Read it off disk.

    This was a hardcoded `True`, and it was WRONG for every run this runner can
    make today. `wind` reads `config/providers.toml`, which ships
    `agent.model = "scripted/main"` with `provider = "scripted"`. A scripted
    provider replays a canned string; no model is called, so no number derived
    from it is a model measurement. Emitting `True` there is precisely the
    failure `run_bench.py:1994-2012` exists to prevent -- a reader who trusts
    the flag would quote a scripted replay as evidence about a model.

    Read from the PROVISIONED workspace rather than the repo, because the
    workspace copy is the one `wind` actually opened. If the config cannot be
    read, or names no instance, the answer is False: an unreadable config is
    not evidence of a model, and fail-closed is the correct direction for a
    field whose only job is to stop a number being over-claimed.
    """
    config = workspace / "config" / "providers.toml"
    try:
        with open(config, "rb") as handle:
            parsed = tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError) as exc:
        return False, f"unreadable provider config at {config} ({type(exc).__name__})"

    model = str((parsed.get("agent") or {}).get("model") or "")
    instances = parsed.get("instance") or []
    if isinstance(instances, dict):  # [[instance]] always parses to a list
        instances = [instances]
    instances = [i for i in instances if isinstance(i, dict)]

    # Match on the instance's own `model` first, then on `id`. The shipped
    # config pairs `agent.model = "scripted/main"` with `id = "scripted-main"`,
    # which share no spelling -- keying on `id` alone fails to resolve the
    # repository's OWN config, and a version that did that returned False with
    # the note "no [[instance]] resolves", i.e. right answer, wrong reason, and
    # a real live config it could not parse would be quietly reported the same
    # way. Prefer the field that actually carries the model identity.
    def matches(instance: dict) -> bool:
        if not model:
            return True
        instance_model = str(instance.get("model") or "")
        name = str(instance.get("id") or "")
        return instance_model == model or name == model or model.endswith("/" + name)

    for instance in instances:
        if not matches(instance):
            continue
        provider = str(instance.get("provider") or "")
        protocol = str(instance.get("protocol") or "")
        if provider == "scripted" or protocol == "scripted" or model.startswith("scripted/"):
            return False, (
                f"provider={provider!r} protocol={protocol!r} model={model!r} -- a scripted "
                "provider replays a fixed string, so this run measured the harness, not a model"
            )
        return True, f"provider={provider!r} model={model!r}"

    # Unresolved is NOT the same as scripted, and the two must not share a
    # verdict. Say which it is, so a reader can tell "we looked and it was a
    # replay" from "we could not tell" -- the second is a config bug and the
    # first is a fact about the run.
    return False, (
        f"UNDECIDED: no [[instance]] in {config} matches agent.model={model!r} "
        f"(config declares {sorted(str(i.get('id')) for i in instances)}); this is a "
        "config-shape change, NOT a finding that no model was called"
    )


def turn_diagnostics(workspace: Path, turn_id: str) -> dict:
    """Retain turn-scoped outcomes without arguments, credentials or bodies."""
    queries = {
        "model_attempts": ("SELECT a.request_id, a.request_attempt, a.outcome, a.error_kind, "
                           "a.failure_phase, a.latency_ms FROM model_request_attempts a "
                           "JOIN model_requests r ON r.request_id=a.request_id "
                           "WHERE r.turn_id=? ORDER BY a.recorded_at_ms, a.request_attempt"),
        "tool_calls": ("SELECT call_id, request_id, tool_name, status FROM model_tool_calls "
                       "WHERE turn_id=? ORDER BY created_at, rowid"),
        "tool_receipts": ("SELECT o.tool_call_id, o.tool_id, o.arguments_hash, o.state, "
                          "o.error_code, o.error_message_safe, r.execution_outcome, r.effect_status "
                          "FROM tool_operations o LEFT JOIN tool_results r "
                          "ON r.operation_id=o.operation_id WHERE o.turn_id=? "
                          "ORDER BY o.created_at, o.rowid"),
    }
    diagnostics = {"turn_id": turn_id}
    try:
        connection = sqlite3.connect(db_uri(workspace), uri=True)
        connection.row_factory = sqlite3.Row
        try:
            for key, query in queries.items():
                try:
                    diagnostics[key] = [dict(row) for row in connection.execute(query, (turn_id,))]
                except sqlite3.Error:
                    diagnostics[key] = None
        finally:
            connection.close()
    except sqlite3.Error:
        diagnostics["status"] = "UNAVAILABLE"
    return diagnostics


def request_metrics(workspace: Path, turn_id: str) -> dict:
    """Read physical attempts for this turn before its isolated DB is removed.

    Missing telemetry is unknown, never zero. Each workspace runs one turn;
    joining through model_requests still prevents unrelated rows being counted.
    No response bodies, tool arguments or credentials leave the database here.
    """
    try:
        connection = sqlite3.connect(db_uri(workspace), uri=True)
        try:
            rows = connection.execute(
                "SELECT a.provider_id, a.model_id, a.latency_ms, a.cost_usd, "
                "a.input_tokens, a.output_tokens, a.outcome FROM model_request_attempts a "
                "JOIN model_requests r ON r.request_id = a.request_id "
                "WHERE r.turn_id = ?", (turn_id,),
            ).fetchall()
        finally:
            connection.close()
    except sqlite3.Error:
        return {"actual_model_request_count": None, "successful_model_request_count": None, "cost_usd": None,
                "request_latency_ms": None, "usage_source": "UNAVAILABLE"}
    live = [r for r in rows if r[0] != "scripted" and not r[1].startswith("scripted/")]
    return {
        "actual_model_request_count": len(live),
        "successful_model_request_count": sum(r[6] == "success" for r in live),
        "cost_usd": sum(r[3] for r in live) if live and all(r[3] is not None for r in live) else None,
        "request_latency_ms": [r[2] for r in live],
        "input_tokens": sum(r[4] for r in live) if live and all(r[4] is not None for r in live) else None,
        "output_tokens": sum(r[5] for r in live) if live and all(r[5] is not None for r in live) else None,
        "usage_source": "model_request_attempts joined to turn-scoped model_requests",
    }


def empty_budget_failure(report: dict, status: str, metrics: dict, real_model: bool) -> bool:
    """A real tool-only turn that exhausts its call budget is an agent failure.

    Transport errors, empty provider text, absent assistant rows and missing
    telemetry remain non-measurements. Match the runtime's budget reason and
    counter together, not arbitrary model prose containing the word budget.
    """
    if status != NO_TEXT_BLOCK or real_model is not True:
        return False
    success = metrics.get("successful_model_request_count")
    total = metrics.get("actual_model_request_count")
    if type(success) is not int or type(total) is not int or not 0 < success <= total:
        return False
    reason = (report.get("outcome", {}).get("Failed") or {}).get("reason", "")
    match = re.fullmatch(
        r"(tool|model) call budget (?:exhausted without progress|ceiling reached) "
        r"at (\d+)/(\d+) \((?:ceiling|soft limit) (\d+)\)", reason,
    )
    if not match:
        return False
    counter = report.get("tool_calls" if match[1] == "tool" else "model_calls")
    return type(counter) is int and counter == int(match[2]) and counter >= int(match[3]) > 0


def emit(verdict: dict) -> int:
    """The ONLY write to stdout, and it is pure ASCII.

    `ensure_ascii=True` is not cosmetic. This machine's default stdout
    encoding is cp1252, which cannot encode the non-ASCII characters a task
    title or a fixture path can carry; the interpreter raises UnicodeEncodeError
    at the write, AFTER the verdict object has been built and graded, and the
    whole measurement is lost to a character in a reason string. Escaping
    non-ASCII keeps the bytes representable under any encoding and still parses
    back to the identical object.
    """
    sys.stdout.write(json.dumps(verdict, ensure_ascii=True))
    sys.stdout.flush()
    return 0


def cleanup(workspace: Path) -> None:
    """Remove a scratch workspace, tolerating a file the runtime still holds.

    `ignore_errors` alone is not enough on Windows: a locked file raises and
    the whole tree is left behind, so the onerror handler clears the read-only
    bit and retries. These are scratch directories under TEMP; leaving one
    behind per task would fill the temp volume over a suite run.
    """

    def force_remove(func, path, _exc_info):
        try:
            os.chmod(path, stat.S_IWRITE)
            func(path)
        except OSError:
            pass

    shutil.rmtree(workspace, onerror=force_remove)


def make_workspace() -> Path:
    return Path(tempfile.mkdtemp(prefix="wind-runtime-bench-"))


def scenario() -> str:
    return os.environ.get(SCENARIO_ENV) or DEFAULT_SCENARIO


def live_provider_config() -> Path | None:
    """The providers.toml to install instead of the repo's scripted one.

    Empty string is treated as unset rather than as an empty path: a blank var
    is far more often a shell that expanded an unset variable than an intent to
    name "the file with no name", and treating it as unset keeps the default
    scripted path instead of failing the run on a typo.
    """
    raw = (os.environ.get(PROVIDER_CONFIG_ENV) or "").strip()
    return Path(raw) if raw else None


def benchmark_policy_config() -> Path | None:
    """The policy.toml to install instead of the repo's shipped one.

    Blank-as-unset for the same reason `live_provider_config` does it: an unset
    variable that a shell expanded must fall back to the default rather than
    fail the run on a path named by nothing.
    """
    raw = (os.environ.get(POLICY_CONFIG_ENV) or "").strip()
    return Path(raw) if raw else None


def main() -> int:
    try:
        payload = json.loads(sys.stdin.read() or "{}")
    except json.JSONDecodeError as exc:
        log(f"the harness payload is not JSON ({exc}); no measurement was attempted")
        return NON_MEASUREMENT_EXIT

    try:
        repo = find_repo_root()
        task = load_task(repo, payload["domain"])
        exe = wind_exe(repo)
    except (FileNotFoundError, KeyError, OSError, ValueError, tomllib.TOMLDecodeError) as exc:
        log(f"REFUSING, and printing nothing: {exc}")
        return NON_MEASUREMENT_EXIT

    if task["ungradeable"]:
        log(
            f"REFUSING domain {task['domain']!r}: the fixture declares no expected value, so "
            f"a wrong answer and a right one are indistinguishable. Scoring it would report a "
            f"failure this runner cannot justify."
        )
        return NON_MEASUREMENT_EXIT
    if not task["prompt"]:
        log(f"REFUSING domain {task['domain']!r}: the fixture carries no prompt")
        return NON_MEASUREMENT_EXIT

    index = crate_dirs(repo)
    name = scenario()
    live = live_provider_config()
    policy = benchmark_policy_config()
    workspace = make_workspace()
    try:
        try:
            copied = provision(workspace, repo, task, name, index, live, policy)
        except (FileNotFoundError, ValueError, OSError) as exc:
            log(f"REFUSING, and printing nothing: could not provision a workspace: {exc}")
            return NON_MEASUREMENT_EXIT
        # Name the file, never its contents: the file is where a credential
        # REFERENCE lives, and a log line is the wrong place to learn one.
        log(
            f"{task['domain']}: scenario={name} workspace={workspace} ({copied} source files) "
            f"provider_config={'live:' + live.name if live else 'scripted (repo config)'}"
        )
        # Named in the log as well as in the run identity, because this changes
        # what the number MEANS: a benchmark-policy score is not a score under
        # the policy a user would actually run with, and a reader who never saw
        # this line would have no way to know.
        if policy:
            log(f"policy={policy.name} (benchmark policy; NOT the shipped config/policy.toml)")

        rc, stdout, stderr, timed_out = run_wind(exe, workspace, task["prompt"])
        report = parse_stdout(stdout)
        diagnostics = (turn_diagnostics(workspace, str(report["turn_id"]))
                       if isinstance(report, dict) and report.get("turn_id") else {})
        # ERROR remains a non-measurement. Retain its receipt on stderr, which
        # the harness extracts separately without counting a usable verdict.
        print("WIND_BENCH_DIAGNOSTICS=" + json.dumps(diagnostics), file=sys.stderr)
        measured, reason = classify(rc, report, stderr, timed_out, diagnostics=diagnostics)
        if not measured:
            log(f"NOT A MEASUREMENT -- {reason}")
            return NON_MEASUREMENT_EXIT
        if reason:
            # measured=True with a note is the Failed-but-gradable case. Logged
            # so a reader can tell a graded failure from a clean pass, and so a
            # run that suddenly has no errors is not mistaken for a run that
            # suddenly got better.
            log(f"measuring a turn that did not complete -- {reason}")

        graded = read_report(stdout)
        log(f"turn {graded['turn_id']}: {graded['outcome']}")
        metrics = request_metrics(workspace, graded["turn_id"])
        measured_by_a_model, provider_note = provider_measured_a_model(workspace)
        answer, status = read_answer(workspace, graded["turn_id"])
        if status != OK:
            if not empty_budget_failure(graded, status, metrics, measured_by_a_model):
                log(f"NOT A MEASUREMENT -- {status} for turn {graded['turn_id']}; request metrics={json.dumps(metrics)}")
                return NON_MEASUREMENT_EXIT
            answer = ""
            log("measuring an agent budget failure with committed tool-only responses")

        passed, why = grade(answer, task["asked"])
        passed, why, failed_on_purpose = not_a_solve(graded, passed, why)
        log(f"{'PASS' if passed else 'FAIL'} -- {why}")
        log(f"         answer was {answer[:160]!r}")
        log(f"         is_model_measurement={measured_by_a_model} -- {provider_note}")
        return emit(
            {
                "passed": passed,
                "reason": why,
                "answer": answer,
                "diagnostics": diagnostics,
                "score_kind": "runtime_path_pass_rate",
                # Carried so a scored FAIL is not silently merged with a scored
                # PASS on a turn that ran to completion: the two populations
                # answer different questions and the summary counts them apart.
                "turn_outcome": outcome_arm(graded),
                "turn_failed_reason": (
                    str(graded["outcome"]["Failed"].get("reason", ""))
                    if failed_on_purpose
                    else None
                ),
                # Derived from the provider config `wind` actually opened, not
                # asserted. See provider_measured_a_model(): with the shipped
                # `scripted` provider this is False and the score describes the
                # runtime path only.
                "is_model_measurement": measured_by_a_model,
                "provider_note": provider_note,
                "metrics": {**metrics,
                            "duration_ms": graded.get("duration_ms"),
                            "tool_calls": graded.get("tool_calls")},
                "binaries": [binary_record(exe)],
            }
        )
    finally:
        cleanup(workspace)


if __name__ == "__main__":
    sys.exit(main())
