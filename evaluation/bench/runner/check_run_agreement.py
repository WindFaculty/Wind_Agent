#!/usr/bin/env python3
"""Refuse to average benchmark runs that did not measure the same thing.

THE CLAIM THIS EXISTS TO KEEP HONEST
------------------------------------
The roadmap states that the baseline script "refuses when runs disagree on
sha256 or task_set_digest". Until this file existed, that was false. There was
no such script: `run_bench.py --compare` (run_bench.py:1824) compares two runs,
refuses on `population.tasks_loaded` (:1826-1832) and on
`population.task_set_digest` (:1844-1854), and then reports deltas. What it
never did -- and still does not -- is compare the harness sha256, name the
experimental arm, record which binaries were executed, or compute a median. No
median and no `all_runs_agree` value was ever computed by code anywhere; they
were written into `BASELINE.json` by hand, by someone reading JSON. A safeguard
described in a document is not a safeguard.

Two clauses of the older version of this paragraph said that `compare` "checks
exactly one field" and that "nothing anywhere compared task-set digests". The
digest refusal at :1844-1854 is in the file as it stands today, which is the
only claim about it that can be made from a file someone actually opened. (When
it arrived is not checkable from here, so this paragraph does not say.) Repoint-
ing the line number without fixing the sentences would have left a citation
that looked verified while the prose it supported was not -- a more expensive
failure than a wrong number, because a wrong number gets noticed.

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

import importlib.util
import json
import statistics
import sys
from pathlib import Path
from typing import Any

FAILURES: list[str] = []
CHECKS = 0

# <repo>/evaluation/bench/runner/check_run_agreement.py -- four parents up.
REPO = Path(__file__).resolve().parents[3]
HARNESS = REPO / "evaluation" / "bench" / "run_bench.py"
TASKS_DIR = REPO / "evaluation" / "tasks"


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

    # Agreement WITH EACH OTHER is not the same claim as agreement with the code
    # in this working tree, and only the second makes an artifact usable.
    #
    # Measured: the pinned pair (ps_run10_arm, ps_run11_arm) passes every check
    # above -- both carry harness sha256 517fae6a..., so they agree with each
    # other perfectly -- while the harness on disk is 030fb461.... Two runs from
    # last week will always agree with each other; they say nothing about the
    # harness as it is now, and a median across them is a number about the past
    # dressed as a number about the present.
    #
    # This is the same defect the split guard had one level up: a check that only
    # ever sees a closed system cannot tell "the two agree" from "the two agree
    # with something nobody is measuring".
    live = _live_harness_sha()
    if live and len(harness) == 1:
        recorded = next(iter(harness)).removeprefix("sha256:")
        same = recorded == live.removeprefix("sha256:")
        check(
            "harness sha256 also matches the code in THIS working tree, not just each other",
            same,
            f"artifacts carry {recorded[:16]}...; on disk {live.removeprefix('sha256:')[:16]}..."
            + (
                ""
                if same
                else " -- they agree with each other but describe an older harness"
            ),
        )

    # Same shape, one level down: 33 task.toml files gained a `split = "..."`
    # key, so the corpus fingerprint moved even though no prompt or oracle did.
    live_digest = _live_task_set_digest()
    if live_digest and len(digest) == 1:
        recorded = next(iter(digest)).removeprefix("sha256:")
        same = recorded == live_digest.removeprefix("sha256:")
        check(
            "task_set_digest also matches the fixtures in THIS working tree",
            same,
            f"artifacts carry {recorded[:16]}...; on disk {live_digest.removeprefix('sha256:')[:16]}..."
            + (
                ""
                if same
                else " -- the fixtures changed since these runs, so they measured a different corpus"
            ),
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


# --------------------------------------------------------------------------
# what the code in THIS tree looks like, as opposed to what the runs say
# --------------------------------------------------------------------------
#
# The harness must be the one that computes these numbers. Re-implementing
# `sha256_file` or the digest material format here would create a SECOND copy
# of the algorithm, free to drift from the first without anybody noticing --
# and a digest that disagrees for a reason this guard cannot see is, from where
# this guard sits, indistinguishable from the harness having genuinely changed.
# That is the exact shape of defect this file exists to catch, pointed the
# other way. So: import run_bench.py and read its own values.
#
# Every failure below is loud. An earlier draft returned "" on exception, which
# turned "the repo moved under me" into "check skipped, exit 0" -- a green run
# that had measured nothing, which is the 0-empty / 0-real confusion again.

_harness_module: Any = None


def _harness() -> Any:
    """Import the repo's own run_bench.py, once."""
    global _harness_module
    if _harness_module is not None:
        return _harness_module
    if not HARNESS.is_file():
        raise SystemExit(f"FATAL: harness not found at {HARNESS}")
    spec = importlib.util.spec_from_file_location("run_bench_under_agreement", HARNESS)
    if spec is None or spec.loader is None:
        raise SystemExit(f"FATAL: cannot import {HARNESS}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    _harness_module = module
    return module


def _live_harness_sha() -> str:
    """sha256 of run_bench.py as it is on disk right now."""
    return str(_harness().HARNESS_SHA256)


def _live_task_set_digest() -> str:
    """Fingerprint of the fixtures on disk, computed by the real loader.

    Goes through `load_tasks`, so the strict validation runs too: a corpus that
    no longer loads stops this guard instead of silently producing a digest of
    something the harness would have refused to measure.
    """
    harness = _harness()
    try:
        entries = harness.load_tasks(TASKS_DIR)
    except harness.LoadFailure as exc:
        raise SystemExit(f"FATAL: the committed corpus does not load: {exc}") from exc
    return str(harness.task_set_digest(entries))


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
