#!/usr/bin/env python3
"""A deterministic stand-in for a real agent, used to test the harness itself.

This is not a model and produces no capability score. It exists so the
anti-fraud guard in run_bench.py can be exercised without a network call:
the guard's whole job is to keep a 0.0 that was measured apart from a 0.0 that
is merely the absence of measurement, and that distinction is a property of the
harness that can only be trusted if it has been observed in both directions.

Modes:
  always_pass  a bare {"passed": true} verdict, exit 0
  always_fail  a bare {"passed": false} verdict, exit 0
  always_error exit 1, nothing on stdout -- an invocation that dies
  hollow       one task answers {"passed": false}, the other 32 exit 1

Reads the harness payload on stdin, like a real --agent-cmd would.
"""

from __future__ import annotations

import json
import sys


def main() -> int:
    mode = sys.argv[1] if len(sys.argv) > 1 else "always_fail"
    try:
        payload = json.loads(sys.stdin.read())
    except json.JSONDecodeError:
        return 2

    # A real agent command is invoked once per task; the counter is what the
    # harness compares against provider_invocations.
    task_id = payload.get("task_id")
    print(f"[stub:{mode}] {task_id}", file=sys.stderr)

    if mode == "always_error":
        return 1
    if mode == "hollow" and task_id != "WA01-ADAPTER-01":
        return 1
    # `score_kind` and `is_model_measurement` are what a real runner sends, and
    # what run_bench.py must carry into its report. A stub that omitted them
    # would let a dropped label look identical to an unlabelled runner.
    json.dump(
        {
            "passed": mode == "always_pass",
            "reason": f"synthetic {mode}",
            "score_kind": "synthetic_stub_score",
            "is_model_measurement": False,
        },
        sys.stdout,
    )
    sys.stdout.write("\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())