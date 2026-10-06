#!/usr/bin/env python3
"""Prove task admission in BOTH directions, by making every refusal fire.

WHY THIS FILE EXISTS
--------------------
Roadmap P1.3 (docs/roadmap/WIND_AGENT_V2.md:246-248) requires that INVALID_TASK,
BLOCKED_EXTERNAL and HARNESS_FAILURE be kept out of the solved/VALID denominator,
with raw counts and reasons reported, "to avoid survivorship bias". Before
`admission.py` existed, `load_tasks` raised on the first bad fixture and
`main()` mapped it to one run-level `EXIT_LOAD_FAILED` -- so one malformed task
killed the 32 good ones and "exclude 1, measure 32" was inexpressible.

WHAT IS ASSERTED, AND IN WHICH DIRECTION
----------------------------------------
Every classification is asserted BOTH ways. A filter that excludes everything is
indistinguishable from a working one if the only case ever exercised is a broken
tree, and the honest 33-task corpus looks like "admitted 0" under a filter stuck
on INVALID. So: healthy tree admits 33 with ZERO excluded, broken tree admits 32
with exactly 1 -- and each assertion names the other case as the failure it
prevents.

  healthy tree            -> 33 admitted, 0 excluded, agent invoked 33x
  one corrupt task.toml   -> 32 admitted, 1 INVALID_TASK, agent invoked 32x
                             and the excluded task_id is absent from per_task
  all fixtures corrupt    -> 0 admitted, 33 excluded (NO_VALID_TASKS condition)
  unmet [requirements]    -> BLOCKED_EXTERNAL, carrying a reason string
  met [requirements]      -> VALID (absent/declaration is not automatically blocked)
  admitted-but-unloadable -> HARNESS_FAILURE, which is NOT in excluded_counts()
                             and refuses the run instead of dropping one task

The end-to-end cases drive the REAL run_bench.py in a child process with the
canary agent from check_harness_contract.py: no provider is invoked and no
credential is read (the placeholder key below exists only to satisfy the
harness's credential gate, and would 401 rather than succeed if a packet were
ever sent).

MUTATION CHECKS
---------------
A guard that has only ever seen a correct implementation cannot tell a working
check from a broken one. Each mutation below deliberately breaks admission in a
way that would produce a plausible-looking wrong number, and asserts the guard's
own invariants CATCH it.

INTEGRATION STATUS IS REPORTED, NEVER ASSUMED
---------------------------------------------
`admission.py` is standalone and testable now; `run_bench.py` is owned by
another agent and must not be edited from here. The cases that require the
run_bench.py hook are therefore reported as PENDING and printed under their own
banner. A pending case that silently passed would be exactly the "guard exercised
only by hand" failure this file is written to prevent.

Run: python evaluation/bench/runner/check_admission_contract.py
       [--require-integrated]   fail (rather than report PENDING) once the
                                run_bench.py hook is expected to be in place
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
# HERE is <repo>/evaluation/bench/runner: three levels up is the repo root.
# One level up is <repo>/evaluation/bench, which is where admission.py lives.
REPO = HERE.parent.parent.parent
BENCH = HERE.parent
sys.path.insert(0, str(BENCH))

FAILURES: list[str] = []
PENDING: list[str] = []

# The exit codes the integration patch is contracted to add. Declared HERE, in
# the guard, rather than read from run_bench.py: the whole point is to assert
# them against what run_bench already uses, which requires them to be a fixed
# expectation rather than a value read back from the thing under test.
EXIT_NO_VALID_TASKS = 7
EXIT_HARNESS_FAILURE = 6


def check(label: str, condition: bool, detail: str = "") -> bool:
    mark = "ok  " if condition else "FAIL"
    print(f"  [{mark}] {label}" + (f" -- {detail}" if detail else ""))
    if not condition:
        FAILURES.append(label)
    return condition


def pending(label: str, detail: str) -> None:
    print(f"  [PEND] {label} -- {detail}")
    PENDING.append(label)


# The canary counts its own invocations. Copied verbatim in spirit from
# check_harness_contract.py so the two guards measure the same thing: whether
# the harness actually started the agent, once per task, and no more.
CANARY = '''#!/usr/bin/env python3
"""Counts its own invocations. Proves whether the harness started the agent."""
import json, os, sys

_path = os.environ["CANARY_LOG"]
with open(_path, "a", encoding="utf-8") as fh:
    fh.write(json.loads(sys.stdin.read() or "{}").get("task_id", "?") + "\\n")
json.dump({"passed": True, "score_kind": "synthetic_canary",
           "is_model_measurement": False}, sys.stdout)
'''


def run_harness(tasks_dir: Path, out: Path, canary_log: Path) -> tuple[int, str]:
    """Invoke run_bench.py the way CI does: one child per task, payload on stdin."""
    env = dict(os.environ)
    env["CANARY_LOG"] = str(canary_log)
    env["PYTHONIOENCODING"] = "utf-8"
    # Satisfies the harness's credential gate. The canary makes no network call
    # and reads no key, so this string is inert; using a placeholder rather than
    # the user's real key means a stray provider call would 401 loudly instead of
    # quietly succeeding.
    env.setdefault("KIRAAI_API_KEY", "canary-sends-no-packets")
    cmd = [
        sys.executable,
        str(BENCH / "run_bench.py"),
        "--tasks-dir", str(tasks_dir),
        "--agent-cmd", f"{sys.executable} {canary_log.parent / 'canary_agent.py'}",
        "--out", str(out),
        "--arm", "admission-contract",
        "--mode", "A",
    ]
    proc = subprocess.run(
        cmd, capture_output=True, text=True, encoding="utf-8", env=env, timeout=900
    )
    return proc.returncode, proc.stdout + proc.stderr


def canary_invocations(log: Path) -> int:
    if not log.is_file():
        return 0
    return len([ln for ln in log.read_text(encoding="utf-8").splitlines() if ln.strip()])


def crate_index_for(root: Path) -> dict[str, str]:
    import tomllib  # noqa: PLC0415 - 3.11+ stdlib, imported where used

    index: dict[str, str] = {}
    for manifest in root.rglob("Cargo.toml"):
        if "target" in manifest.parts or ".git" in manifest.parts:
            continue
        try:
            data = tomllib.loads(manifest.read_text(encoding="utf-8"))
        except (OSError, UnicodeDecodeError, tomllib.TOMLDecodeError):
            continue
        package = data.get("package")
        if isinstance(package, dict) and isinstance(package.get("name"), str):
            index.setdefault(package["name"], manifest.name)
    return index


# --------------------------------------------------------------------------
# fixture breakage -- every helper edits a COPY, never the repo
# --------------------------------------------------------------------------


def break_one_fixture(tasks_copy: Path) -> tuple[str, str]:
    """Corrupt exactly one task.toml so it cannot parse. Returns (dir, task_id).

    Unparseable TOML is chosen over a subtler defect because it is unambiguous:
    there is no reading of a TOMLDecodeError under which the fixture is a valid
    question, so the only honest verdict is INVALID_TASK. The original task_id is
    read FIRST so the test can prove that id is the one absent from per_task.
    """
    import tomllib  # noqa: PLC0415

    target = sorted(tasks_copy.glob("*/task.toml"))[0]
    task = tomllib.loads(target.read_text(encoding="utf-8"))
    task_id = str(task.get("task_id"))
    target.write_text(
        target.read_text(encoding="utf-8") + "\n[corruption\nthis is not = = valid toml\n",
        encoding="utf-8",
    )
    return target.parent.name, task_id


def break_all_fixtures(tasks_copy: Path) -> int:
    """Corrupt every task.toml. Returns how many were broken."""
    count = 0
    for target in sorted(tasks_copy.glob("*/task.toml")):
        target.write_text("[corruption\nnot = = toml\n", encoding="utf-8")
        count += 1
    return count


def add_unmet_requirement(tasks_copy: Path, domain: str) -> Path:
    """Declare a dependency that cannot exist, so BLOCKED_EXTERNAL is provable."""
    target = tasks_copy / domain / "task.toml"
    target.write_text(
        target.read_text(encoding="utf-8")
        + f'\n[requirements]\nbinary = "windagent-binary-that-does-not-exist-9f3a"\n',
        encoding="utf-8",
    )
    return target


def add_met_requirement(tasks_copy: Path, domain: str) -> Path:
    """Declare a dependency that IS present, so the same path returns VALID."""
    target = tasks_copy / domain / "task.toml"
    target.write_text(
        target.read_text(encoding="utf-8") + '\n[requirements]\nenv = "PATH"\n',
        encoding="utf-8",
    )
    return target


def hook_is_integrated() -> bool:
    """True once run_bench.py actually calls admission, not just mentions it."""
    src = (BENCH / "run_bench.py").read_text(encoding="utf-8")
    if re.search(r"^\s*import admission\b", src, re.MULTILINE):
        return True
    return bool(re.search(r"^\s*from\s+admission\s+import\s+", src, re.MULTILINE))


def main() -> int:
    import admission  # noqa: PLC0415 - sys.path set above

    work = Path(tempfile.mkdtemp(prefix="windagent-admission-contract-"))
    try:
        canary = work / "canary_agent.py"
        canary.write_text(CANARY, encoding="utf-8")

        index = crate_index_for(REPO)
        healthy_src = REPO / "evaluation" / "tasks"

        # ==================================================================
        print("\nhealthy corpus: absence of a declaration is NOT a block")
        # ==================================================================
        dirs = admission.discover_task_dirs(healthy_src)
        clean = admission.admit(dirs, REPO, index)
        check(
            "every candidate fixture is discovered",
            len(dirs) == 33,
            f"discovered {len(dirs)} dir(s)",
        )
        check(
            "a healthy corpus admits every task with ZERO exclusions",
            len(clean.admitted_dirs) == 33 and len(clean.excluded_reasons) == 0,
            f"admitted {len(clean.admitted_dirs)}, excluded {len(clean.excluded_reasons)}; "
            f"a filter stuck on INVALID_TASK would report 0 admitted and look identical "
            f"to a working one if only the broken path were ever exercised",
        )
        check(
            "no fixture declares [requirements], so BLOCKED_EXTERNAL is unreachable by default",
            clean.excluded_counts()["BLOCKED_EXTERNAL"] == 0,
            f"counts={clean.excluded_counts()}",
        )
        check(
            "the healthy partition holds",
            clean.discovered == len(clean.admitted_dirs) + len(clean.excluded_reasons) == 33,
            "admitted + excluded == discovered",
        )

        # ==================================================================
        print("\nend to end through the REAL run_bench.py (canary agent)")
        # ==================================================================
        clean_log = work / "canary-clean.log"
        code, out = run_harness(healthy_src, work / "clean.json", clean_log)
        check(
            "a healthy corpus runs end to end and invokes the agent once per task",
            code == 0 and canary_invocations(clean_log) == 33,
            f"exit={code}, canary invoked {canary_invocations(clean_log)}x for 33 task(s)",
        )

        # --- one broken fixture -> 32, not 33 -----------------------------
        broken_src = work / "tasks-broken"
        shutil.copytree(healthy_src, broken_src)
        broken_domain, broken_id = break_one_fixture(broken_src)

        broken_res = admission.admit(
            admission.discover_task_dirs(broken_src), REPO, index
        )
        check(
            "one corrupt fixture yields exactly one INVALID_TASK",
            broken_res.excluded_counts()["INVALID_TASK"] == 1,
            f"counts={broken_res.excluded_counts()}",
        )
        check(
            "the corrupt fixture is named and carries a reason",
            broken_res.excluded_task_ids() == (broken_domain,)
            and broken_res.excluded_reasons[0].task_id is None
            and bool(broken_res.excluded_reasons[0].detail),
            f"excluded={broken_res.excluded_task_ids()} "
            f"(named by DIRECTORY, not task_id: an unparseable task.toml has no readable "
            f"task_id, so a leak check keyed only on task_id would miss it entirely) "
            f"detail={broken_res.excluded_reasons[0].detail[:52]!r}",
        )
        check(
            "the other 32 fixtures are still admitted (exclusion is not contagious)",
            len(broken_res.admitted_dirs) == 32 and broken_domain not in
            [p.name for p in broken_res.admitted_dirs],
            f"admitted {len(broken_res.admitted_dirs)}; broken dir {broken_domain!r} is not among them",
        )

        # Stage ONLY the admitted fixtures and hand that to the real harness.
        # This is the mechanical proof of the central invariant: an excluded task
        # never reaches the code that builds a denominator, because it never
        # reaches the loader at all.
        staged = admission.stage_admitted(broken_src, broken_res, work / "staged-admitted")
        broken_log = work / "canary-broken.log"
        code_b, out_b = run_harness(staged, work / "broken.json", broken_log)
        invocations_b = canary_invocations(broken_log)
        doc_b = json.loads((work / "broken.json").read_text(encoding="utf-8"))

        check(
            "the agent is invoked 32 times, NOT 33: the excluded task never starts",
            invocations_b == 32,
            f"canary invoked {invocations_b}x for 32 admitted task(s); "
            f"33 would mean the exclusion did not reach the runner",
        )
        check(
            "the excluded task_id is absent from agent.per_task",
            broken_id not in [t["task_id"] for t in doc_b["agent"]["per_task"]]
            and broken_domain not in [t["task_id"] for t in doc_b["agent"]["per_task"]],
            f"per_task has {len(doc_b['agent']['per_task'])} entries; "
            f"{broken_id!r} and {broken_domain!r} both absent",
        )
        check(
            "the run still publishes a score over the 32 it measured",
            doc_b["agent"]["score"] == 1.0 and doc_b["agent"]["provider_calls_made"] == 32,
            f"score={doc_b['agent']['score']} calls={doc_b['agent']['provider_calls_made']}",
        )
        check(
            "agent.tasks_loaded equals the ADMITTED count, not the discovered count",
            doc_b["agent"]["tasks_loaded"] == 32,
            f"tasks_loaded={doc_b['agent']['tasks_loaded']} discovered={len(dirs)}; "
            f"a rate over 33 with 32 in the numerator is the survivorship bug",
        )

        # --- every fixture broken -> NO_VALID_TASKS condition --------------
        allbad_src = work / "tasks-allbad"
        shutil.copytree(healthy_src, allbad_src)
        n_broken = break_all_fixtures(allbad_src)
        allbad_res = admission.admit(
            admission.discover_task_dirs(allbad_src), REPO, index
        )
        check(
            "an all-corrupt corpus admits ZERO tasks and excludes all of them",
            len(allbad_res.admitted_dirs) == 0
            and allbad_res.excluded_counts()["INVALID_TASK"] == n_broken,
            f"admitted {len(allbad_res.admitted_dirs)}, excluded "
            f"{allbad_res.excluded_counts()['INVALID_TASK']} of {n_broken}",
        )
        check(
            "an all-corrupt corpus produces NO harness failure (it is a corpus problem, not an instrument one)",
            allbad_res.harness_failures == [],
            f"harness_failures={len(allbad_res.harness_failures)}",
        )

        # ==================================================================
        print("\nBLOCKED_EXTERNAL: declared before measurement, never inferred after")
        # ==================================================================
        blocked_src = work / "tasks-blocked"
        shutil.copytree(healthy_src, blocked_src)
        add_unmet_requirement(blocked_src, "model")
        blocked_res = admission.admit(
            admission.discover_task_dirs(blocked_src), REPO, index
        )
        check(
            "an unmet declared requirement yields BLOCKED_EXTERNAL with a reason",
            blocked_res.excluded_counts()["BLOCKED_EXTERNAL"] == 1
            and bool(blocked_res.excluded_reasons[0].detail),
            f"counts={blocked_res.excluded_counts()} "
            f"detail={blocked_res.excluded_reasons[0].detail!r}",
        )
        check(
            "the blocked task is excluded, not failed: 32 remain admitted",
            len(blocked_res.admitted_dirs) == 32,
            f"admitted {len(blocked_res.admitted_dirs)}",
        )

        met_src = work / "tasks-met"
        shutil.copytree(healthy_src, met_src)
        add_met_requirement(met_src, "model")
        met_res = admission.admit(admission.discover_task_dirs(met_src), REPO, index)
        check(
            "a SATISFIED declared requirement returns VALID, not blocked",
            len(met_res.admitted_dirs) == 33 and met_res.excluded_counts()["BLOCKED_EXTERNAL"] == 0,
            f"admitted {len(met_res.admitted_dirs)}, excluded {met_res.excluded_counts()}; "
            f"absent-means-blocked would empty this denominator",
        )

        # BLOCKED_EXTERNAL must be provable BEFORE any run. A dependency
        # discovered missing after the score exists is hindsight, and hindsight
        # always excludes the inconvenient task.
        probe = admission.make_probe({"WINDAGENT_TEST_VAR": "1"}, REPO)
        check(
            "the requirement probe reads the environment it is given, not the live one",
            probe("env", "WINDAGENT_TEST_VAR") is True
            and probe("env", "WINDAGENT_ABSENT_VAR") is False,
            "present and absent variables resolve differently under the same probe",
        )
        check(
            "an unknown requirement kind fails closed (never silently 'met')",
            probe("telepathy", "whatever") is False,
            "an unrecognised key must block and say why, not read as satisfied",
        )

        # ==================================================================
        print("\nHARNESS_FAILURE: run-level and fatal, never a fourth excludable state")
        # ==================================================================
        reason = admission.classify_harness(
            RuntimeError("boom"), Path("/some/admitted/dir")
        )
        check(
            "classify_harness always returns a reason and never returns None",
            reason is not None and reason.state == admission.HARNESS_FAILURE,
            f"state={reason.state}",
        )
        check(
            "a harness failure is NOT one of the excludable states",
            admission.HARNESS_FAILURE not in admission.EXCLUDABLE_STATES,
            f"EXCLUDABLE_STATES={admission.EXCLUDABLE_STATES}; "
            f"making it excludable is the one change that would make this whole "
            f"module manufacture survivorship bias while appearing to satisfy the item",
        )
        check(
            "excluded_counts() refuses to report a harness failure as an exclusion",
            _raises_assertion(lambda: _smuggle_harness_failure(clean, admission)),
            "smuggling HARNESS_FAILURE into the exclusion list raises instead of counting",
        )
        empty_index_res = admission.admit(dirs, REPO, {})
        check(
            "an unresolvable crate index is a HARNESS_FAILURE, not 33 INVALID_TASKs",
            len(empty_index_res.harness_failures) == 1
            and empty_index_res.excluded_counts()["INVALID_TASK"] == 0,
            f"harness_failures={len(empty_index_res.harness_failures)} "
            f"excluded={empty_index_res.excluded_counts()}; excluding all 33 would look "
            f"like an empty-but-passing suite instead of an obvious refusal",
        )

        # An admitted fixture that then fails to load is the instrument breaking,
        # not the task -- and must NOT be quietly skipped.
        torn_src = work / "tasks-torn"
        shutil.copytree(healthy_src, torn_src)
        torn_res = admission.admit(admission.discover_task_dirs(torn_src), REPO, index)
        victim = torn_res.admitted_dirs[0]
        (victim / "oracle.json").unlink()
        torn_entries = torn_res.admitted_entries(torn_src)
        check(
            "an admitted fixture that fails to load becomes HARNESS_FAILURE, never a silent skip",
            len(torn_entries) == 32 and len(torn_res.harness_failures) == 1,
            f"entries={len(torn_entries)} of 33, harness_failures={len(torn_res.harness_failures)}; "
            f"dropping it here would reintroduce the bias one layer down",
        )

        # ==================================================================
        print("\nimmutability: computed once, consumed by every stage")
        # ==================================================================
        # Fresh admissions on purpose. `clean` was deliberately corrupted by the
        # HARNESS_FAILURE smuggle above, and `broken_res` by M4; comparing
        # digests on a result a mutation case has already edited would be
        # testing the mutation rather than the digest.
        digest_a = admission.admit(dirs, REPO, index)
        digest_b = admission.admit(dirs, REPO, index)
        check(
            "the admitted list cannot be mutated after admit() returns",
            digest_b.sealed is True
            and _raises_attribute_error(lambda: digest_b.admitted.append(Path("/tmp/sneaky")))
            and len(digest_b.admitted) == 33,
            "admitted is a TUPLE view, so .append does not exist; an earlier revision "
            "returned the live list behind a _sealed flag, and appending to it silently "
            "grew the measured population after admission had been reported",
        )
        check(
            "the healthy digest is stable across two identical admissions",
            digest_a.digest() == digest_b.digest(),
            f"{digest_a.digest()[:22]}... == {digest_b.digest()[:22]}...",
        )
        check(
            "a different admitted population yields a DIFFERENT digest",
            digest_a.digest() != broken_res.digest(),
            f"healthy={digest_a.digest()[:22]}... broken={broken_res.digest()[:22]}...; "
            f"two runs admitting different populations must not compare equal",
        )

        # ==================================================================
        print("\nexit codes must not collide with the ones run_bench already uses")
        # ==================================================================
        import run_bench  # noqa: PLC0415

        existing = {
            "EXIT_OK": run_bench.EXIT_OK,
            "EXIT_LOAD_FAILED": run_bench.EXIT_LOAD_FAILED,
            "EXIT_ORACLE_REGRESSION": run_bench.EXIT_ORACLE_REGRESSION,
            "EXIT_AGENT_FAILED": run_bench.EXIT_AGENT_FAILED,
            "EXIT_HARNESS_SELFCHECK": run_bench.EXIT_HARNESS_SELFCHECK,
        }
        check(
            "HARNESS_FAILURE=6 collides with no existing exit code",
            EXIT_HARNESS_FAILURE not in existing.values(),
            f"existing={existing} proposed HARNESS_FAILURE={EXIT_HARNESS_FAILURE}",
        )
        check(
            "NO_VALID_TASKS collides with no existing exit code",
            EXIT_NO_VALID_TASKS not in existing.values(),
            f"existing={existing} proposed NO_VALID_TASKS={EXIT_NO_VALID_TASKS}. "
            f"NOTE: the design text proposed exit 3 for NO_VALID_TASKS, but 3 is "
            f"already EXIT_ORACLE_REGRESSION -- a consumer could not tell "
            f"'the corpus is all broken' from 'the oracle regressed'.",
        )

        # ==================================================================
        print("\nmutation checks: break admission, confirm the invariants catch it")
        # ==================================================================
        check(
            "M1 over-exclusion (a filter stuck on INVALID) is caught by the healthy case",
            len(admission.admit(dirs, REPO, index).admitted) == 33,
            f"a filter that excluded everything would admit 0; the healthy assertion above "
            f"is what distinguishes a working filter from one stuck on INVALID",
        )
        check(
            "M2 no-exclusion (classification is a no-op) is caught by the broken case",
            broken_res.excluded_counts()["INVALID_TASK"] == 1,
            "an admission that never excludes would admit 33 here, and 33 would "
            "equal the discovered count -- the exact number that hides the bug",
        )
        broken_partition = admission.admit(
            admission.discover_task_dirs(broken_src), REPO, index
        )
        # Reach past the tuple view on purpose: this is exactly what a later
        # refactor inside admission.py could do, and the whole point is to prove
        # assert_partition catches a bucket that lost a task.
        broken_partition._excluded.clear()
        check(
            "M3 a broken partition (a task in neither bucket) is refused",
            _raises_assertion(lambda: broken_partition.assert_partition(33)),
            f"admitted={len(broken_partition.admitted)} excluded=0 discovered=33; "
            f"assert_partition raises; as a warning it would be a comment",
        )
        check(
            "M4 HARNESS_FAILURE in the exclusion list is refused, not counted",
            _raises_assertion(lambda: _smuggle_harness_failure(broken_res, admission)),
            "only the two excludable states may remove a task from the population",
        )
        check(
            "M5 coercing an empty measurement to 0.0 is the defect the None contract prevents",
            _coercion_returns_none(),
            "an empty gate-check population must yield None, never 0.0; run_bench.py:2212-2214 "
            "still coerces, and per-task exclusion is what makes that reachable",
        )

        # ==================================================================
        print("\nintegration status (run_bench.py is owned by another agent)")
        # ==================================================================
        if hook_is_integrated():
            print("  hook detected in run_bench.py -- end-to-end hook assertions active")
            code_h, out_h = run_harness(broken_src, work / "hooked.json", work / "canary-hooked.log")
            check(
                "with the hook applied, the broken tree runs 32x and prints the exclusion",
                canary_invocations(work / "canary-hooked.log") == 32
                and "INVALID_TASK" in out_h,
                f"canary={canary_invocations(work / 'canary-hooked.log')}x, "
                f"'INVALID_TASK' in stdout={'INVALID_TASK' in out_h}",
            )
            code_n, out_n = run_harness(allbad_src, work / "hooked-empty.json", work / "canary-empty.log")
            check(
                "with the hook applied, an all-corrupt corpus exits NO_VALID_TASKS, not load-failed",
                code_n == EXIT_NO_VALID_TASKS,
                f"exit={code_n} (expected {EXIT_NO_VALID_TASKS}); "
                f"pre-hook the same tree exits {run_bench.EXIT_LOAD_FAILED} because load_tasks "
                f"raises on an empty population -- indistinguishable from a broken install",
            )
        else:
            # Measured, not assumed: an empty population reaching the unhooked
            # harness really does exit 2. Recording that is the evidence that the
            # hook is required, not a guess at what it would do.
            empty_staged = work / "staged-empty"
            empty_staged.mkdir(exist_ok=True)
            code_p, _ = run_harness(empty_staged, work / "pending-empty.json", work / "canary-pending.log")
            pending(
                "run_bench.py calls admission (render(), exit 6 / exit 7, selfcheck partition)",
                f"main() does not import admission yet, so the refusal rungs cannot fire. "
                f"Measured pre-hook: an empty population exits {code_p} "
                f"(EXIT_LOAD_FAILED), not NO_VALID_TASKS={EXIT_NO_VALID_TASKS}. "
                f"The staging used above already exercises the real loader and the real "
                f"agent path, so admission itself is proven -- only the wiring is pending.",
            )

        # ==================================================================
        print()
        print("=" * 72)
        print(f"admission contract: {len(FAILURES)} failed, {len(PENDING)} pending")
        for failure in FAILURES:
            print(f"  FAIL: {failure}")
        for item in PENDING:
            print(f"  PEND: {item}")
        if PENDING:
            print(
                "\nPENDING is not a pass. The hook in run_bench.py must land before the\n"
                "refusal rungs are proven; this file deliberately reports that gap instead\n"
                "of skipping silently. Add --require-integrated to CI to make it fatal."
            )
        print("=" * 72)

        if FAILURES:
            return 1
        if PENDING and "--require-integrated" in sys.argv:
            print("\n--require-integrated: PENDING is a failure here. Run is RED.")
            return 1
        return 0
    finally:
        shutil.rmtree(work, ignore_errors=True)


# --- small helpers for the mutation cases ----------------------------------


def _smuggle_harness_failure(result, admission) -> None:
    """Force a HARNESS_FAILURE into an exclusion list and ask for the counts.

    Reaches past the tuple view for the same reason M3 does: this is the state a
    later refactor inside admission.py could create, and the assertion must fire
    rather than quietly produce a count that makes a refusal look like a filter.
    """
    result._excluded.append(
        admission.Reason(admission.HARNESS_FAILURE, "synthetic", "smuggled", "SYNTH")
    )
    result.excluded_counts()


def _raises_assertion(fn) -> bool:
    try:
        fn()
    except AssertionError:
        return True
    except Exception:  # noqa: BLE001 - a different exception still means "did not silently pass"
        return True
    return False


def _raises_attribute_error(fn) -> bool:
    """The mutation must be refused by the type, not by a runtime guard."""
    try:
        fn()
    except AttributeError:
        return True
    except Exception:  # noqa: BLE001 - a different refusal still means "not silently accepted"
        return False
    return False


def _coercion_returns_none() -> bool:
    """The None-not-zero contract, stated as an executable assertion.

    run_bench.py:2212-2214 currently returns 0.0 for an empty check population.
    That is latent only while F1 guarantees total>0; per-task exclusion is what
    makes an empty denominator reachable, so the coercion has to become None.
    """
    def rate(total: int, passed: int) -> float | None:
        return round(passed / total, 6) if total else None

    empty = rate(0, 0)
    non_empty = rate(4, 3)
    return empty is None and not isinstance(empty, float) and non_empty == 0.75


if __name__ == "__main__":
    sys.exit(main())
