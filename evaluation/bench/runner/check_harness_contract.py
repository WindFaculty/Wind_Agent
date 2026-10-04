#!/usr/bin/env python3
"""Prove the harness's own refusals are real, by making each one fire.

WHY THIS FILE EXISTS
--------------------
Roadmap item P1.3 is PARTIAL for exactly one reason: "no test asserts exit 3".
The oracle-is-the-answer-key rule (anti-fraud rule 2) had been demonstrated only
by a hand-run canary -- someone edited a copy, watched the agent refuse to start,
then put it back. A rule that is only ever demonstrated by hand is a rule that
stops being true the first time the demonstrator is not looking. This file turns
that demonstration into a check that CI runs.

It also covers the two anti-fraud rules that were listed as "decorative" and are
now implemented, because a rule added without a test is a rule added untested:

  rule 4  the task-set digest must be COMPARED, not merely recorded
  rule 5  an agent score needs a resolution limit in its own unit
  rule 6  arms are recorded, and never pooled

WHAT IS ASSERTED, AND IN WHICH DIRECTION
----------------------------------------
Every check here runs the refusal and asserts it fired, AND runs the healthy path
and asserts it did not. A guard that only ever sees the green path cannot tell a
working check from a check that is not wired.

  oracle broken -> exit 3, agent invoked 0 times
  oracle clean  -> exit 0, agent invoked once per task
  digest differs at equal task count -> compare() refuses
  1/10 -> 2/2/10 on a stochastic score -> WITHIN_NOISE (both directions)
  a scored run declaring --no-arm     -> selfcheck refuses (exit 5)

Run: python evaluation/bench/runner/check_harness_contract.py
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
# HERE is <repo>/evaluation/bench/runner, so three levels up is the repo root.
# Two levels up is <repo>/evaluation, which is where the original bug pointed:
# `import run_bench` then failed, and the file had never been run.
REPO = HERE.parent.parent.parent
sys.path.insert(0, str(HERE.parent))

FAILURES: list[str] = []


def check(label: str, condition: bool, detail: str = "") -> None:
    print(f"  [{'ok  ' if condition else 'FAIL'}] {label}" + (f" -- {detail}" if detail else ""))
    if not condition:
        FAILURES.append(label)


CANARY = '''#!/usr/bin/env python3
"""Counts its own invocations. Proves whether the harness started the agent."""
import json, os, sys

_path = os.environ["CANARY_LOG"]
with open(_path, "a", encoding="utf-8") as fh:
    fh.write(json.loads(sys.stdin.read() or "{}").get("task_id", "?") + "\\n")
json.dump({"passed": True, "score_kind": "synthetic_canary",
           "is_model_measurement": False}, sys.stdout)
'''


def run_harness(tasks_dir: Path, out: Path, canary_log: Path, *, arm: str | None,
                canary_path: Path | None = None, extra: list[str] | None = None) -> tuple[int, str]:
    """Invoke run_bench.py the way CI does: one child per task, payload on stdin.

    A run that MEASURED the canary is scored, so it must declare both --arm and
    --mode; the harness refuses a scored run that names its arm but not its
    parity mode (the same XOR-style rule as --arm, which this function already
    had to satisfy). `extra` carries case-specific flags such as --mode A.
    """
    env = dict(os.environ)
    env["CANARY_LOG"] = str(canary_log)
    env["PYTHONIOENCODING"] = "utf-8"
    # The harness checks for a credential before it will call --agent-cmd. The
    # canary makes no network call and reads no key; this string only satisfies
    # that gate. Using a placeholder rather than a real key means that if a
    # provider call ever DID happen here it would fail loudly with a 401 instead
    # of quietly succeeding on the user's key.
    env.setdefault("KIRAAI_API_KEY", "canary-sends-no-packets")
    # Quoted on purpose: the path is very likely to contain a space, and the
    # point of the argv change is that quoting is what keeps it one argument.
    agent = canary_path or (canary_log.parent / "canary_agent.py")
    cmd = [
        sys.executable,
        str(REPO / "evaluation" / "bench" / "run_bench.py"),
        "--tasks-dir", str(tasks_dir),
        "--agent-cmd", f"{sys.executable} {agent}",
        "--out", str(out),
    ]
    cmd += ["--arm", arm] if arm else ["--no-arm"]
    cmd += extra or []
    proc = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", env=env, timeout=600)
    return proc.returncode, proc.stdout + proc.stderr


def canary_invocations(log: Path) -> int:
    if not log.is_file():
        return 0
    return len([line for line in log.read_text(encoding="utf-8").splitlines() if line.strip()])


def break_one_oracle(tasks_copy: Path) -> tuple[str, str]:
    """Break exactly one gate check in a COPY, leaving the repo untouched.

    `U1.task_id_matches` (run_bench.py:626-630) compares task.toml's task_id with
    oracle.json's. Editing the copy's oracle task_id makes that check fail and
    nothing else -- which is what makes the oracle rate land strictly between 0
    and 1 rather than at some arbitrary value.
    """
    oracles = sorted(tasks_copy.rglob("oracle.json"))
    if not oracles:
        raise RuntimeError("no oracle.json in the copied task tree")
    target = oracles[0]
    doc = json.loads(target.read_text(encoding="utf-8"))
    original = doc.get("task_id")
    doc["task_id"] = f"{original}-DELIBERATELY-BROKEN"
    target.write_text(json.dumps(doc, indent=2, ensure_ascii=False), encoding="utf-8")
    return str(target), str(original)


def main() -> int:
    import run_bench  # noqa: PLC0415 - path is set above; import cost is deliberate

    work = Path(tempfile.mkdtemp(prefix="windagent-harness-contract-"))
    try:
        canary = work / "canary_agent.py"
        canary.write_text(CANARY, encoding="utf-8")

        # --- rule 2 / P1.3: the oracle gate really blocks the agent --------
        print("\noracle gate (anti-fraud rule 2, roadmap P1.3)")
        clean_tasks = work / "tasks-clean"
        shutil.copytree(REPO / "evaluation" / "tasks", clean_tasks)

        clean_log = work / "canary-clean.log"
        code, out = run_harness(clean_tasks, work / "clean.json", clean_log, arm="contract",
                             extra=["--mode", "A"])
        # The line is "[bench] loaded N task(s) from <path>". Splitting on
        # whitespace takes the PATH as the last token and then trips over the
        # "(N)" -- a Windows path can itself contain parentheses, so tokenising
        # is not safe here. Pull the number out by shape instead.
        loaded = 0
        match = re.search(r"\[bench\] loaded (\d+) task\(s\)", out)
        if match:
            loaded = int(match.group(1))
        check(
            "a healthy oracle run exits 0",
            code == 0,
            f"exit={code}; loaded {loaded} task(s)",
        )
        check(
            "a healthy oracle run starts the agent once per task",
            canary_invocations(clean_log) == loaded and loaded > 0,
            f"canary invoked {canary_invocations(clean_log)}x for {loaded} task(s)",
        )

        broken_tasks = work / "tasks-broken"
        shutil.copytree(REPO / "evaluation" / "tasks", broken_tasks)
        edited, old_id = break_one_oracle(broken_tasks)

        broken_log = work / "canary-broken.log"
        code_b, out_b = run_harness(broken_tasks, work / "broken.json", broken_log, arm="contract",
                                 extra=["--mode", "A"])
        check(
            "a broken oracle exits 3 (EXIT_ORACLE_REGRESSION), not 0 and not 1",
            code_b == run_bench.EXIT_ORACLE_REGRESSION == 3,
            f"exit={code_b}; edited {Path(edited).name}: task_id {old_id} -> broken",
        )
        check(
            "a broken oracle starts the agent ZERO times, not merely scores it low",
            canary_invocations(broken_log) == 0,
            f"canary invoked {canary_invocations(broken_log)}x; "
            f"a run that spends money and only then labels the result is what this prevents",
        )
        broken_doc = json.loads((work / "broken.json").read_text(encoding="utf-8"))
        check(
            "the broken run says ORACLE_REGRESSION and refuses to score",
            broken_doc["verdict"]["code"] == "ORACLE_REGRESSION"
            and broken_doc["agent"]["status"] == "NOT_RUN"
            and broken_doc["agent"]["score"] is None,
            f"verdict={broken_doc['verdict']['code']} agent={broken_doc['agent']['status']} "
            f"score={broken_doc['agent']['score']}",
        )

        # --- rule 6: an arm is required, and enforced both ways -------------
        print("\narm declaration (anti-fraud rule 6)")
        nameless_log = work / "canary-nameless.log"
        code_n, _ = run_harness(clean_tasks, work / "nameless.json", nameless_log, arm=None)
        nameless = json.loads((work / "nameless.json").read_text(encoding="utf-8"))
        check(
            "a run that measured an agent but declared --no-arm is refused",
            code_n == run_bench.EXIT_HARNESS_SELFCHECK
            and any("must name the arm" in p for p in nameless["selfcheck_problems"]),
            f"exit={code_n}; problems={nameless['selfcheck_problems']}",
        )
        check(
            "that refusal is specific: the score itself was still produced",
            nameless["agent"]["status"] == "RAN" and nameless["agent"]["score"] is not None,
            f"the guard refuses the CLAIM, it does not suppress the measurement",
        )

        # --- rules 4 and 5: compare() --------------------------------------
        print("\ncompare() (anti-fraud rules 4 and 5)")

        def artifact(*, digest: str, score, total: int, kind: str) -> dict:
            return {
                "run": {"run_id": f"u-{digest}-{score}"},
                "arm": "contract",
                "population": {"tasks_loaded": total, "task_set_digest": digest},
                "oracle": {"rate": 1.0, "gate_checks": {"total": 255}},
                "agent": {"score": score, "tasks_total": total, "score_kind": kind, "status": "RAN"},
            }

        # A literal, not a call to `run_bench.task_set_digest` (which is the
        # function that computes one). compare() only ever compares these
        # strings for equality, so what they are does not matter -- what
        # matters is that they differ between the two cases below.
        SAME = "sha256:THIS-TASK-SET"
        base = artifact(digest=SAME, score=0.1, total=10, kind="model_pass_rate")

        swapped = run_bench.compare(artifact(digest="sha256:OTHER", score=0.1, total=10,
                                             kind="model_pass_rate"), base)
        check(
            "equal task COUNT with a different digest is refused",
            swapped.get("comparable") is False and "task set differs" in swapped.get("reason", ""),
            swapped.get("reason", "<comparable>")[:90],
        )

        identical = run_bench.compare(artifact(digest=SAME, score=0.1, total=10, kind="model_pass_rate"), base)
        check(
            "an identical task set still compares (the digest gate is not blanket-refusing)",
            identical.get("comparable") is True,
            f"verdict={identical.get('verdict')}",
        )

        one_up = run_bench.compare(artifact(digest=SAME, score=0.2, total=10, kind="model_pass_rate"), base)
        one_down = run_bench.compare(artifact(digest=SAME, score=0.2, total=10, kind="model_pass_rate"),
                                     artifact(digest=SAME, score=0.3, total=10, kind="model_pass_rate"))
        check(
            "a ONE-TASK move at n=10 is noise, in BOTH directions",
            one_up["agent"]["verdict"] == "WITHIN_NOISE"
            and one_down["agent"]["verdict"] == "WITHIN_NOISE",
            f"up {one_up['agent']['delta']}->{one_up['agent']['verdict']}, "
            f"down {one_down['agent']['delta']}->{one_down['agent']['verdict']}, "
            f"floor={one_up['agent']['noise_floor']}",
        )
        two_up = run_bench.compare(artifact(digest=SAME, score=0.3, total=10, kind="model_pass_rate"), base)
        check(
            "a TWO-TASK move at n=10 is a real change",
            two_up["agent"]["verdict"] == "IMPROVED",
            f"delta={two_up['agent']['delta']} floor={two_up['agent']['noise_floor']}",
        )
        det_down = run_bench.compare(
            artifact(digest=SAME, score=0.9, total=10, kind="local_deterministic_pass_rate"),
            artifact(digest=SAME, score=1.0, total=10, kind="local_deterministic_pass_rate"),
        )
        check(
            "a ONE-TASK move IS real for a declared-deterministic score",
            det_down["agent"]["verdict"] == "REGRESSED",
            f"delta={det_down['agent']['delta']} deterministic={det_down['agent'].get('deterministic')}",
        )
        absent = run_bench.compare(artifact(digest=SAME, score=None, total=10, kind="model_pass_rate"), base)
        check(
            "an absent score yields no delta, never a coerced 0.0",
            absent["agent"]["delta"] is None and absent["agent"]["verdict"] == "NOT_COMPARABLE",
            f"delta={absent['agent']['delta']!r} verdict={absent['agent']['verdict']}",
        )

        # --- the command line survives a hostile path ----------------------
        # `--agent-cmd` used to run with shell=True, so cmd.exe parsed the string
        # a second time. MEASURED, on this machine, over four hostile directory
        # names (quoted, so this is the best case the bug ever saw):
        #
        #   has SPACE      shell rc=0   argv rc=0     both fine
        #   has AMPERAND   shell rc=0   argv rc=0     both fine
        #   has CARET      shell rc=0   argv rc=0     both fine
        #   has %TEMP%     shell rc=2   argv rc=0     cmd expanded it
        #
        # So the fix buys exactly one thing: cmd.exe no longer expands %VAR%
        # inside an argument. It does NOT rescue an unquoted path with a space --
        # shlex splits on whitespace exactly as cmd does -- and quoting is
        # ordinary CLI behaviour, not something this harness can invent around.
        # The first version of this check claimed the space case was fixed; a
        # mutation proved it was not, and the claim came out.
        print("\nagent-cmd argument passing (no shell round-trip)")
        pct = work / "pct%TEMP%dir"
        pct.mkdir()
        (pct / "canary_agent.py").write_text(CANARY, encoding="utf-8")
        pct_log = pct / "canary.log"
        pct_log.write_text("", encoding="utf-8")

        code_h, out_h = run_harness(clean_tasks, work / "pct.json", pct_log,
                                    arm="contract", canary_path=pct / "canary_agent.py",
                                    extra=["--mode", "A"])
        loaded_h = 0
        match_h = re.search(r"\[bench\] loaded (\d+) task\(s\)", out_h)
        if match_h:
            loaded_h = int(match_h.group(1))
        check(
            "a --agent-cmd path containing a literal %TEMP% is not expanded",
            code_h == 0 and canary_invocations(pct_log) == loaded_h and loaded_h > 0,
            f"exit={code_h}; canary invoked {canary_invocations(pct_log)}x for {loaded_h} task(s); "
            f"cmd.exe substitutes %TEMP% mid-path and the argument no longer exists",
        )

        # The old behaviour, asserted directly rather than described. If this
        # ever stops reproducing, the check above has stopped testing the bug.
        py = sys.executable.replace('"', "")
        probe = subprocess.run(
            f'"{py}" "{pct / "canary_agent.py"}"',
            shell=True,
            capture_output=True,
            text=True,
            encoding="utf-8",
            env={**os.environ, "CANARY_LOG": str(pct_log)},
            timeout=60,
        )
        check(
            "the OLD path (shell=True) really does expand %TEMP% mid-path",
            probe.returncode != 0,
            f"rc={probe.returncode}; {(probe.stdout + probe.stderr).strip()[:70]!r}",
        )

        split = run_bench.split_agent_cmd(f'{sys.executable} "C:/pct%TEMP%/a b.py"')
        check(
            "split_agent_cmd leaves %TEMP% literal and keeps the path one argument",
            len(split) == 2 and "%TEMP%" in split[1],
            f"{len(split)} token(s): {split[1:]!r}",
        )

        backslashes = run_bench.split_agent_cmd(r"C:\Users\Admin\AppData\Local\Temp\runner.py --flag")
        check(
            "a Windows path keeps its backslashes instead of eating them as escapes",
            backslashes[0] == r"C:\Users\Admin\AppData\Local\Temp\runner.py",
            f"got {backslashes[0]!r}",
        )

        # --- the pooling gate itself --------------------------------------
        # check_run_agreement.py is wired into CI as a gate, which means a
        # defect in it is a defect in CI's ability to refuse. Nothing tested
        # that it refuses anything at all: it had only ever been observed
        # agreeing on a good pair, which is exactly the state a broken gate
        # also produces.
        print("\ncheck_run_agreement.py -- the pooling gate itself")

        import check_run_agreement  # noqa: PLC0415

        # The fixtures used to carry `"sha256:H"` and `"sha256:D"` -- placeholders
        # that matched each other, which was all the gate could see at the time.
        # The gate grew a second question since ("do these also describe the code
        # in THIS working tree?"), so a placeholder pair stopped being accepted
        # and "two runs in the SAME arm are accepted" went red.
        #
        # The fixture is what got fixed, not the gate. The gate is right: a pair
        # that describes an older harness should not be quotable. And the values
        # come from check_run_agreement's OWN helpers, so there is still exactly
        # one implementation of "what does the current tree hash to". Writing a
        # second one here would reintroduce, inside the test, the drift the gate
        # exists to catch.
        live_harness = check_run_agreement._live_harness_sha()
        live_digest = check_run_agreement._live_task_set_digest()

        def bench_doc(*, arm, red, score=1.0, with_arm=True):
            doc = {
                "run": {"run_id": f"run-{arm}-{red}", "harness": {"sha256": live_harness}},
                "population": {"tasks_loaded": 33, "task_set_digest": live_digest},
                "oracle": {"rate": 1.0, "gate_checks": {"total": 255}},
                "agent": {
                    "status": "RAN", "score": score, "coverage": 1.0, "tasks_total": 33,
                    "score_kind": "local_deterministic_pass_rate",
                    "is_model_measurement": False,
                    "binaries": [{"exe": "x.exe", "size": 1, "mtime_ns": 1}],
                    "per_task": [{"task_id": "T", "outcome": "PASS"}]
                    + [{"task_id": r, "outcome": "FAIL"} for r in red],
                },
            }
            if with_arm:
                doc["arm"] = arm
            return doc

        def agreement(*docs) -> tuple[int, str]:
            paths = []
            for idx, doc in enumerate(docs):
                p = work / f"agree-{idx}-{len(paths)}.json"
                p.write_text(json.dumps(doc, indent=2), encoding="utf-8")
                paths.append(str(p))
            import io
            import contextlib

            buf = io.StringIO()
            with contextlib.redirect_stdout(buf):
                code = check_run_agreement.main(["check_run_agreement.py", *paths])
            return code, buf.getvalue()

        same_arm, _ = agreement(bench_doc(arm="r1", red=[]), bench_doc(arm="r1", red=[]))
        check(
            "two runs in the SAME arm with the same red set are accepted",
            same_arm == 0,
            f"exit={same_arm}",
        )

        mixed, mixed_out = agreement(bench_doc(arm="r1", red=[]), bench_doc(arm="c1", red=[]))
        check(
            "an A run and its B control are REFUSED, not averaged into a median",
            mixed == 1 and "SAME arm" in mixed_out,
            f"exit={mixed}; "
            + next((ln.strip() for ln in mixed_out.splitlines() if "SAME arm" in ln), "<no arm line>"),
        )

        legacy, legacy_out = agreement(
            bench_doc(arm=None, red=[], with_arm=False), bench_doc(arm="r1", red=[])
        )
        check(
            "an artifact predating the arm field is reported as absent, not as agreeing",
            legacy == 1 and "names its experimental arm" in legacy_out,
            f"exit={legacy}; "
            + next((ln.strip() for ln in legacy_out.splitlines() if "names its" in ln), "<no line>"),
        )

        pooled, pooled_out = agreement(bench_doc(arm="r1", red=["WA07-RESEARCH-01"]),
                                      bench_doc(arm="r1", red=["WA06-CODEINTEL-01"]))
        check(
            "equal SCORES with different red tasks are still refused (pre-existing rule)",
            pooled == 1 and "red-task SETS identical" in pooled_out,
            f"exit={pooled}; both runs scored 1.0",
        )
    finally:
        shutil.rmtree(work, ignore_errors=True)

    print()
    if FAILURES:
        print(f"FAILED: {len(FAILURES)} check(s) -- " + "; ".join(FAILURES))
        return 1
    print("ok: every harness refusal in this file fired, and every healthy path stayed healthy")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())