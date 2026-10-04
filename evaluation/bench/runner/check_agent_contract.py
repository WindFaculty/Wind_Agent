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
(run_bench.py:1171-1174), and a suite that produced no usable verdict is
reported `status: NOT_RUN` with `score: None` rather than 0.0.

WHY IT NEEDS A TEST
-------------------
A guard that has only ever agreed with the happy path is a comment, not a
guard. This drives the harness with a deterministic stub through three
outcomes that must stay distinguishable:

  always_pass   -> score 1.0   measured, and every task passed
  always_fail   -> score 0.0   measured, and every task failed   <- a real zero
  always_error  -> score None  nothing was measured              <- not a zero

The third is the one that matters. If it ever comes back as 0.0, every number
this harness has ever printed is suspect.

Stdlib only. Runs the harness as a subprocess, three times, and nothing else.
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

CASES = [
    # mode,            expected status, expected score, expected calls_made, what it proves
    ("always_pass", "RAN", 1.0, 33, "a fully passing run really does read 1.0"),
    ("always_fail", "RAN", 0.0, 33, "a fully failing run is a MEASURED 0.0, not an absence"),
    ("always_error", "NOT_RUN", None, 0, "an agent that never produced a verdict yields no score at all"),
]


def drive(mode: str) -> dict:
    out = os.path.join(tempfile.gettempdir(), f"bench-contract-{mode}.json")
    agent_cmd = f'"{sys.executable}" "{STUB}" {mode}'
    proc = subprocess.run(
        [sys.executable, HARNESS, "--agent-cmd", agent_cmd, "--out", out],
        cwd=os.path.abspath(os.path.join(HERE, "..", "..", "..")),
        capture_output=True,
        text=True,
        timeout=900,
    )
    with open(out, encoding="utf-8") as fh:
        return json.load(fh)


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

    print()
    if failures:
        print(f"FAILED: {failures}")
        return 1
    print("The harness keeps a measured 0.0 and an absent measurement apart.")
    return 0


if __name__ == "__main__":
    sys.exit(main())