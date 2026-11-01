#!/usr/bin/env python3
"""Prove the harness tells a measured zero apart from an absent measurement.

THE INVARIANT
-------------
The roadmap calls one thing unforgivable: a score that looks earned and was
not. The cheapest way to break that is to report "the agent scored 0" when in
fact the agent never ran -- no credential, a provider outage, a crash on the
first task. Both render as 0.0 in a summary table, and only one of them is a
finding about a model.

run_bench.py guards this at the source: `provider_calls_made` is incremented
only after a verdict has actually been parsed out of the agent's stdout
(run_bench.py:1281, the line right after the `json.loads` at :1269), and a
suite that produced no usable verdict is reported `status: NOT_RUN` with
`score: None` rather than 0.0.

WHY IT NEEDS A TEST
-------------------
A guard that has only ever agreed with the happy path is a comment, not a
guard. This drives the harness with a deterministic stub through four
outcomes that must stay distinguishable:

  always_pass   -> score 1.0   measured, and every task passed
  always_fail   -> score 0.0   measured, and every task failed   <- a real zero
  always_error  -> score None  nothing was measured              <- not a zero
  hollow        -> score None  one survivor of a dead suite, whose 0/1 would
                               print the same 0.0 as a genuine 32-of-33 loss

The third is the one the roadmap names. The fourth is the one that actually
bit: an invocation that exits non-zero is not a measurement, so a suite where
32 of 33 died and the survivor answered `passed: false` scored 0/1 = 0.0 with
a clean selfcheck. The rate was over the survivors, not the task set.

Both halves are asserted, because a guard that refuses every number would also
pass the first three rows. A full-coverage failure must still say 0.0.

A fifth assertion covers the runner's own labels. `run_bench.py` used to read
only `verdict["passed"]` and then hardcode `score_kind = "pass_rate"`, so a
local deterministic suite left the harness wearing the same unit name a model
score would carry, and `is_model_measurement` was not in the file at all. The
harness now carries both through, and these assertions fail if that is undone.

WHAT THIS FILE CANNOT PROVE
---------------------------
Read the first case again: `always_pass` is a stub that answers `passed: true`
33 times, and the harness reports score 1.0 / verdict MEASURED / no selfcheck
problems. Nothing here notices that the stub did no work at all -- a real
`wind-adapters` run takes 450-750 s and this one takes two.

That is not a missing assertion, it is a structural limit: the harness reads
`{"passed": bool}` from a subprocess and has no way to know what happened inside
it. The coverage guard does not help either -- 33 parsed verdicts really is
coverage 1.0.

So this file guards ARITHMETIC, not ACTIVITY. A real measurement is defended by
the runner's own provenance (one JSON per task under --evidence-dir) and, on the
model path, by host-side grading in agent_runner.py, where the thing being
measured never gets to write its own verdict. Do not add a wall-clock floor to
run_bench.py to paper over this: it would swallow a genuinely fast real suite and
relabel a real measurement as an absent one.

Stdlib only. Runs the harness as a subprocess, and nothing else.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
HARNESS = os.path.join(HERE, "..", "run_bench.py")
STUB = os.path.join(HERE, "_stub_agent.py")
REPO = os.path.abspath(os.path.join(HERE, "..", "..", ".."))

# The exit codes are the harness's own constants, not numbers copied over here.
# A guard that hardcoded `!= 0` would still pass if the harness renumbered the
# failure it is supposed to be detecting; importing keeps the two in step, and
# costs nothing beyond loading a module that runs no work on import.
sys.path.insert(0, os.path.join(HERE, ".."))
import run_bench  # noqa: E402 - path is set immediately above; import cost is deliberate

CASES = [
    # mode,            expected status, expected score, expected calls_made, what it proves
    ("always_pass", "RAN", 1.0, 33, "a fully passing run really does read 1.0"),
    ("always_fail", "RAN", 0.0, 33, "a fully failing run is a MEASURED 0.0, not an absence"),
    ("always_error", "NOT_RUN", None, 0, "an agent that never produced a verdict yields no score at all"),
    # The fourth case is the one that used to slip through. 32 of 33 invocations
    # die and the one survivor answers `passed: false`, so 0/1 renders as the
    # same glyph 0.0 as a genuine 32-of-33 failure -- over a sample of one.
    # A rate over the survivors is survivorship-biased, so the harness owes no
    # score until the verdicts account for the whole population.
    ("hollow", "ERRORED", None, 1, "a score computed over the survivors of a mostly-dead suite is not a score"),
]

# Assertions beyond the four cases above: these check that the harness does not
# overwrite what the runner says about itself, and that the oracle gate is
# enforced before anything is spent on the agent.


def run_harness(agent_cmd: str | None, out_name: str, arm: str) -> tuple[dict, int]:
    """Run the harness once; return its artifact AND the code the caller saw.

    Both, because they are not the same question. The artifact records the code
    the harness decided on before writing itself out; the returned code is what
    the shell observed. Asserting only on the artifact cannot see whether the
    process actually failed, which is the whole of the last two checks below.
    """
    with tempfile.TemporaryDirectory(prefix="wind-bench-contract-") as tmp:
        out = os.path.join(tmp, out_name)
        argv = [sys.executable, HARNESS, "--out", out, "--arm", arm]
        env = os.environ.copy()
        if agent_cmd is not None:
            # This suite invokes only the deterministic local stub, never a provider.
            # Give the harness a dedicated sentinel instead of relying on real keys.
            env["WIND_BENCH_STUB_CREDENTIAL"] = "local-test-only"
            argv += ["--agent-cmd", agent_cmd, "--credential-env", "WIND_BENCH_STUB_CREDENTIAL"]
        proc = subprocess.run(
            argv,
            cwd=REPO,
            capture_output=True,
            text=True,
            timeout=900,
            env=env,
        )
        if not os.path.isfile(out):
            raise RuntimeError(
                f"harness exited {proc.returncode} without writing {out_name}:\n"
                f"{proc.stdout}\n{proc.stderr}"
            )
        with open(out, encoding="utf-8") as fh:
            return json.load(fh), proc.returncode


def drive(mode: str) -> dict:
    agent_cmd = f'"{sys.executable}" "{STUB}" {mode}'
    # `--arm` is required, not optional. run_bench.py refuses an unnamed run
    # (anti-fraud rule 6: with no arm, two runs are indistinguishable in the
    # artifact and a later aggregation pools an A/B pair without noticing), so a
    # driver that omits it is refused with EXIT_LOAD_FAILED before it writes an
    # output file at all -- and the failure then surfaces as
    # FileNotFoundError on the artifact, which reads like a missing fixture
    # rather than a missing flag.
    #
    # One arm per mode, because the modes really are different conditions:
    # always_pass and always_fail are not two measurements of the same thing.
    # Naming them separately is also what would make a mistake here visible to
    # check_run_agreement.py instead of silently poolable.
    doc, _ = run_harness(agent_cmd, f"bench-contract-{mode}.json", f"contract-{mode}")
    return doc


def main() -> int:
    failures = []
    print("Driving the harness with a deterministic stub. No network, no model.\n")
    for mode, want_status, want_score, want_calls, proves in CASES:
        result = drive(mode)
        agent = result.get("agent", {})
        got_status = agent.get("status")
        got_score = agent.get("score")
        got_calls = agent.get("provider_calls_made")

        ok = got_status == want_status and got_score == want_score and got_calls == want_calls
        mark = "ok  " if ok else "FAIL"
        print(f"[{mark}] {mode}")
        print(f"         status          : {got_status!r}   (want {want_status!r})")
        print(f"         score           : {got_score!r}   (want {want_score!r})")
        print(f"         provider_calls   : {got_calls!r}   (want {want_calls!r})")
        print(f"         proves          : {proves}")
        if not ok:
            failures.append(mode)
        print()

    # The distinction itself, stated as its own assertion rather than left to
    # the eye of whoever reads the table above.
    fail_score = drive("always_fail")["agent"].get("score")
    err_score = drive("always_error")["agent"].get("score")
    distinct = fail_score == 0.0 and err_score is None
    mark = "ok  " if distinct else "FAIL"
    print(f"[{mark}] a measured zero (0.0) is distinguishable from an absent measurement (None)")
    if not distinct:
        failures.append("zero-vs-empty")

    # And the survivor case, which is the subtler of the two: `always_error`
    # leaves nothing to compute a rate from, while `hollow` leaves exactly one
    # observation that scores 0. Asserting both directions stops the guard
    # from being "fixed" in a way that only ever refuses to emit numbers.
    hollow = drive("hollow")["agent"]
    no_hollow_score = hollow.get("score") is None
    coverage_reported = hollow.get("coverage") is not None
    mark = "ok  " if no_hollow_score else "FAIL"
    print(f"[{mark}] a rate over the survivors of a mostly-dead suite carries no score")
    print(f"         score           : {hollow.get('score')!r}   (want None)")
    print(f"         coverage         : {hollow.get('coverage')!r}   (reported, not hidden)")
    if not no_hollow_score:
        failures.append("hollow-zero")

    # A full-coverage failure must still be allowed to say 0.0. Without this the
    # guard above would pass just as well if it refused every score ever.
    full = drive("always_fail")["agent"]
    real_zero_allowed = full.get("score") == 0.0 and full.get("coverage") == 1.0
    mark = "ok  " if real_zero_allowed else "FAIL"
    print(f"[{mark}] a full-coverage failure is still allowed to report 0.0")
    print(f"         score           : {full.get('score')!r}   (want 0.0)")
    print(f"         coverage         : {full.get('coverage')!r}   (want 1.0)")
    if not real_zero_allowed:
        failures.append("real-zero-suppressed")

    # --- the exit code, which the table above cannot see -------------------
    # Every check so far reads the artifact. Two different situations both end
    # with no score in that artifact -- "no agent command was given, the oracle
    # ran alone" and "the agent command was given, was invoked once per task,
    # and not one invocation returned a usable verdict" -- and refusing to emit
    # a score is correct for both. They must still not END the same way.
    #
    # `always_error` is the second situation, exactly: the stub is started 33
    # times and exits 1 every time. Reported as ORACLE_ONLY it exited 0, so a
    # job that runs the benchmark went green on a run that measured nothing --
    # and no assertion in this file could see it, because they all read the
    # artifact, and the artifact is identical either way.
    print("\nexit code (a broken agent arm is not an oracle-only run)")
    broken_doc, broken_code = run_harness(
        f'"{sys.executable}" "{STUB}" always_error',
        "bench-contract-broken-arm-exit.json",
        "contract-broken-arm-exit",
    )
    broken_verdict = (broken_doc.get("verdict") or {}).get("code")
    mark = "ok  " if broken_code != run_bench.EXIT_OK else "FAIL"
    print(f"[{mark}] an agent arm that was invoked and produced nothing does not exit 0")
    print(f"         exit             : {broken_code}  (want != {run_bench.EXIT_OK})")
    print(f"         verdict          : {broken_verdict!r}  (want 'AGENT_ERRORED')")
    print(f"         agent.score      : {broken_doc['agent'].get('score')!r}  (want None)")
    print(f"         proves           : a green job on a bench that measured nothing")
    if broken_code == run_bench.EXIT_OK or broken_verdict != "AGENT_ERRORED":
        failures.append("broken-arm-exits-zero")

    # And the other direction, because a guard that only ever tightens is
    # satisfied by a harness that refuses every number it is ever asked for.
    # CI's ci-bench job is exactly the oracle-only case and must stay green.
    quiet_doc, quiet_code = run_harness(None, "bench-contract-no-agent.json", "contract-no-agent")
    quiet_verdict = (quiet_doc.get("verdict") or {}).get("code")
    mark = "ok  " if quiet_code == run_bench.EXIT_OK else "FAIL"
    print(f"[{mark}] a run with no --agent-cmd still exits 0 and stays ORACLE_ONLY")
    print(f"         exit             : {quiet_code}  (want {run_bench.EXIT_OK})")
    print(f"         verdict          : {quiet_verdict!r}  (want 'ORACLE_ONLY')")
    print(f"         proves           : the fix refuses the broken arm without refusing the clean one")
    if quiet_code != run_bench.EXIT_OK or quiet_verdict != "ORACLE_ONLY":
        failures.append("oracle-only-run-suppressed")

    print()
    if failures:
        print(f"FAILED: {failures}")
        return 1

    # The runner's own description of what it measured has to survive the
    # harness. RUNNER.md claimed the label travels with the verdict; it did
    # not -- run_bench.py read only `verdict["passed"]`, so a local
    # deterministic suite was relabelled "pass_rate", the same unit name a
    # model score would carry. A reader of agent.score alone could not tell
    # them apart. The stub declares is_model_measurement: false, so this
    # asserts the flag arrives rather than being silently dropped.
    labelled = drive("always_fail")["agent"]
    flag_survives = labelled.get("is_model_measurement") is False
    mark = "ok  " if flag_survives else "FAIL"
    print(f"[{mark}] the runner's is_model_measurement flag survives the harness")
    print(f"         is_model_measurement : {labelled.get('is_model_measurement')!r}   (want False)")
    if not flag_survives:
        failures.append("label-dropped-at-harness-boundary")

    # And the name itself. The flag says "not a model" but the field a reader
    # actually reads is `score_kind`; if that is relabelled "pass_rate" -- the
    # same unit name a model score carries -- the flag alone does not stop the
    # number from being compared against one.
    kind_kept = labelled.get("score_kind") == "synthetic_stub_score"
    mark = "ok  " if kind_kept else "FAIL"
    print(f"[{mark}] the runner's own score_kind is not overwritten by the harness")
    print(f"         score_kind      : {labelled.get('score_kind')!r}   (want 'synthetic_stub_score', NOT 'pass_rate')")
    if not kind_kept:
        failures.append("score-kind-overwritten")

    print()
    if failures:
        print(f"FAILED: {failures}")
        return 1
    print("The harness keeps a measured 0.0 and an absent measurement apart.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
