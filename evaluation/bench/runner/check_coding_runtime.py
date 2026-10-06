#!/usr/bin/env python3
"""Prove coding_runtime_runner.py measures a repair, before a number is quoted.

WHAT THIS GUARD IS, AND WHAT IT IS NOT
--------------------------------------
It proves the ADAPTER: that the repair fixture reaches the runtime, that the
answer is the file on disk rather than the model's prose, that every condition
leaving no artifact is a refusal instead of a zero, and that the label
`is_model_measurement` is derived from evidence rather than asserted.

It cannot prove a model's ability to repair anything, and does not pretend to.
The runtime is MOCKED here -- there is no `wind.exe`, no provider call and no
network packet -- so every number this file prints is a property of the
instrument. A guard that needed a live provider could not run in CI, and a guard
that needed a build could not run on the machine that has neither.

WHY THE RUNTIME IS MOCKED AND SAYED SO
---------------------------------------
`check_runtime_runner.py` drives the real binary and says plainly that it cannot
produce a score. The division of labour is deliberate and is not duplicated here:
that file proves the RUNTIME answers the instrument, this file proves the
INSTRUMENT asks the right questions of a fixture. Mocking `run_wind` is the only
way to reach the two halves that matter here -- a turn that completes and writes
the file, and a turn that completes and does not -- because the real runtime with
the shipped `scripted` provider always does the second, forever.

THE TWO HAZARDS A GUARD LIKE THIS ONE HAS
-----------------------------------------
1. A mock that makes the check pass. The verdict's `passed` comes from
   `coding_repair.grade`, so the guard proves the ORACLE distinguishes the seed
   from a repaired file first (the `satisficability` group), and only then uses
   that pair through `main()`. If the fixture pair were not distinguished, every
   end-to-end check after it would be measuring a constant.

2. A guard whose fixture is a fiction. `coding_repair.py` owns the fixture layout,
   not this file. The synthetic task directory written below therefore follows
   this repository's own convention (`task.toml` + `oracle.json` beside the seed,
   as `evaluation/tasks/<domain>/` does) and states plainly that the oracle module
   owns the format: if `load_contract` cannot read it, the checks go RED with the
   raised error attached rather than being skipped, because a silently skipped
   fixture is how a guard ends up green while covering nothing.

WHAT IS DELIBERATELY NOT HERE
-----------------------------
No mutation gate is disabled, no policy is loosened, no agent profile in the
repository is edited, and no `source_qa.py` line is touched. The shipped hard
denies and `default_mutation = ASK` are asserted byte-identical at the end, and
the workspace-local `agents.toml` this runner writes is parsed back and checked
for exactly `fs.read`/`fs.write`.

Run: python evaluation/bench/runner/check_coding_runtime.py
"""

from __future__ import annotations

import contextlib
import hashlib
import io
import json
import os
import shutil
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
for _candidate in (HERE.parent, HERE):
    if str(_candidate) not in sys.path:
        sys.path.insert(0, str(_candidate))

import coding_runtime_runner as cr  # noqa: E402
import runtime_runner as rr  # noqa: E402

FAILURES: list[str] = []
SKIPPED: list[str] = []
SCRATCH: list[Path] = []
WORKSPACES: list[Path] = []

# Files whose bytes must not move while this suite runs. Each one belongs to
# somebody else: the harness, the sourceQA oracle, the shipped agent profile and
# the shipped policy. A guard that quietly edited any of them would be changing
# the thing it is measuring.
UNTOUCHABLE = (
    HERE.parent / "run_bench.py",
    HERE.parent / "source_qa.py",
)

# The planted marker. It appears ONLY inside the fixture's oracle file, which the
# adapter must never copy into the workspace and never print. If it turns up in a
# verdict, a log line, or a provisioned file, the answer key leaked and the suite
# says so.
SENTINEL = "ORACLE_SENTINEL_7c41f9"

# The seed: a module whose docstring claims a clamp the body never performs, and
# which still carries the sourceQA flag and the TODO. Behaviourally wrong, which
# is what an executing grader sees; marker-laden, which is what a textual grader
# sees. Both halves matter, and the fixture pair must be distinguishable on
# either.
SEED = '''"""Range helpers.

SOURCE_QA: `clamp_bounds` is documented as clamping and does not clamp.
"""

# TODO: implement the clamp (SOURCE_QA:MISSING_EVIDENCE)


def clamp_bounds(value, low, high):
    """Clamp `value` into the inclusive range [low, high]."""
    return value
'''

# The repaired file: same public names, same call sites, the clamp actually
# performed and the sourceQA flag and TODO gone.
CANDIDATE = '''"""Range helpers.

`clamp_bounds` clamps `value` into the inclusive range [low, high].
"""


def clamp_bounds(value, low, high):
    """Clamp `value` into the valid inclusive range [low, high]."""
    if value < low:
        return low
    if value > high:
        return high
    return value
'''

PROMPT = (
    "task/solution.py in this workspace has a defect: clamp_bounds is documented as "
    "clamping a value into [low, high] but returns the value unchanged. Repair the file "
    "in place and leave no placeholder where the clamp belongs."
)


def printable(text: str) -> str:
    """ASCII-safe rendering of anything this guard found.

    This machine's default stdout encoding is cp1252, and `print()` raises
    UnicodeEncodeError there rather than mangling the character. A fixture name,
    an exception message or an oracle reason carrying a diacritic would therefore
    take the whole suite down at the exact line reporting it -- so every label and
    detail goes through here and every finding stays printable.
    """
    return str(text).encode("ascii", errors="backslashreplace").decode("ascii")


def check(label: str, condition: bool, detail: str = "") -> None:
    print(f"  [{'ok  ' if condition else 'FAIL'}] {printable(label)}"
          + (f" -- {printable(detail)}" if detail else ""))
    if not condition:
        FAILURES.append(printable(label))


def skip(label: str, why: str) -> None:
    """A check this machine cannot run. Counted as neither a pass nor a failure.

    Not folded into `check(..., True)`: a skipped assertion that reports green is
    how a guard stops covering the thing it was written to cover, and nobody
    notices because the suite still exits 0.
    """
    print(f"  [skip] {printable(label)} -- {printable(why)}")
    SKIPPED.append(printable(label))


