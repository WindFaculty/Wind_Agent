#!/usr/bin/env python3
"""Refuse to average benchmark runs that did not measure the same thing.

THE CLAIM THIS EXISTS TO KEEP HONEST
------------------------------------
The roadmap states that the baseline script "refuses when runs disagree on
sha256 or task_set_digest". Until this file existed, that was false. There was
no such script: `run_bench.py --compare` (run_bench.py:1432) compares two runs
and checks exactly one field, `population.tasks_loaded`, then reports a delta
on `oracle.rate` alone. Nothing anywhere compared harness hashes, nothing
compared task-set digests, and no median or `all_runs_agree` value was ever
computed by code -- they were written into `BASELINE.json` by hand, by someone
reading JSON. A safeguard described in a document is not a safeguard.

THE TRAP: EQUAL SCORES ARE NOT AGREEMENT
---------------------------------------
Three Git Bash runs all reported `0.969697`. So did a PowerShell run. Equal
numbers hid *two unrelated causes*: a PATH that resolved `whoami` to Git's
MSYS2 build, and a stale `zz_probe_tmp.exe` whose `.rs` had been deleted. Both
produced the same rate from a different red task. Averaging them would have
laundered a coincidence into a result.

So agreement is judged on the SET OF RED TASKS, not on the score. Two runs that
miss the same task are evidence about the same thing; two runs that miss
different tasks are not, no matter what they average to.

WHAT IT REFUSES
---------------
  any run not in status RAN   an unmeasured run is not a low-scoring run
  mixed measurement kinds     local pass rate and model score are not a set
  differing harness sha256    the orchestrator changed under the comparison
  differing task_set_digest   the question changed under the comparison
  differing coverage          a rate over a subset is not a rate over the set
  differing binaries          same hashes, different executables
  differing arms              a median across A and its B control is not a result
  an artifact with no arm     absent is not "same arm"; it is unrecorded

Exit 0 means every check passed. Any refusal exits 1 and prints why.

Run: python evaluation/bench/runner/check_run_agreement.py <artifact.json> ...
"""

from __future__ import annotations

import json
import statistics
import sys
from pathlib import Path
from typing import Any

FAILURES: list[str] = []
CHECKS = 0


def check(label: str, condition: bool, detail: str = "") -> None:
    global CHECKS
    CHECKS += 1
    print(f"  [{'ok  ' if condition else 'FAIL'}] {label}" + (f" -- {detail}" if detail else ""))
    if not condition:
        FAILURES.append(label)


def dig(node: Any, *keys: str, default: Any = None) -> Any:
    for key in keys:
        if not isinstance(node, dict):
            return default
        node = node.get(key)
    return default if node is None else node


def red_tasks(agent: dict[str, Any]) -> list[str]:
    """Which tasks did not pass.

    Derived from `per_task`, never read from a summary field: the artifacts
    carry no `red_tasks` key at all, so any such key in a report is somebody's
    annotation. Deriving it here means the number cannot drift from the run.
    """
    return sorted(
        str(entry.get("task_id"))
        for entry in agent.get("per_task") or []
        if entry.get("outcome") != "PASS"
    )


def load(path: Path) -> dict[str, Any]:
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        print(f"FATAL: cannot read {path}: {exc}")
        raise SystemExit(1) from exc


def main(argv: list[str]) -> int:
    paths = [Path(a) for a in argv[1:]]
    if len(paths) < 2:
        print(__doc__.strip())
        print("\nneed at least two artifacts to have an agreement to check")
        return 1

    missing = [p for p in paths if not p.is_file()]
    if missing:
        print(f"FATAL: not on disk: {', '.join(str(p) for p in missing)}")
        return 1

    runs = [(p, load(p)) for p in paths]
    print(f"{len(runs)} run(s) under test\n")

    print("per-run")
    rows: list[dict[str, Any]] = []
    for path, doc in runs:
        agent = doc.get("agent") or {}
        row = {
            "name": path.name,
            "status": agent.get("status"),
            "score": agent.get("score"),
            "coverage": agent.get("coverage"),
            "kind": agent.get("score_kind"),
            "model": agent.get("is_model_measurement"),
            "harness": dig(doc, "run", "harness", "sha256", default=""),
            "digest": dig(doc, "population", "task_set_digest", default=""),
            "arm": doc.get("arm"),
            "red": red_tasks(agent),
            "binaries": [
                (b.get("exe"), b.get("size"), b.get("mtime_ns"))
                for b in (agent.get("binaries") or [])
            ],
        }
        rows.append(row)
        score = "none" if row["score"] is None else f"{row['score']}"
        print(
            f"  {row['name']:30} status={row['status']!s:8} score={score:9} "
            f"cov={row['coverage']} kind={row['kind']} arm={row['arm']} red={row['red'] or '[]'}"
        )

    print("\nrefusals")

    # An unmeasured run is not a low-scoring run. Averaging `None` in, or
    # reading a NOT_RUN as a failure, is the 0-empty / 0-real confusion this
    # project treats as unforgivable.
    check(
        "every run actually RAN",
        all(r["status"] == "RAN" for r in rows),
        "; ".join(f"{r['name']}={r['status']}" for r in rows if r["status"] != "RAN") or "all RAN",
    )
    check(
        "every run emitted a score (no None among the inputs)",
        all(r["score"] is not None for r in rows),
        "; ".join(r["name"] for r in rows if r["score"] is None) or "none missing",
    )

    kinds = {r["kind"] for r in rows}
    check(
        "all runs measure the same KIND of thing",
        len(kinds) == 1,
        f"kinds={sorted(map(str, kinds))}" if len(kinds) != 1 else str(next(iter(kinds), "")),
    )

    models = {r["model"] for r in rows}
    check(
        "all runs agree on is_model_measurement",
        len(models) == 1,
        f"values={sorted(map(str, models))}" if len(models) != 1 else str(next(iter(models))),
    )

    covs = {r["coverage"] for r in rows}
    check(
        "coverage identical across runs",
        len(covs) == 1,
        f"coverage={sorted(map(str, covs))}" if len(covs) != 1 else str(next(iter(covs))),
    )
    check(
        "coverage is total (a rate over a subset is not a rate over the set)",
        all(r["coverage"] == 1.0 for r in rows),
        "; ".join(f"{r['name']}={r['coverage']}" for r in rows if r["coverage"] != 1.0) or "all 1.0",
    )

    harness = {r["harness"] for r in rows}
    check(
        "harness sha256 identical across runs",
        len(harness) == 1,
        f"differ: {sorted(map(str, harness))}" if len(harness) != 1 else str(next(iter(harness))),
    )

    digest = {r["digest"] for r in rows}
    check(
        "task_set_digest identical across runs",
        len(digest) == 1,
        f"differ: {sorted(map(str, digest))}" if len(digest) != 1 else str(next(iter(digest))),
    )

    # Anti-fraud rule 6: record the arms separately; never pool them. A median
    # across an A arm and its B control is not a number about anything -- it is
    # the average of a treatment and the thing it was measured against, and it
    # moves when either moves, so it cannot answer "did A help".
    #
    # An artifact predating the `arm` field has `arm: null`, which is NOT the
    # same as an arm named "no-arm": it means nobody recorded one. Reported as
    # absent, never silently passed, for the same reason `binaries` is treated
    # below -- an artifact from before this check existed must not read as
    # agreement.
    arms = {r["name"]: r["arm"] for r in rows}
    unnamed = sorted(name for name, a in arms.items() if not a)
    check(
        "every run names its experimental arm",
        not unnamed,
        f"no `arm` field (or null) in: {', '.join(unnamed)}"
        if unnamed
        else "; ".join(f"{name}={a}" for name, a in arms.items()),
    )
    distinct_arms = {a for a in arms.values() if a}
    check(
        "all runs belong to the SAME arm (arms are never pooled)",
        not unnamed and len(distinct_arms) == 1,
        "not comparable: an artifact is missing its arm"
        if unnamed
        else (
            f"differs: {sorted(map(str, distinct_arms))}; a median across arms is not a result"
            if len(distinct_arms) > 1
            else ""
        ),
    )

    # The harness hashes only run_bench.py. Nothing else it records changes when
    # the measured binaries are rebuilt, so without this the two runs below are
    # indistinguishable: `ps_run2.json` (binaries built before the sandbox fix)
    # and `ps_run5.json` (after) carry identical sha256, digest, coverage, kind
    # and score, and differ only in what was executed. An absent field is
    # reported as absent, never silently passed -- an artifact from before this
    # check existed must not read as agreement.
    binaries = {r["name"]: r["binaries"] for r in rows}
    absent = sorted(name for name, b in binaries.items() if not b)
    check(
        "every run records WHICH binaries it measured",
        not absent,
        f"no `agent.binaries` in: {', '.join(absent)}"
        if absent
        else f"{len(next(iter(binaries.values())))} target(s) recorded",
    )
    distinct = {tuple(sorted(map(repr, b))) for b in binaries.values()}
    check(
        "measured binaries identical across runs",
        not absent and len(distinct) <= 1,
        "not comparable: the field is missing from at least one run"
        if absent
        else (
            "runs executed different binaries; they may not be averaged"
            if len(distinct) > 1
            else ""
        ),
    )

    # The one this file exists for: same score is not agreement.
    red_sets = [tuple(r["red"]) for r in rows]
    agree = len(set(red_sets)) == 1
    check(
        "red-task SETS identical (equal scores are not agreement)",
        agree,
        "; ".join(f"{r['name']}->{list(s) or '[]'}" for r, s in zip(rows, red_sets))
        if not agree
        else str(list(red_sets[0]) or "none red"),
    )

    print()
    if FAILURES:
        print(f"REFUSED: {len(FAILURES)}/{CHECKS} check(s) failed -- " + "; ".join(FAILURES))
        print("These runs may not be averaged, and no median may be quoted from them.")
        return 1

    scores = [float(r["score"]) for r in rows if r["score"] is not None]
    median = statistics.median(scores)
    print(f"median score : {median}")
    print(f"all_runs_agree: true  (on the red-task set, not on the score)")
    print(f"red tasks     : {list(red_sets[0]) or 'none'}")
    print("ok: the runs measured the same thing and may be averaged")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