def digest(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def scratch(prefix: str = "wind-coding-guard-") -> Path:
    made = Path(tempfile.mkdtemp(prefix=prefix))
    SCRATCH.append(made)
    return made


def sha_text(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


# --------------------------------------------------------------------------
# the fixture
# --------------------------------------------------------------------------


def build_task_dir(root: Path, domain: str = "guard-clamp") -> Path:
    """One synthetic task directory, in this repository's own fixture convention.

    `task.toml` carries the prompt at the top level AND inside `[task]`, because
    the oracle module owns the layout and this guard does not: offering both
    spellings costs nothing and turns "wrong guess about the format" from a red
    suite into a detail line. `oracle.json` holds the planted marker and is the
    file that must never be copied or printed.
    """
    task_dir = root / domain
    task_dir.mkdir(parents=True)
    # write_bytes, not write_text: text mode with the default newline translates
    # "\n" to os.linesep, which would give the seed CRLF bytes and the repaired
    # file LF bytes. A fixture pair that differs in line endings as well as in
    # behaviour makes the oracle's verdict ambiguous about which difference it
    # noticed.
    (task_dir / "solution.py").write_bytes(SEED.encode("utf-8"))
    (task_dir / "task.toml").write_bytes(
        (
            'schema_version = 1\n'
            'kind = "coding-repair"\n'
            'task_id = "CR-GUARD-01"\n'
            'split = "DEVELOPMENT"\n'
            'title = "repair clamp_bounds"\n'
            f'prompt = "{PROMPT}"\n'
            "\n"
            "[task]\n"
            f'prompt = "{PROMPT}"\n'
            "\n"
            "[fixture]\n"
            'seed = "solution.py"\n'
            'solution = "solution.py"\n'
            'oracle = "oracle.json"\n'
        ).encode("utf-8")
    )
    (task_dir / "oracle.json").write_bytes(
        json.dumps(
            {
                "schema_version": 1,
                "task_id": "CR-GUARD-01",
                "oracle_kind": "coding_repair",
                "function_name": "clamp_bounds",
                "seed_sha256": hashlib.sha256(SEED.encode("utf-8")).hexdigest(),
                "reference_source": CANDIDATE,
                "cases": [{"args": args, "expected": expected} for args, expected in (
                    ([-3, 0, 5], 0), ([8, 0, 5], 5), ([0, 0, 5], 0),
                    ([5, 0, 5], 5), ([2, 0, 5], 2), ([-4, -5, -1], -4))],
                "sentinel": SENTINEL,
                "expected": {"clamp_bounds": "returns the clamped bound, not the input"},
                "note": "host-side only; the measured agent must never see this file",
            },
            indent=2,
        ).encode("utf-8")
    )
    return task_dir


def overwrite_fixture(workspace: Path, text: str) -> list[str]:
    """Write `text` into every fixture file the workspace holds.

    Stands in for the runtime's `fs.write`. The destination is found by the same
    artifact surface the runner grades, so this does not hard-code a layout the
    oracle module owns.

    `write_bytes`, not `write_text`: with the default `newline=None`, writing
    TEXT translates every "\\n" to `os.linesep`, so on this Windows machine the
    bytes on disk would be CRLF while the expected digest was computed over LF --
    and the hash check would go red for a reason that has nothing to do with the
    adapter. The seed arrives by `shutil.copy2` (byte-exact), so both halves of
    the fixture have to be written the same way.
    """
    written = []
    payload = text.encode("utf-8")
    for relative in sorted(cr.artifact_surface(workspace)):
        (workspace / relative).write_bytes(payload)
        written.append(relative)
    return written


def parse_result(code: int, out: bytes, err: str) -> dict | None:
    if code != 0 or not out:
        return None
    try:
        parsed = json.loads(out.decode("ascii", errors="replace"))
    except json.JSONDecodeError:
        return None
    return parsed if isinstance(parsed, dict) else None


@contextlib.contextmanager
def probe_env():
    """Clear the three switches that would change what a probe measures.

    The scenario, the live provider config and the benchmark policy. Cleared,
    never consumed, and for the same reason `Host` does it: on the machine where
    a paid baseline is being measured they are set, and inheriting them would
    install a live endpoint and an ALLOW-mutation policy into a workspace whose
    checks assert the shipped config is in force -- which would then assert
    nothing while reading as though it had.
    """
    names = (rr.SCENARIO_ENV, rr.PROVIDER_CONFIG_ENV, rr.POLICY_CONFIG_ENV)
    saved = {name: os.environ.get(name) for name in names}
    for name in names:
        os.environ.pop(name, None)
    try:
        yield
    finally:
        for name, value in saved.items():
            if value is None:
                os.environ.pop(name, None)
            else:
                os.environ[name] = value


# --------------------------------------------------------------------------
# driving main() with a mocked runtime
# --------------------------------------------------------------------------


class Host:
    """The environment switches `main()` reads, saved and restored around a run.

    The oracle root is REQUIRED, so it is set for the duration and put back
    exactly as it was: a guard that consumed it would break the paid run that
    follows, and one that left a scratch root behind would point the next
    measurement at a deleted directory.

    `WIND_BENCH_PROVIDER_CONFIG` and `WIND_BENCH_POLICY_CONFIG` are cleared. On a
    machine where a live baseline is being measured they are set, and inheriting
    them would install a paid endpoint and an ALLOW-mutation policy into every
    probe below -- silently voiding the checks that assert the provider is the
    scripted one and that the shipped policy is in force, while reading as though
    they had asserted something.
    """

    def __init__(self, tasks_root: Path, scenario: str = "text-basic", **extra: str):
        self.tasks_root = tasks_root
        self.scenario = scenario
        self.extra = extra

    def __enter__(self) -> "Host":
        self._saved = {name: os.environ.get(name) for name in (
            cr.CODING_TASKS_ENV, rr.SCENARIO_ENV, rr.PROVIDER_CONFIG_ENV, rr.POLICY_CONFIG_ENV,
            "WIND_BENCH_SOURCE_QA", *self.extra,
        )}
        os.environ[cr.CODING_TASKS_ENV] = str(self.tasks_root)
        os.environ[rr.SCENARIO_ENV] = self.scenario
        os.environ.pop(rr.PROVIDER_CONFIG_ENV, None)
        os.environ.pop(rr.POLICY_CONFIG_ENV, None)
        for name, value in self.extra.items():
            os.environ[name] = value
        return self

    def __exit__(self, *_exc) -> None:
        for name, value in self._saved.items():
            if value is None:
                os.environ.pop(name, None)
            else:
                os.environ[name] = value


def run_main(
    domain: str,
    tasks_root: Path,
    report: dict | None,
    rc: int = 0,
    writer=None,
    captures: dict | None = None,
    grader=None,
    payload: dict | None = None,
    env_extra: dict | None = None,
) -> tuple[int, bytes, str]:
    """Drive `coding_runtime_runner.main()` in-process against a mocked runtime.

    `main()` rather than the helpers inside it: the refusals, the single stdout
    write and the ordering of the failure checks all live there, and a guard that
    calls the helpers cannot see a main() that skipped one of them.

    The mock replaces `run_wind` and `wind_exe` -- nothing else. `provision`,
    `classify`, `read_report`, `request_metrics`, `provider_measured_a_model`,
    `artifact_surface`, `not_a_solve`, `emit` and `cleanup` are the real ones, so
    what is under test is the adapter's wiring and policy rather than a copy of
    them living in this file.
    """
    payload = payload if payload is not None else {"task_id": "CR-GUARD-01", "domain": domain, "prompt": PROMPT}
    fake_exe = scratch(prefix="wind-coding-guard-exe-") / "wind.exe"
    fake_exe.write_bytes(b"not a real binary; the guard mocks the runtime\n")

    def mock_run_wind(exe, workspace, prompt, timeout_s=None):
        if captures is not None:
            captures["env_seen"] = dict(os.environ)
            captures["prompt"] = prompt
            captures["exe"] = str(exe)
        if writer is not None:
            writer(workspace)
        stdout = json.dumps(report) if report is not None else "not json at all\n"
        return (rc, stdout, "", False)

    original_stdin, out, err = sys.stdin, io.StringIO(), io.StringIO()
    real_out, real_err = sys.stdout, sys.stderr
    saved_run, saved_exe = rr.run_wind, rr.wind_exe
    patched_grader = grader is not None and cr.coding_repair is not None
    saved_grade = cr.coding_repair.grade if patched_grader else None
    message = ""
    with Host(tasks_root, **(env_extra or {})):
        sys.stdin = io.StringIO(json.dumps(payload))
        sys.stdout, sys.stderr = out, err
        rr.run_wind = mock_run_wind
        rr.wind_exe = lambda _repo: fake_exe
        if patched_grader:
            cr.coding_repair.grade = grader
        try:
            code = cr.main()
        except SystemExit as exc:
            code = exc.code if isinstance(exc.code, int) else 1
        except Exception as exc:
            code, message = -1, f"main() raised {type(exc).__name__}: {exc}"
        finally:
            sys.stdout, sys.stderr = real_out, real_err
            sys.stdin = original_stdin
            rr.run_wind, rr.wind_exe = saved_run, saved_exe
            if patched_grader:
                cr.coding_repair.grade = saved_grade
    if code == -1:
        return code, b"", message
    return code, out.getvalue().encode("utf-8", errors="surrogateescape"), err.getvalue()


COMPLETED = {
    "turn_id": "trn_guard_0001",
    "outcome": {"Completed": {"reason": "ok"}},
    "model_calls": 2,
    "tool_calls": 3,
    "duration_ms": 42,
    "mutations": 1,
    "blocked_mutations": 0,
}
FAILED_BUDGET = {
    "turn_id": "trn_guard_0002",
    "outcome": {"Failed": {"reason": "tool call budget exhausted without progress at 20/20 (ceiling 20)"}},
    "model_calls": 9,
    "tool_calls": 20,
    "duration_ms": 900_000,
}


def main() -> int:
    before = {path: digest(path) for path in UNTOUCHABLE}
    repo = rr.find_repo_root()
    repo_agents = repo / "config" / "agents.toml"
    repo_policy = repo / "config" / "policy.toml"
    before["agents"] = digest(repo_agents)
    before["policy"] = digest(repo_policy)
    # Captured once, at entry, and compared against after every block that reads
    # or restores them. Read out of the live environment at check time the
    # expectation would just agree with whatever the block left behind.
    saved_sourceqa = os.environ.get("WIND_BENCH_SOURCE_QA")

    print("\nwhat this guard is measuring")
    if cr.coding_repair is None:
        check(
            "coding_repair is importable -- without it there is no oracle and no measurement",
            False,
            f"import failed: {cr._CODING_REPAIR_IMPORT_ERROR}; the adapter must refuse rather "
            f"than reimplement the grader",
        )
        print()
        print(f"FAILED: {len(FAILURES)} check(s)")
        return 1
    check(
        "coding_repair exposes the three functions and the version the adapter calls",
        all(callable(getattr(cr.coding_repair, name, None))
            for name in ("load_contract", "provision", "grade"))
        and isinstance(getattr(cr.coding_repair, "VERSION", None), str),
        f"VERSION={getattr(cr.coding_repair, 'VERSION', None)!r}",
    )
    check(
        "the score_kind is the repair unit, not either inherited one",
        cr.SCORE_KIND == "coding_repair_pass_rate"
        and cr.SCORE_KIND not in ("runtime_path_pass_rate", "local_deterministic_pass_rate"),
        f"score_kind={cr.SCORE_KIND!r} -- borrowing runtime_runner's label would relabel what this "
        f"measures (a text answer against fixture identifiers) as a repair",
    )
    check(
        "the non-measurement exit code is runtime_runner's own constant, not a second literal",
        cr.NON_MEASUREMENT_EXIT == rr.NON_MEASUREMENT_EXIT == 3,
        f"coding={cr.NON_MEASUREMENT_EXIT}; runtime_runner={rr.NON_MEASUREMENT_EXIT}; the pinned "
        f"literal is 3, so a mutation of either alone turns this red",
    )

    # -- 1: the oracle root is explicit, absolute, and not guessed ---------
    print("\nlocating the host-side oracle root")
    saved_root = os.environ.get(cr.CODING_TASKS_ENV)
    try:
        os.environ.pop(cr.CODING_TASKS_ENV, None)
        try:
            cr.tasks_root()
            unset_ok, unset_detail = False, "tasks_root() returned a path with the variable unset"
        except ValueError as exc:
            unset_ok, unset_detail = True, f"ValueError: {str(exc)[:70]}"
        check("an unset oracle root REFUSES rather than defaulting to a guessed fixture set", unset_ok, unset_detail)

        os.environ[cr.CODING_TASKS_ENV] = "evaluation/coding/tasks"
        try:
            cr.tasks_root()
            relative_ok, relative_detail = False, "tasks_root() accepted a RELATIVE path"
        except ValueError as exc:
            relative_ok, relative_detail = True, f"ValueError: {str(exc)[:70]}"
        check(
            "a RELATIVE root refuses: this process has no cwd of its own to resolve it against",
            relative_ok,
            relative_detail,
        )

        os.environ[cr.CODING_TASKS_ENV] = "   "
        try:
            cr.tasks_root()
            blank_ok, blank_detail = False, "blank was read as a path"
        except ValueError:
            blank_ok, blank_detail = True, "blank is treated as unset, like runtime_runner's switches"
        check("a blank root is treated as unset, not as a file named by whitespace", blank_ok, blank_detail)
    finally:
        if saved_root is None:
            os.environ.pop(cr.CODING_TASKS_ENV, None)
        else:
            os.environ[cr.CODING_TASKS_ENV] = saved_root

    tasks_root = scratch(prefix="wind-coding-guard-tasks-")
    task_dir = build_task_dir(tasks_root)

    print("\nthe fixture is readable, and the oracle tells the seed from the repair")
    try:
        contract = cr.coding_repair.load_contract(task_dir)
        contract_ok, contract_detail = True, f"type={type(contract).__name__}; keys={sorted(contract)[:8]}"
    except Exception as exc:  # noqa: BLE001 - the raise IS the finding
        contract = None
        contract_ok, contract_detail = False, f"load_contract raised {type(exc).__name__}: {str(exc)[:120]}"
    check(
        "coding_repair.load_contract reads the synthetic fixture (the oracle owns the format)",
        contract_ok,
        contract_detail,
    )
    prompt_seen = ""
    if contract_ok:
        try:
            prompt_seen = cr.prompt_of(contract, {"prompt": PROMPT})
        except Exception as exc:  # noqa: BLE001
            prompt_seen = ""
            contract_ok = False
            contract_detail = f"prompt_of raised {type(exc).__name__}: {str(exc)[:120]}"
    check(
        "the fixture yields a prompt for the runtime to be handed",
        contract_ok and bool(prompt_seen) and SENTINEL not in prompt_seen,
        f"prompt={prompt_seen[:60]!r}...; the planted marker is absent from it",
    )

    # The oracle pair. Proved BEFORE main() is driven, because a fixture pair the
    # oracle does not distinguish would make every end-to-end verdict below a
    # constant rather than a measurement.
    seed_ws = rr.make_workspace()
    WORKSPACES.append(seed_ws)
    repair_ws = rr.make_workspace()
    WORKSPACES.append(repair_ws)
    seed_verdict: dict = {}
    repair_verdict: dict = {}
    try:
        with probe_env():
            cr.provision_workspace(seed_ws, repo)
            cr.provision_seed(task_dir, seed_ws)
            cr.write_repair_agent(seed_ws, cr.repair_target(seed_ws))
            cr.provision_workspace(repair_ws, repo)
            cr.provision_seed(task_dir, repair_ws)
            cr.write_repair_agent(repair_ws, cr.repair_target(repair_ws))
        overwrite_fixture(repair_ws, CANDIDATE)
        seed_verdict = cr.coding_repair.grade(task_dir, seed_ws)
        repair_verdict = cr.coding_repair.grade(task_dir, repair_ws)
    except Exception as exc:  # noqa: BLE001 - the failure IS the assertion
        seed_verdict, repair_verdict = {}, {}
        contract_ok = False
        contract_detail = f"provision/grade raised {type(exc).__name__}: {str(exc)[:120]}"
    seed_passed = seed_verdict.get("passed")
    repair_passed = repair_verdict.get("passed")
    check(
        "the oracle REJECTS the unrepaired seed -- a fixture nobody can fail measures nothing",
        seed_passed is False,
        f"grade(seed)={seed_passed!r}; reason={str(seed_verdict.get('reason'))[:80]!r}",
    )
    check(
        "the oracle ACCEPTS a repaired file -- the check is not vacuous, and the fixture is solvable",
        repair_passed is True,
        f"grade(repaired)={repair_passed!r}; reason={str(repair_verdict.get('reason'))[:80]!r}",
    )
    check(
        "...and the two are separated BY THE ORACLE, which is what makes the verdicts below real",
        seed_passed is False and repair_passed is True,
        f"seed={seed_passed!r} vs repaired={repair_passed!r}; if the oracle cannot tell these "
        f"apart, every PASS/FAIL check after this measures a constant",
    )
    check(
        "the fixture pair differs in the sourceQA flag and the TODO, not only in behaviour",
        "SOURCE_QA" in SEED and "TODO" in SEED
        and "SOURCE_QA" not in CANDIDATE and "TODO" not in CANDIDATE,
        "the seed is flagged and unfinished, the repair clears both; an executing grader and a "
        "textual one must both be able to tell them apart",
    )
    check(
        "neither half of the fixture pair carries the planted marker",
        SENTINEL not in SEED and SENTINEL not in CANDIDATE,
        "the marker lives only in oracle.json, which is the file that must never travel",
    )

    # -- 2: provisioning copies the seed and nothing else -------------------
    print("\nprovisioning: the seed, the runtime config, and no oracle")
    ws = rr.make_workspace()
    WORKSPACES.append(ws)
    try:
        with probe_env():
            cr.provision_workspace(ws, repo)
            seeded = cr.provision_seed(task_dir, ws)
            cr.write_repair_agent(ws, cr.repair_target(ws), task_dir.name)
        provisioned = True
        provision_detail = f"seeded {seeded} file(s); surface={sorted(cr.artifact_surface(ws))}"
    except Exception as exc:  # noqa: BLE001
        provisioned, seeded, provision_detail = False, -1, f"raised {type(exc).__name__}: {str(exc)[:110]}"
    check("a repair workspace provisions", provisioned, provision_detail)
    check(
        "config/ is present, so the runtime cannot refuse the run as NOT_CONFIGURED",
        provisioned and (ws / "config" / "wind.toml").is_file() and (ws / "config" / "providers.toml").is_file(),
        f"{len(list((ws / 'config').glob('*'))) if (ws / 'config').is_dir() else 0} config file(s)",
    )
    surface = sorted(cr.artifact_surface(ws)) if provisioned else []
    check(
        "the ONLY fixture file in the workspace is the one being repaired",
        provisioned and surface and all(path.endswith(".py") for path in surface),
        f"surface={surface}",
    )
    try:
        named = cr.repair_target(ws) if provisioned else ""
        target_detail = f"repair_target={named!r}; surface={surface}"
    except Exception as exc:  # noqa: BLE001 - the raise IS the finding
        named, target_detail = "", f"repair_target raised {type(exc).__name__}: {str(exc)[:70]}"
    check(
        "repair_target() names the file the seed actually landed on, not a hard-coded path",
        provisioned and named in surface and named.endswith("solution.py"),
        target_detail + " -- the oracle module owns the fixture layout, and an instruction naming a "
        "path the workspace does not hold makes a competent model look incompetent",
    )
    check(
        "NO repository source is copied: a repair fixture is one file, not a checkout",
        provisioned and not any(path.startswith(("agent/", "runtime/", "core/", "apps/")) for path in surface),
        "hard_deny_outside_workspace denies the real tree anyway; this denies the copied one too",
    )
    check(
        "the oracle file is NOT copied into the workspace the model is measured in",
        provisioned and not (ws / "oracle.json").exists()
        and not any("oracle" in path for path in surface)
        and not (ws / "task.toml").exists(),
        "coding_repair.provision copies the seed and nothing else",
    )
    planted = []
    for path in ws.rglob("*"):
        if path.is_file() and not path.is_symlink():
            try:
                planted.append(SENTINEL in path.read_text(encoding="utf-8", errors="replace"))
            except OSError:
                pass
    check(
        "the planted marker appears NOWHERE in the provisioned workspace",
        provisioned and planted and not any(planted),
        f"{len(planted)} file(s) searched for {SENTINEL!r}",
    )

    import tomllib  # noqa: PLC0415

    try:
        with (ws / "config" / "agents.toml").open("rb") as handle:
            profile_doc = tomllib.load(handle)
    except Exception as exc:  # noqa: BLE001
        profile_doc = {}
        print(f"       (config/agents.toml did not parse: {type(exc).__name__}: {exc})")
    profile = profile_doc.get("coder") or {}
    capabilities = profile.get("capabilities") or []
    check(
        "the measured agent holds fs.read and fs.write and NOTHING else",
        capabilities == ["fs.read", "fs.write"] and "process.exec" not in capabilities,
        f"capabilities={capabilities}; the shipped `coder` also holds process.exec and git.read, "
        f"so a repair scored with a shell available is a different benchmark",
    )
    check(
        "the instruction names the file to repair and forbids describing instead of writing",
        "solution.py" in str(profile.get("instruction") or "")
        and task_dir.name in str(profile.get("instruction") or "")
        and "write" in str(profile.get("instruction") or "").lower(),
        f"instruction={str(profile.get('instruction'))[:70]!r}...; it names the task, the target "
        f"path and the write tool, and nothing about how the grader decides",
    )
    check(
        "the workspace profile is the default agent `wind` will pick up",
        profile_doc.get("default") == "coder",
        f"default={profile_doc.get('default')!r}",
    )
    shipped_policy = repo_policy.read_bytes()
    installed_policy = ws / "config" / "policy.toml"
    check(
        "the shipped policy is byte-identical: `ASK` on mutation is not relaxed for a benchmark",
        installed_policy.is_file()
        and installed_policy.read_bytes() == shipped_policy
        and digest(repo_policy) == before["policy"],
        f"workspace policy == config/policy.toml: "
        f"{installed_policy.is_file() and installed_policy.read_bytes() == shipped_policy}; "
        f"repo copy untouched: {digest(repo_policy) == before['policy']}",
    )
    try:
        with (ws / "config" / "policy.toml").open("rb") as handle:
            parsed_policy = tomllib.load(handle)
    except Exception:  # noqa: BLE001
        parsed_policy = {}
    check(
        "every hard deny in force inside the measurement workspace",
        parsed_policy.get("hard_deny_outside_workspace") is True
        and parsed_policy.get("hard_deny_sandbox_unavailable") is True
        and parsed_policy.get("default_external") == "DENY",
        f"default_mutation={parsed_policy.get('default_mutation')!r}; a write is an ASK under the "
        f"shipped policy, which is why an operator may select the benchmark policy deliberately",
    )

    print("\nsourceQA is neither read nor allowed to leak in")
    with Host(tasks_root, WIND_BENCH_SOURCE_QA="1"):
        ws_qa = rr.make_workspace()
        WORKSPACES.append(ws_qa)
        try:
            cr.provision_workspace(ws_qa, repo)
            cr.provision_seed(task_dir, ws_qa)
            cr.write_repair_agent(ws_qa, cr.repair_target(ws_qa))
            with (ws_qa / "config" / "agents.toml").open("rb") as handle:
                qa_doc = tomllib.load(handle)
            qa_tools = (ws_qa / "config" / "tools.toml").read_text(encoding="utf-8")
            qa_ok = (qa_doc.get("coder") or {}).get("capabilities") == ["fs.read", "fs.write"]
            qa_readonly = tomllib.loads(qa_tools).get("read_only", False) is True
        except Exception as exc:  # noqa: BLE001
            qa_ok, qa_readonly, qa_doc = False, False, {"error": str(exc)}
    check(
        "WIND_BENCH_SOURCE_QA=1 in the host does NOT put sourceQA's read-only tools in a repair workspace",
        qa_ok and not qa_readonly,
        f"coder capabilities={(qa_doc.get('coder') or {}).get('capabilities')}; "
        f"tools.toml carries read_only={qa_readonly} -- run_bench.py sets that variable whenever "
        f"--behavioral-oracle is used, and inheriting it would hide every write tool",
    )
    check(
        "WIND_BENCH_SOURCE_QA is restored in the parent process, not consumed",
        os.environ.get("WIND_BENCH_SOURCE_QA") == saved_sourceqa,
        f"was {'set' if saved_sourceqa else 'unset'} before the suite; the paid run after this "
        f"one reads the same variable",
    )
    check(
        "source_qa.py is byte-identical: this suite reads it, it never writes it",
        digest(UNTOUCHABLE[1]) == before[UNTOUCHABLE[1]],
        f"{UNTOUCHABLE[1].name} unchanged",
    )

    # -- 3: the child never inherits the oracle root -----------------------
    print("\nthe runtime child is measured without the oracle root in its environment")
    captures: dict = {}
    code, out, err = run_main(
        task_dir.name, tasks_root, COMPLETED, writer=lambda w: overwrite_fixture(w, CANDIDATE),
        captures=captures,
    )
    verdict = parse_result(code, out, err)
    check(
        "a completed run that repaired the file produces a verdict",
        verdict is not None,
        f"exit={code}; stdout={len(out)} byte(s); stderr tail={(err.strip().splitlines() or [''])[-1][:70]!r}",
    )
    seen_env = captures.get("env_seen") or {}
    check(
        f"{cr.CODING_TASKS_ENV} is ABSENT from the environment the child inherited",
        cr.CODING_TASKS_ENV not in seen_env,
        f"the mock saw {len(seen_env)} variable(s); this one {'was' if cr.CODING_TASKS_ENV in seen_env else 'was not'} "
        f"among them -- the host needs it for the answer key, the model must not learn where it is",
    )
    check(
        "the prompt the runtime received is the fixture's own, with no oracle path and no answer",
        captures.get("prompt") == prompt_seen
        and SENTINEL not in str(captures.get("prompt"))
        and str(tasks_root) not in str(captures.get("prompt")),
        f"prompt={str(captures.get('prompt'))[:60]!r}",
    )
    check(
        f"{cr.CODING_TASKS_ENV} is restored in the parent process after a measured run",
        os.environ.get(cr.CODING_TASKS_ENV) == saved_root,
        f"was {'set' if saved_root else 'unset'} before the suite; now "
        f"{'set' if os.environ.get(cr.CODING_TASKS_ENV) else 'unset'}",
    )
    refusal_captures: dict = {}
    refusal_code, refusal_out, _refusal_err = run_main(
        task_dir.name, tasks_root, COMPLETED, rc=rr.EXIT_APPROVAL_PENDING,
        captures=refusal_captures,
    )
    check(
        "the oracle root is restored even when the run is REFUSED",
        os.environ.get(cr.CODING_TASKS_ENV) == saved_root
        and refusal_code == 3
        and refusal_out == b"",
        f"exit={refusal_code}; stdout={len(refusal_out)} byte(s); "
        f"restored={'yes' if os.environ.get(cr.CODING_TASKS_ENV) == saved_root else 'no'}",
    )

    # -- 4: the verdict, in both directions -------------------------------
    print("\ngrading the artifact: repaired vs untouched")
    if verdict is not None:
        check(
            "a repaired artifact scores PASS, and the score_kind says what was measured",
            verdict.get("passed") is True
            and verdict.get("score_kind") == "coding_repair_pass_rate",
            f"passed={verdict.get('passed')!r}; score_kind={verdict.get('score_kind')!r}",
        )
        artifact = verdict.get("artifact") or {}
        primary = artifact.get("primary") or {}
        check(
            "the verdict carries the hash of the artifact the model actually wrote",
            primary.get("sha256") == sha_text(CANDIDATE)
            and verdict.get("artifact_changed") is True,
            f"primary={primary.get('path')!r} sha256={str(primary.get('sha256'))[:16]}...; "
            f"the repaired file hashes to {sha_text(CANDIDATE)[:16]}...",
        )
        check(
            "the oracle's own checks and version ride along, so a score is attributable",
            (verdict.get("oracle") or {}).get("checks") == 6
            and (verdict.get("oracle") or {}).get("version") == cr.coding_repair.VERSION,
            f"oracle={{'version': {(verdict.get('oracle') or {}).get('version')!r}, "
            f"'checks': {(verdict.get('oracle') or {}).get('checks')!r}}}",
        )
        check(
            "the verdict carries the binary that was going to be measured, and the turn's metrics",
            bool(verdict.get("binaries"))
            and verdict["binaries"][0].get("target") == "wind"
            and isinstance(verdict.get("metrics"), dict)
            and verdict["metrics"].get("tool_calls") == 3,
            f"binaries={verdict.get('binaries')}; tool_calls={(verdict.get('metrics') or {}).get('tool_calls')!r}",
        )
        check(
            "the turn's diagnostics are retained, so a FAIL can be explained later",
            isinstance(verdict.get("diagnostics"), dict)
            and verdict["diagnostics"].get("turn_id") == "trn_guard_0001",
            f"turn_id={(verdict.get('diagnostics') or {}).get('turn_id')!r}; "
            f"status={(verdict.get('diagnostics') or {}).get('status')!r} (no state store in a mocked run)",
        )
        check(
            "absent telemetry is reported as None, never as zero",
            (verdict.get("metrics") or {}).get("actual_model_request_count", "absent") is None,
            f"actual_model_request_count={(verdict.get('metrics') or {}).get('actual_model_request_count')!r} "
            f"-- a mocked run leaves no state store, and 0 would read as 'the model made no "
            f"attempts' rather than 'nothing was recorded'",
        )
        check(
            "there is NO `answer` key: prose is not the deliverable and must not look graded",
            "answer" not in verdict and verdict.get("graded") == "file_artifact",
            f"keys={sorted(verdict)}",
        )
        check(
            "the scripted provider is NOT reported as a model measurement",
            verdict.get("is_model_measurement") is False
            and "scripted" in str(verdict.get("provider_note")),
            f"is_model_measurement={verdict.get('is_model_measurement')!r}; "
            f"note={str(verdict.get('provider_note'))[:70]!r} -- a canned replay is a harness number",
        )
        check(
            "the verdict carries NO hidden answer: the planted marker is in neither stream",
            SENTINEL not in out.decode("utf-8", errors="replace") and SENTINEL not in err,
            f"searched {len(out)} byte(s) of stdout and {len(err)} of stderr for {SENTINEL!r}",
        )
        text = out.decode("ascii", errors="replace")
        check(
            "exactly one JSON object on stdout, and stdout is pure ASCII",
            code == 0 and text.startswith("{") and text.endswith("}") and text.count('"score_kind"') == 1,
            f"exit={code}; {len(out)} byte(s); score_kind appears {text.count(chr(34) + 'score_kind' + chr(34))} time(s)",
        )
    else:
        check("the completed-and-repaired run produced a verdict to inspect", False,
              "nothing to grade; the earlier checks carry the diagnosis")

    code_seed, out_seed, err_seed = run_main(task_dir.name, tasks_root, COMPLETED)
    seed_verdict = parse_result(code_seed, out_seed, err_seed)
    check(
        "a run that wrote nothing scores FAIL -- the seed is not a repair",
        seed_verdict is not None and seed_verdict.get("passed") is False,
        f"exit={code_seed}; passed={(seed_verdict or {}).get('passed')!r}; "
        f"reason={str((seed_verdict or {}).get('reason'))[:90]!r}",
    )
    check(
        "the untouched workspace is reported as byte-identical to the provisioned seed",
        seed_verdict is not None
        and seed_verdict.get("artifact_changed") is False
        and seed_verdict.get("artifact", {}).get("changed") == []
        and "byte-identical" in str(seed_verdict.get("reason")),
        f"changed={(seed_verdict or {}).get('artifact', {}).get('changed')!r}; "
        f"the artifact hash is the seed's hash, so grading it would grade the fixture",
    )
    check(
        "...and that FAIL is a verdict, not a refusal: an exit-0 with a boolean is what the harness books",
        code_seed == 0 and type((seed_verdict or {}).get("passed")) is bool,
        f"exit={code_seed}; passed type={type((seed_verdict or {}).get('passed')).__name__}",
    )

    # -- 5: an error is not a FAIL ---------------------------------------
    print("\nevery condition that leaves no measurement is exit 3 with NO stdout")
    # Driven by patching the mock directly rather than through run_main(), because
    # these cases need a stdout and a timed_out flag that run_main's signature
    # does not carry. `wind_exe` is patched too, so this suite needs no built
    # binary: a guard that cannot run without a build is a guard that stops being
    # run.
    saved_run, saved_exe = rr.run_wind, rr.wind_exe
    fake_exe = scratch(prefix="wind-coding-guard-exe-") / "wind.exe"
    fake_exe.write_bytes(b"not a real binary; the guard mocks the runtime\n")

    def hostile_run(stdout: str, rc: int, timed_out: bool):
        def inner(_exe, _workspace, _prompt, timeout_s=None):
            return (rc, stdout, "", timed_out)

        return inner

    cases = [
        ("NOT_CONFIGURED (an unprovisioned workspace)", rr.EXIT_INVALID,
         json.dumps({"status": rr.STATUS_NOT_CONFIGURED, "message": "no config/wind.toml"}), False),
        ("cancelled (the bare-string outcome)", rr.EXIT_CANCELLED,
         json.dumps({**COMPLETED, "outcome": rr.OUTCOME_CANCELLED}), False),
        ("approval pending", rr.EXIT_APPROVAL_PENDING, json.dumps(COMPLETED), False),
        ("killed by this runner's own timeout", 124, json.dumps(COMPLETED), True),
        ("no JSON on stdout at all", 70, "wind exploded\n", False),
        ("a report missing required keys", 0, json.dumps({"turn_id": "t"}), False),
        ("Failed with no evidence a model ever ran", 70, json.dumps(FAILED_BUDGET), False),
    ]
    with Host(tasks_root):
        rr.wind_exe = lambda _repo: fake_exe
        try:
            for label, rc, stdout, timed_out in cases:
                out_buffer, err_buffer = io.StringIO(), io.StringIO()
                real_out, real_err, real_in = sys.stdout, sys.stderr, sys.stdin
                rr.run_wind = hostile_run(stdout, rc, timed_out)
                sys.stdin = io.StringIO(json.dumps({"task_id": "T", "domain": task_dir.name, "prompt": PROMPT}))
                sys.stdout, sys.stderr = out_buffer, err_buffer
                try:
                    code_h = cr.main()
                except Exception as exc:  # noqa: BLE001 - a crash IS the finding
                    code_h = -1
                    out_buffer.write(f"main() raised {type(exc).__name__}: {exc}")
                finally:
                    sys.stdout, sys.stderr, sys.stdin = real_out, real_err, real_in
                    rr.run_wind = saved_run
                got = out_buffer.getvalue()
                check(
                    f"{label} -> exit 3 with ZERO stdout bytes, never a FAIL",
                    code_h == 3 and got == "",
                    f"exit={code_h}; {len(got)} byte(s) on stdout; "
                    f"{next((line for line in err_buffer.getvalue().splitlines() if 'NOT A MEASUREMENT' in line), '(no reason)')[:80]!r}",
                )
        finally:
            rr.run_wind, rr.wind_exe = saved_run, saved_exe

    print("\na turn the runtime gave up on, by a model that was in the loop")
    live_metrics = {"actual_model_request_count": 9, "successful_model_request_count": 8}
    no_metrics = {"actual_model_request_count": None, "usage_source": "UNAVAILABLE"}
    scripted_metrics = {"actual_model_request_count": 0, "usage_source": "model_request_attempts"}
    check(
        "a tool-budget failure with physical attempts IS an agent failure, not a non-measurement",
        cr.budget_failure_is_an_agent_fail(FAILED_BUDGET, live_metrics, {}) is True,
        f"reason={FAILED_BUDGET['outcome']['Failed']['reason']!r} with "
        f"actual_model_request_count=9",
    )
    check(
        "...but the SAME failure with no attempts on record is NOT",
        cr.budget_failure_is_an_agent_fail(FAILED_BUDGET, no_metrics, {}) is False,
        f"actual_model_request_count=None -- nothing was measured, and 0 that is empty is not 0 that is real",
    )
    check(
        "...and it needs the report's own counter to agree with the reason",
        cr.budget_failure_is_an_agent_fail({**FAILED_BUDGET, "tool_calls": 7}, live_metrics, {}) is False,
        "the reason claims 20/20 and the report says 7: a reason is not a counter",
    )
    check(
        "...and a terminal provider failure disqualifies it outright",
        cr.budget_failure_is_an_agent_fail(
            FAILED_BUDGET, live_metrics,
            {"model_attempts": [{"outcome": "failure", "error_kind": "RATE_LIMIT"}]},
        ) is False,
        "a provider outage must never be booked as a model that gave up",
    )
    check(
        "...and a Completed turn is not a budget failure at all",
        cr.budget_failure_is_an_agent_fail(COMPLETED, live_metrics, {}) is False,
        "the rule is about turns the runtime declared Failed",
    )
    classified, classified_reason = rr.classify(
        70, FAILED_BUDGET, "", False,
        diagnostics={"model_attempts": [{"outcome": "failure", "error_kind": "SERVICE_UNAVAILABLE"}]},
    )
    check(
        "a terminal provider outage is refused by classify() itself, not just by this runner",
        classified is False and classified_reason.startswith("BLOCKED_EXTERNAL"),
        f"measured={classified}; reason={classified_reason[:70]!r} -- runtime_runner owns the policy "
        f"and this adapter inherits it rather than re-deciding",
    )

    print("\nis_model_measurement is derived, in both directions")
    flag_scripted, note_scripted = cr.model_measured_a_model(
        False, "provider='scripted' protocol='scripted' model='scripted/main'", live_metrics)
    flag_live_no_attempts, note_live = cr.model_measured_a_model(
        True, "provider='openrouter' model='openrouter/x'", scripted_metrics)
    flag_live, note_live_ok = cr.model_measured_a_model(
        True, "provider='openrouter' model='openrouter/x'", live_metrics)
    check(
        "a scripted provider is False even WITH attempts on record",
        flag_scripted is False and "scripted" in note_scripted,
        f"-> {flag_scripted}; {note_scripted[:80]}",
    )
    check(
        "a live provider with zero physical attempts is False",
        flag_live_no_attempts is False and "NO_PHYSICAL_ATTEMPTS" in note_live,
        f"-> {flag_live_no_attempts}; {note_live[:90]}",
    )
    check(
        "a live provider WITH attempts is True (the rule is not 'always False')",
        flag_live is True and "physical attempt" in note_live_ok,
        f"-> {flag_live}; {note_live_ok[:80]}",
    )
    check(
        "missing telemetry is unknown, never optimistic",
        cr.model_measured_a_model(True, "provider='openrouter'", {})[0] is False
        and cr.physical_attempts({}) is False,
        "an unreadable state store is not evidence that a model answered",
    )

    print("\na grader that cannot answer is not a FAIL")
    for label, replacement in (
        ("raises", lambda *_a, **_k: (_ for _ in ()).throw(RuntimeError("grader exploded"))),
        ("returns a non-boolean `passed`", lambda *_a, **_k: {"passed": "yes", "reason": "", "checks": []}),
        ("returns something that is not a verdict", lambda *_a, **_k: ["passed"]),
    ):
        code_g, out_g, err_g = run_main(task_dir.name, tasks_root, COMPLETED, grader=replacement)
        check(
            f"a host grader that {label} -> exit 3 with zero stdout",
            code_g == 3 and out_g == b"",
            f"exit={code_g}; {len(out_g)} byte(s); "
            f"{next((line for line in err_g.splitlines() if 'REFUSING' in line), '(no reason)')[:90]!r}",
        )
    code_g, out_g, err_g = run_main(
        task_dir.name, tasks_root, COMPLETED,
        grader=lambda *_a, **_k: {"passed": False, "reason": "kh\u00f4ng n\u0103m \u0111\u01b0\u1ee3c: \U0001f30d", "checks": 6},
    )
    # Decoded defensively: an undecodable byte has to be a failed CHECK, not a
    # traceback that takes the rest of the suite with it.
    try:
        decoded = out_g.decode("ascii", errors="strict")
        ascii_ok = decoded.startswith("{")
        ascii_detail = f"exit={code_g}; {len(out_g)} ASCII byte(s); a cp1252-defaulting child can parse it"
    except UnicodeDecodeError as exc:
        ascii_ok, ascii_detail = False, f"stdout is not pure ASCII: UnicodeDecodeError: {exc}"
    check("a non-ASCII reason still reaches stdout as pure ASCII", code_g == 0 and ascii_ok, ascii_detail)

    print("\nthe host never touches a fixture the child could reach")
    # `repr()` of a non-ASCII domain would be printed to a console that defaults
    # to cp1252 on this machine, and print() raises UnicodeEncodeError there --
    # so the offending value is rendered with `backslashreplace`, which is ASCII
    # by construction. A guard that dies on the input it is testing covers
    # nothing after it.
    hostile_domains = [
        ("parent traversal", ".."),
        ("relative traversal", "../" + task_dir.name),
        ("windows traversal", "..\\" + task_dir.name),
        ("nested path", "a/b"),
        ("absolute drive", "C:/Windows"),
        ("empty", ""),
        ("dot", "."),
        ("leading dash", "-rf"),
        ("non-ascii letters", "\u0111\u1eb7c-v\u00f9ng"),
        ("not a string", 42),
        ("a null byte", "a\u0000b"),
    ]
    for label, domain in hostile_domains:
        try:
            cr.resolve_task_dir(tasks_root, domain)
            refused, detail = False, "resolve_task_dir() returned a directory"
        except (ValueError, FileNotFoundError, TypeError) as exc:
            refused, detail = True, f"{type(exc).__name__}: {str(exc)[:60]}"
        check(f"domain case {label!r} ({repr(domain)}) is REFUSED before any file is read", refused, detail)
    check(
        "a domain that exists is the only thing that resolves, and it is the fixture's own",
        cr.resolve_task_dir(tasks_root, task_dir.name) == task_dir.resolve(),
        f"{task_dir.name} -> {task_dir.resolve()}",
    )

    # Symlink arm. Attempted for real; reported as SKIPPED when the OS refuses,
    # which on Windows is the normal case without SeCreateSymbolicLink.
    escape = scratch(prefix="wind-coding-guard-escape-")
    (escape / "outside").mkdir()
    link = escape / task_dir.name
    try:
        link.symlink_to(escape / "outside", target_is_directory=True)
    except (OSError, NotImplementedError, AttributeError) as exc:
        skip(
            "a SYMLINKED task directory is refused",
            f"the OS refused to create one here ({type(exc).__name__}: {exc}); Windows needs "
            f"SeCreateSymbolicLink or developer mode, so this arm is UNTESTED on this machine",
        )
    else:
        try:
            cr.resolve_task_dir(escape, task_dir.name)
            refused, detail = False, "a symlinked task directory was accepted"
        except (ValueError, FileNotFoundError) as exc:
            refused, detail = True, f"{type(exc).__name__}: {str(exc)[:70]}"
        check("a SYMLINKED task directory is refused -- a fixture may not be swapped for a directory", refused, detail)

    code_path, out_path, err_path = run_main(
        task_dir.name, tasks_root, None, payload={"task_id": "T", "domain": "no-such-task", "prompt": PROMPT})
    check(
        "a domain with no fixture behind it is exit 3 with zero stdout",
        code_path == 3 and out_path == b"",
        f"exit={code_path}; {len(out_path)} byte(s); "
        f"{next((line for line in err_path.splitlines() if 'REFUSING' in line), '(no reason)')[:80]!r}",
    )

    print("\nnothing outside this pair of files moved")
    for path in UNTOUCHABLE:
        check(
            f"{path.name} is byte-identical to its state before this suite ran",
            digest(path) == before[path],
            f"sha256 {before[path][:16]}... unchanged" if digest(path) == before[path] else "MODIFIED",
        )
    check(
        "the repository's config/agents.toml is byte-identical: profiles are not edited here",
        digest(repo_agents) == before["agents"],
        f"sha256 {before['agents'][:16]}...; the repair agent lives only in the throwaway workspace",
    )
    check(
        "the repository's config/policy.toml is byte-identical: the shipped policy is not relaxed",
        digest(repo_policy) == before["policy"],
        f"sha256 {before['policy'][:16]}...",
    )

    for workspace in WORKSPACES:
        rr.cleanup(workspace)
    for made in SCRATCH:
        shutil.rmtree(made, ignore_errors=True)

    print()
    print(f"{len(FAILURES)} failure(s); {len(SKIPPED)} skipped arm(s).")
    for label in SKIPPED:
        print(f"  SKIPPED (uncovered on this machine): {label}")
    if FAILURES:
        print(f"FAILED: {len(FAILURES)} check(s) -- " + "; ".join(FAILURES))
        return 1
    print("ok: the adapter provisions the seed, measures the artifact the runtime left")
    print("    behind, refuses every non-measurement, and derives is_model_measurement")
    print("    from a real provider AND real attempts.")
    print("    NOTE: the runtime is MOCKED here, so nothing above is evidence about a")
    print("          model's repair ability. It is evidence about the instrument.")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    finally:
        for workspace in WORKSPACES:
            shutil.rmtree(workspace, ignore_errors=True)
        for made in SCRATCH:
            shutil.rmtree(made, ignore_errors=True)
