#!/usr/bin/env python3
"""Prove the DEV/REGRESSION/HOLDOUT split contract, by making each refusal fire.

WHY THIS FILE EXISTS
--------------------
Roadmap item P1.2 (docs/roadmap/WIND_AGENT_V2.md:215) asks for four things from
the dataset's split: "split được pin trước run", "task IDs/digest mỗi split",
"contamination checks", and "holdout không dùng tuning". The Rust half already
exists -- `TaskSplit` at evaluation/wind-evaluation/src/tasks/mod.rs:22-26, with
`HoldoutGuard::candidate_may_read` at :158 refusing anything that is not
Development. What did not exist was the harness half: no fixture declared which
split it was in, so nothing on the Python side could enforce, pin, report or
protect a holdout.

That gap is invisible to every other gate in this directory. `compare()` already
refuses on `task_set_digest` (run_bench.py:1844-1854), which catches a split
change only as a side effect of the bytes moving; it cannot say WHICH split
moved, and it cannot stop a tuning run from reading the holdout. The rule was
therefore written and never executed -- the same state P1.1 was in, and the one
this file exists to end.

WHAT IS ASSERTED, AND IN WHICH DIRECTION
----------------------------------------
Every check runs the refusal and asserts it fired, AND runs the healthy path and
asserts it did not. A guard that has only ever seen the green path cannot tell a
working check from one that is not wired:

  Rust gains a variant      -> vocabulary equality FAILS (proves it is not a
                               tautology reading its own tuple)
  split key absent          -> load_tasks refuses
  split = "DEV"             -> load_tasks refuses
  split = "Development"     -> load_tasks refuses (right concept, wrong spelling)
  split = 3                 -> load_tasks refuses (not a string)
  duplicate task_id         -> load_tasks refuses, AND U1 is shown to pass first
  every task DEVELOPMENT    -> load_tasks refuses (empty holdout)
  a task.toml edited        -> verify_split_pin names it
  untouched tree            -> verify_split_pin returns []
  correct tree              -> loads clean, every task carries a split

Stdlib only, like the harness. `tomllib` needs CPython >= 3.11.

WHAT THIS FILE DELIBERATELY DOES NOT REFUSE
------------------------------------------
`evaluation/tasks/evolution/task.toml` is the one fixture carrying a `[splits]`
count table. It describes the CRATE's five scenarios, not the one task in that
directory, so a strict count comparison would fire against correct data. It is
therefore RECORDED (`population.splits.declared_count_drift`) and printed, never
turned into an exit code. Making it a gate would mean either breaking a correct
fixture or deleting a claim nobody has proven is unused -- and deleting data to
make a check green is the thing this repository's gates exist to prevent.

Run: python evaluation/bench/runner/check_split_contract.py
"""

from __future__ import annotations

import argparse
import contextlib
import importlib.util
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path
from typing import Any

HERE = Path(__file__).resolve().parent
# HERE is <repo>/evaluation/bench/runner, so three levels up is the repo root --
# the same arithmetic check_harness_contract.py:47-50 documents.
REPO = HERE.parent.parent.parent
TASKS_MOD = REPO / "evaluation" / "wind-evaluation" / "src" / "tasks" / "mod.rs"
TASKS_DIR = REPO / "evaluation" / "tasks"

# The only owner of this vocabulary. Not a second copy of the answer: the Python
# tuple in run_bench.py is a MIRROR of these three, and job 1 below exists
# because a mirror drifts.
RUST_SPLIT_OWNER = "evaluation/wind-evaluation/src/tasks/mod.rs"

FAILURES: list[str] = []
EXAMINED: dict[str, int] = {}


def check(label: str, condition: bool, detail: str = "") -> None:
    print(f"  [{'ok  ' if condition else 'FAIL'}] {label}" + (f" -- {detail}" if detail else ""))
    if not condition:
        FAILURES.append(label)


def bump(counter: str, n: int = 1) -> None:
    EXAMINED[counter] = EXAMINED.get(counter, 0) + n


# --------------------------------------------------------------------------
# loading the harness under test
# --------------------------------------------------------------------------


def load_run_bench(path: Path):
    """Import run_bench.py from an arbitrary path.

    The path is a parameter so this guard can be pointed at a PATCHED COPY of
    the harness without the repo's own file being edited. Nothing here writes to
    `path`; the copy is made by whoever runs this, and the copy is what gets
    edited.
    """
    spec = importlib.util.spec_from_file_location("run_bench_under_test", path)
    if spec is None or spec.loader is None:  # pragma: no cover - defensive
        raise RuntimeError(f"cannot import {path}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


# --------------------------------------------------------------------------
# job 1 -- the vocabulary is owned by Rust, and Python matches it exactly
# --------------------------------------------------------------------------


def rust_split_wire_strings(tasks_mod: Path) -> list[str]:
    """The wire strings of `TaskSplit`, in declaration order, read from Rust.

    Anchored on `TaskSplit {` and terminated at its closing brace, so the doc
    comment above the macro arm (evaluation/wind-evaluation/src/tasks/mod.rs:21) is not mistaken for a variant. No
    case-folding, no sorting: `ALL` in the macro (macros.rs:32) is declaration
    order, and that is the order this returns.
    """
    text = tasks_mod.read_text(encoding="utf-8")
    open_brace = re.search(r"\bTaskSplit\s*\{", text)
    if open_brace is None:
        raise ValueError(f"{tasks_mod}: no `TaskSplit {{` block found")
    start = open_brace.end()
    close = text.find("}", start)
    if close == -1:
        raise ValueError(f"{tasks_mod}: `TaskSplit {{` block is never closed")
    block = text[start:close]
    pairs = re.findall(r"([A-Za-z_][A-Za-z0-9_]*)\s*=>\s*\"([^\"]*)\"", block)
    if not pairs:
        raise ValueError(f"{tasks_mod}: TaskSplit block declares no `Variant => \"WIRE\"` pairs")
    seen: set[str] = set()
    for variant, wire in pairs:
        if wire in seen:
            raise ValueError(f"{tasks_mod}: TaskSplit declares {wire!r} twice")
        seen.add(wire)
    return [wire for _variant, wire in pairs]


def check_vocabulary_matches_rust(
    tasks_mod: Path | None = None, python_vocab: Any = None
) -> list[str]:
    """Assert run_bench.TASK_SPLITS is the Rust vocabulary, exactly.

    Same length, same order, no extras, no aliases. Returns the list of
    complaints (empty when clean) so a caller can both print and assert.
    """
    tasks_mod = tasks_mod or TASKS_MOD
    problems: list[str] = []
    try:
        rust = rust_split_wire_strings(tasks_mod)
    except (OSError, ValueError) as exc:
        return [f"could not read the Rust vocabulary: {exc}"]

    if python_vocab is None:
        # Read it off the module the caller installed as `run_bench_under_test`.
        python_vocab = getattr(sys.modules.get("run_bench_under_test"), "TASK_SPLITS", None)

    if python_vocab is None:
        problems.append(
            "run_bench.TASK_SPLITS does not exist: the harness has no split vocabulary, so it "
            "cannot reject a split value it never reads"
        )
        return problems
    if not isinstance(python_vocab, (tuple, list)):
        problems.append(f"run_bench.TASK_SPLITS is {type(python_vocab).__name__}, not a tuple")
        return problems

    bump("variants_read", len(rust))
    if list(python_vocab) != rust:
        problems.append(
            f"run_bench.TASK_SPLITS {list(python_vocab)!r} != Rust wire strings {rust!r} "
            f"(owner: {RUST_SPLIT_OWNER}:22-26)"
        )
    if len(set(python_vocab)) != len(python_vocab):
        problems.append(f"run_bench.TASK_SPLITS repeats a value: {list(python_vocab)!r}")
    return problems


# A real three-way assignment used to build healthy trees. NOT enforced on the
# repo: which questions are holdout is a dataset decision belonging in a
# reviewed diff, where moving one is visible as the one-word change it is. These
# are HOLDOUT = the three domains whose contracts are most stable and where
# overfitting is most costly; REGRESSION = four recurring contracts that must
# not drift across releases; DEVELOPMENT = the remaining 26.
FIXTURE_SPLITS = {
    "kernel": "REGRESSION",
    "router": "REGRESSION",
    "memory": "REGRESSION",
    "restore": "REGRESSION",
    "sandbox": "HOLDOUT",
    "security": "HOLDOUT",
    "promotion": "HOLDOUT",
}


# --------------------------------------------------------------------------
# fixture-tree surgery
# --------------------------------------------------------------------------
#
# Every refusal below is exercised on a COPY. The repo's own fixtures are never
# written to: a guard that damages the thing it measures is worse than no guard.


def copy_tree(work: Path, name: str) -> Path:
    dest = work / name
    shutil.copytree(TASKS_DIR, dest)
    return dest


def task_files(tasks_dir: Path) -> list[Path]:
    return sorted(tasks_dir.glob("*/task.toml"))


def _insert_after_schema_version(path: Path, text: str) -> None:
    """Insert `text` as a TOP-LEVEL key, anchored on `schema_version`.

    Anchor choice is load-bearing and is taken from a proven false green:
    audit_prompt_leakage.py:30-37 records that a key appended below a `[fixture]`
    table header is parsed as a key of that table, so the gate iterated zero
    prompts and reported zero leaks -- green, having examined nothing. Measured
    on all 33 fixtures: `schema_version` is top-level and precedes the first
    table header in every one.
    """
    lines = path.read_text(encoding="utf-8").splitlines()
    idx = next((i for i, l in enumerate(lines) if l.strip().startswith("schema_version")), None)
    if idx is None:
        raise RuntimeError(f"{path}: no schema_version line to anchor on")
    first_table = next((i for i, l in enumerate(lines) if l.strip().startswith("[")), None)
    if first_table is not None and first_table < idx:
        raise RuntimeError(f"{path}: schema_version is inside a table; anchor is wrong")
    lines.insert(idx + 1, text)
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def declare_split(path: Path, split: str | None) -> None:
    """Give one task.toml a `split`, or remove the key it already has."""
    lines = [l for l in path.read_text(encoding="utf-8").splitlines() if not re.match(r"^split\s*=", l)]
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    if split is not None:
        _insert_after_schema_version(path, f'split = {split}')


def split_every_task(tasks_dir: Path, default: str = "DEVELOPMENT") -> None:
    """Make every fixture declare a split, so the refusal under test is the only
    thing that can fire. The live tree declares none at all (0 of 33, measured),
    which would otherwise mask every case behind the missing-split refusal.

    Used only to build REFUSAL cases. A tree built this way is deliberately
    invalid once R4 exists (all DEVELOPMENT leaves two splits empty) -- see
    `healthy_tree`.
    """
    for path in task_files(tasks_dir):
        declare_split(path, f'"{default}"')


def healthy_tree(tasks_dir: Path) -> None:
    """Give every fixture a real three-way split, so the tree is VALID.

    A tree where all 33 tasks are DEVELOPMENT is exactly the empty-holdout
    population R4 refuses, so it cannot double as the healthy path.
    """
    for path in task_files(tasks_dir):
        declare_split(path, f'"{FIXTURE_SPLITS.get(path.parent.name, "DEVELOPMENT")}"')


def set_task_id(toml_path: Path, oracle_path: Path, task_id: str) -> None:
    """Rename a task in BOTH documents, so the oracle check U1 agrees.

    That is the point: two fixtures sharing an id whose oracles also share it
    both PASS U1, so the duplicate is invisible to the existing check.

    The existing `task_id` line is REMOVED first. Appending a second one makes
    tomllib raise "Cannot overwrite a value", which the harness would report as
    an unreadable fixture -- a refusal for the wrong reason, which is exactly
    the false green this file is meant to be impossible to write.
    """
    lines = [
        l for l in toml_path.read_text(encoding="utf-8").splitlines()
        if not re.match(r"^task_id\s*=", l)
    ]
    toml_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    _insert_after_schema_version(toml_path, f'task_id = "{task_id}"')
    oracle = json.loads(oracle_path.read_text(encoding="utf-8"))
    oracle["task_id"] = task_id
    oracle_path.write_text(json.dumps(oracle, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


# --------------------------------------------------------------------------
# job 2 -- each refusal actually fires
# --------------------------------------------------------------------------


def _expect_refusal(run_bench, tasks_dir: Path, must_mention: tuple[str, ...]) -> tuple[bool, str]:
    """Load a tree that must be refused. Returns (refused, message)."""
    try:
        entries = run_bench.load_tasks(tasks_dir)
    except run_bench.LoadFailure as exc:
        message = str(exc)
        missing = [m for m in must_mention if m not in message]
        if missing:
            return True, f"refused, but the message does not name {missing!r}: {message}"
        return True, message
    except Exception as exc:  # noqa: BLE001 - an unexpected exception is a defect, not a pass
        return False, f"raised {type(exc).__name__} instead of LoadFailure: {exc}"
    return False, f"LOADED CLEAN with {len(entries)} task(s); the guard did not fire"


def check_refusals_fire(run_bench, work: Path) -> None:
    print("\nrefusals (roadmap P1.2: a split that cannot be trusted is an error, not a warning)")
    cases: list[tuple[str, str, Any, tuple[str, ...]]] = [
        (
            "R1 missing split",
            "tasks-r1",
            lambda d: declare_split(task_files(d)[0], None),
            ("split",),
        ),
        (
            "R2 alias: split = \"DEV\"",
            "tasks-r2-dev",
            lambda d: declare_split(task_files(d)[0], '"DEV"'),
            ("DEV", RUST_SPLIT_OWNER),
        ),
        (
            "R2 alias: split = \"Development\" (right concept, wrong spelling)",
            "tasks-r2-dev2",
            lambda d: declare_split(task_files(d)[0], '"Development"'),
            ("Development",),
        ),
        (
            "R2 no case-folding: split = \"development\"",
            "tasks-r2-lower",
            lambda d: declare_split(task_files(d)[0], '"development"'),
            ("development",),
        ),
        (
            "R2 non-string: split = 3",
            "tasks-r2-int",
            lambda d: declare_split(task_files(d)[0], "3"),
            ("split",),
        ),
        (
            "R4 every task DEVELOPMENT (holdout and regression are empty)",
            "tasks-r4",
            lambda d: split_every_task(d, "DEVELOPMENT"),
            ("split",),
        ),
    ]

    for label, name, mutate, mention in cases:
        tree = copy_tree(work, name)
        split_every_task(tree)
        mutate(tree)
        bump("trees_examined")
        refused, detail = _expect_refusal(run_bench, tree, mention)
        check(f"{label} is refused", refused, detail[:150])

    # R3 -- duplicate task_id. Shown in the direction that matters: the oracle
    # check U1 (run_bench.py:624-628) compares each task to ITS OWN oracle, so
    # two fixtures sharing an id whose oracles agree both pass it. The duplicate
    # then double-counts one task in task_set_digest and in the agent's
    # provider_calls_made denominator. Mirrors TaskSet::validate (evaluation/wind-evaluation/src/tasks/mod.rs:86-90).
    print("\nR3 duplicate task_id (the existing oracle check cannot catch this)")
    tree = copy_tree(work, "tasks-r3")
    split_every_task(tree)
    files = task_files(tree)
    set_task_id(files[0], files[0].parent / "oracle.json", "WA99-SHARED-ID-01")
    set_task_id(files[1], files[1].parent / "oracle.json", "WA99-SHARED-ID-01")
    bump("trees_examined")

    # The U1 evidence is gathered from entries built DIRECTLY, not from
    # load_tasks. Once the guard works, load_tasks refuses this tree -- which is
    # the correct outcome, but it means the loader can no longer be the source of
    # the "U1 would have passed" measurement. Building the two entries by hand
    # is what keeps that half of the claim provable in the patched harness.
    crate_index = run_bench.build_crate_index(REPO)
    u1_passed_for_both = True
    u1_details: list[str] = []
    for path in files[:2]:
        parsed = tomllib.loads(path.read_text(encoding="utf-8"))
        oracle = json.loads((path.parent / "oracle.json").read_text(encoding="utf-8"))
        entry = {
            "domain": path.parent.name,
            "task": parsed,
            "oracle": oracle,
            "task_toml_path": path,
            "oracle_path": path.parent / "oracle.json",
            "task_id": parsed.get("task_id"),
            "split": parsed.get("split"),
        }
        checks = run_bench.oracle_checks(entry, crate_index, REPO)
        record = next((r for r in checks.records if r["id"] == "U1.task_id_matches"), None)
        # The record's verdict key is `ok` (run_bench.py:564), not `passed`.
        if record is None or not record.get("ok"):
            u1_passed_for_both = False
        u1_details.append(f"{entry['domain']}: ok={record.get('ok') if record else None}")
    check(
        "U1.task_id_matches PASSES for both copies -- so only the split guard can see this",
        u1_passed_for_both,
        "two fixtures, one task_id, two agreeing oracles; U1 compares each to its own "
        f"oracle ({'; '.join(u1_details)})",
    )

    ids = [
        tomllib.loads(p.read_text(encoding="utf-8")).get("task_id") for p in files[:2]
    ]
    check(
        "the duplicate is really present in the fixture tree",
        len(set(ids)) == 1 and ids[0] is not None,
        f"{ids[0]!r} declared by both {files[0].parent.name} and {files[1].parent.name}",
    )

    refused, detail = _expect_refusal(run_bench, tree, ("WA99-SHARED-ID-01",))
    check(
        "R3 duplicate task_id is refused, naming the offender",
        refused,
        detail[:150],
    )

    # The healthy direction. A guard that has only ever refused cannot tell a
    # working guard from a broken one.
    print("\nhealthy path (the refusals above must not be blanket-refusing)")
    good = copy_tree(work, "tasks-good")
    healthy_tree(good)
    bump("trees_examined")
    try:
        entries = run_bench.load_tasks(good)
        carried = [e for e in entries if not isinstance(e.get("split"), str)]
        check(
            "a correctly-split tree loads clean and every task carries a split",
            len(entries) == 33 and not carried,
            f"{len(entries)} task(s) loaded, {len(carried)} without a split key",
        )
        counts: dict[str, int] = {}
        for entry in entries:
            key = entry.get("split")
            if isinstance(key, str):
                counts[key] = counts.get(key, 0) + 1
        check(
            "the three splits are all non-empty (the loader's own rule)",
            bool(counts) and all(counts.get(s, 0) > 0 for s in getattr(run_bench, "TASK_SPLITS", ())),
            f"observed {counts}",
        )
    except Exception as exc:  # noqa: BLE001
        check("a correctly-split tree loads clean", False, f"raised {type(exc).__name__}: {exc}")

    # R8 -- NOT REFUSED. evolution/task.toml:13-16 declares development=2,
    # regression=2, holdout=1 for a directory holding exactly ONE task. That
    # describes the crate's five scenarios, not this task set, so a strict count
    # comparison would fire against correct data. Recorded, never a gate.
    print("\nR8 declared [splits] drift -- recorded, NOT refused")
    evo = good / "evolution" / "task.toml"
    declared = (tomllib.loads(evo.read_text(encoding="utf-8")) or {}).get("splits")
    check(
        "the one fixture with a [splits] table still loads",
        isinstance(declared, dict) and len(declared) == 3,
        f"evolution declares {declared!r}; load_tasks returned without refusing",
    )


# --------------------------------------------------------------------------
# job 3 -- the pin
# --------------------------------------------------------------------------


def check_pin_detects_drift(run_bench, work: Path) -> None:
    print("\nsplit pin (run_bench.py must re-hash before it spends anything)")
    verify = getattr(run_bench, "verify_split_pin", None)
    if verify is None:
        check(
            "verify_split_pin exists",
            False,
            "run_bench has no verify_split_pin: 'split được pin trước run' is currently a "
            "comment, not a check. Nothing re-reads a fixture between load and provider spend.",
        )
        return

    tree = copy_tree(work, "tasks-pin")
    healthy_tree(tree)
    entries = run_bench.load_tasks(tree)
    bump("trees_examined")

    clean = verify(entries)
    check(
        "an untouched tree pins clean",
        clean == [],
        f"verify_split_pin returned {clean!r} over {len(entries)} task(s)",
    )

    # The direction that matters: a byte that moved under the run.
    victim = task_files(tree)[0]
    victim.write_text(victim.read_text(encoding="utf-8") + "\n# a task moved after it was loaded\n",
                      encoding="utf-8")
    drift = verify(entries)
    check(
        "a task.toml edited after load is detected and named",
        len(drift) == 1 and str(victim) in drift[0],
        f"verify_split_pin -> {drift!r}",
    )


# --------------------------------------------------------------------------
# job 4 -- the artifact says it
# --------------------------------------------------------------------------
#
# A field that exists in the JSON but never reaches stdout is silence; the repo
# has already learned that with `binaries`. So the per-split counts and digests
# are read back off a real report AND off the real printed output.


def check_artifact_reports_splits(run_bench, harness_path: Path, work: Path) -> None:
    print("\nartifact (a split that is only in JSON is not reported)")
    if not hasattr(run_bench, "split_map"):
        check(
            "run_bench.split_map exists",
            False,
            "no per-split digest map; nothing can say which split moved",
        )
        return

    tree = copy_tree(work, "tasks-artifact")
    healthy_tree(tree)

    out = work / "artifact.json"
    # --repo-root is passed explicitly because the harness under test may be a
    # copy living outside the repo, and `find_repo_root` (run_bench.py:207-214)
    # walks up from the harness's own directory -- which, for a temp copy, finds
    # no Cargo.toml and refuses before it ever looks at a fixture.
    proc = subprocess.run(
        [sys.executable, str(harness_path), "--repo-root", str(REPO),
         "--tasks-dir", str(tree), "--no-arm", "--out", str(out)],
        capture_output=True, text=True, encoding="utf-8",
        env={**os.environ, "PYTHONIOENCODING": "utf-8"}, timeout=600,
    )
    bump("trees_examined")
    if proc.returncode != 0:
        check("the harness runs over a split-declaring tree", False,
              f"exit={proc.returncode}: {(proc.stdout + proc.stderr).strip()[-220:]}")
        return
    check("the harness runs over a split-declaring tree", True, f"exit=0, {out.name} written")

    report = json.loads(out.read_text(encoding="utf-8"))
    splits = (report.get("population") or {}).get("splits") or {}
    by_split = splits.get("by_split") or {}
    bump("variants_reported", len(by_split))
    check(
        "population.splits.by_split carries tasks, ids and a digest per split",
        bool(by_split) and all(
            isinstance(v.get("tasks"), int) and v.get("task_ids") and v.get("digest")
            for v in by_split.values()
        ),
        "; ".join(f"{k}={v.get('tasks')}" for k, v in sorted(by_split.items())) or "no by_split",
    )
    check(
        "the split pin is timestamped, not merely asserted",
        isinstance(splits.get("pinned_at"), str) and splits["pinned_at"] != "",
        f"pinned_at={splits.get('pinned_at')!r}",
    )
    check(
        "declared_count_drift is RECORDED (evolution's [splits] table disagrees on purpose)",
        isinstance(splits.get("declared_count_drift"), list) and splits["declared_count_drift"],
        f"declared_splits={splits.get('declared_splits')!r} "
        f"drift={splits.get('declared_count_drift')!r}",
    )

    oracle_rows = ((report.get("oracle") or {}).get("per_task")) or []
    missing = [r.get("task_id") for r in oracle_rows if "split" not in r]
    check(
        "every oracle per_task row names its split",
        bool(oracle_rows) and not missing,
        f"{len(oracle_rows) - len(missing)}/{len(oracle_rows)} rows carry a split"
        + (f"; missing {missing[:3]}" if missing else ""),
    )

    printed = proc.stdout
    check(
        "the SPLIT PIN reaches stdout, not only the JSON",
        "SPLIT PIN" in printed and all(str(s) in printed for s in by_split),
        "a field present in the artifact but absent from stdout is silence",
    )


# --------------------------------------------------------------------------
# both-directions proof for job 1
# --------------------------------------------------------------------------


def check_vocabulary_guard_is_not_a_tautology(run_bench, work: Path) -> None:
    """Plant a variant on the RUST side and prove job 1 turns red.

    Without this, job 1 could be a check that compares a tuple to itself and is
    green for a reason unrelated to Rust.

    `work` MUST be a fresh mkdtemp: this writes a file, and a fixed filename in
    the shared system temp would overwrite whatever else happens to be there.
    """
    print("\nvocabulary drift (proves job 1 reads Rust, not its own tuple)")
    work.mkdir(parents=True, exist_ok=True)
    planted = work / "tasks_mod_planted.rs"
    text = TASKS_MOD.read_text(encoding="utf-8")
    if 'Holdout => "HOLDOUT",' not in text:
        check("the planting anchor exists in tasks/mod.rs", False,
              "could not find `Holdout => \"HOLDOUT\",`; the drift proof did not run")
        return
    planted.write_text(text.replace('Holdout => "HOLDOUT",', 'Holdout => "HOLDOUT",\n        Drifted => "DRIFTED",'),
                       encoding="utf-8")
    try:
        widened = rust_split_wire_strings(planted)
    except ValueError as exc:
        check("planting a Rust variant is visible to the parser", False, str(exc))
        return
    check(
        "planting a Rust variant changes what the parser reads",
        widened == ["DEVELOPMENT", "REGRESSION", "HOLDOUT", "DRIFTED"],
        f"read {widened!r}",
    )
    # The Python side of the comparison. If run_bench has no TASK_SPLITS at all
    # the top-level check above has already said so; here we still have to be
    # able to run a drift comparison, so the mirror is stood up explicitly and
    # torn down afterwards either way.
    had_own = hasattr(run_bench, "TASK_SPLITS")
    original = getattr(run_bench, "TASK_SPLITS", None)
    run_bench.TASK_SPLITS = tuple(widened[:-1])
    try:
        problems = check_vocabulary_matches_rust(tasks_mod=planted)
    finally:
        if had_own:
            run_bench.TASK_SPLITS = original
        else:
            del run_bench.TASK_SPLITS
    check(
        "job 1 FAILS when Rust and Python disagree",
        bool(problems),
        problems[0][:150] if problems else "the guard passed a vocabulary that does not exist in Rust",
    )
    restored = check_vocabulary_matches_rust(
        tasks_mod=TASKS_MOD, python_vocab=original if had_own else None
    )
    check(
        "and passes again on the real file (the failure was the drift, not a broken check)",
        restored == [],
        restored[0][:150] if restored else f"clean: Rust agrees with run_bench ({had_own=})",
    )


def check_committed_tree_matches_the_rule(run_bench, tasks_dir: Path) -> None:
    """The REAL fixtures must still satisfy the rule `run_bench` documents.

    Everything else in this file works on a COPY under a temp directory, and
    `healthy_tree()` deliberately rewrites that copy's splits from FIXTURE_SPLITS
    so the loader's refusals have a valid tree to fail against. That is
    correct for testing the LOADER and blind to the DATASET: the guard reported
    DEVELOPMENT=26/REGRESSION=4/HOLDOUT=3 while the repository actually holds
    16/10/7, because the numbers it printed were its own.

    So nothing here was looking at the committed assignment, and a rule-
    violating edit passed every guard. Measured: changing
    `evaluation/tasks/kernel/task.toml` from REGRESSION to HOLDOUT -- a task the
    hash rule assigns to REGRESSION -- left this file, check_harness_contract,
    check_agent_contract and check_admission_contract all at exit 0.

    That is the exact contamination P1.2 exists to prevent. "Holdout không dùng
    tuning" is only meaningful if moving a task INTO DEVELOPMENT after a score
    is known is loud. A one-word diff in a reviewed PR is the mechanism the
    harness relies on; this check is what makes it load-bearing.

    The rule is only consultable through `split_for_task_id`, which is the
    reference implementation the harness ships. If it is absent the check says
    so rather than passing vacuously -- an unavailable rule is not a satisfied
    rule.
    """
    rule = getattr(run_bench, "split_for_task_id", None)
    if not callable(rule):
        check(
            "run_bench.split_for_task_id exists, so the committed splits can be re-derived",
            False,
            "the reference implementation the docstring points at is gone; this check "
            "cannot verify anything and must not report ok",
        )
        return

    drifted: list[str] = []
    counts: dict[str, int] = {}
    for path in task_files(tasks_dir):
        with open(path, "rb") as handle:
            task = tomllib.load(handle)
        declared = task.get("split")
        task_id = task.get("task_id") or ""
        if not task_id:
            drifted.append(f"{path.parent.name}: no task_id, so the rule cannot be applied")
            continue
        expected = rule(task_id)
        counts[expected] = counts.get(expected, 0) + 1
        if declared != expected:
            drifted.append(
                f"{path.parent.name}: task_id={task_id} declares {declared!r}, "
                f"the rule assigns {expected!r}"
            )
    check(
        "every committed split matches the rule the harness documents",
        not drifted,
        "; ".join(drifted[:4]) if drifted else
        f"{sum(counts.values())} fixture(s): "
        + ", ".join(f"{k}={v}" for k, v in sorted(counts.items()))
        + " -- counted from the REPOSITORY, not from a copy this guard rewrote",
    )
    # All three populations must be non-empty on the real tree. The loader
    # refuses an empty split; asserting it here means the refusal is a live
    # property of the shipped dataset rather than of a synthetic one.
    empty = sorted(name for name, n in counts.items() if n == 0)
    check(
        "no split is empty in the committed dataset",
        not empty and len(counts) == 3,
        f"empty={empty or 'none'}; distinct splits present={len(counts)}"
        if not empty else f"empty={empty}",
    )


# --------------------------------------------------------------------------
# main
# --------------------------------------------------------------------------


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Prove the split contract's refusals fire, in both directions."
    )
    parser.add_argument(
        "--run-bench",
        type=Path,
        default=REPO / "evaluation" / "bench" / "run_bench.py",
        help="harness under test; point this at a patched COPY to check a patch "
             "before the repo's own file is edited",
    )
    args = parser.parse_args(argv)

    for stream in (sys.stdout, sys.stderr):
        with contextlib.suppress(AttributeError, OSError):
            stream.reconfigure(encoding="utf-8", errors="replace")

    harness_path = args.run_bench.resolve()
    print(f"harness under test : {harness_path}")
    print(f"Rust vocabulary    : {RUST_SPLIT_OWNER}")

    if not harness_path.is_file():
        print(f"harness not found: {harness_path}", file=sys.stderr)
        return 1
    if harness_path.resolve() != (REPO / "evaluation" / "bench" / "run_bench.py").resolve():
        print("  note: this is NOT the repo's own run_bench.py; results describe the copy")

    run_bench = load_run_bench(harness_path)
    bump("variants_read", 0)

    print("\nvocabulary ownership (Rust owns it; Python mirrors it)")
    problems = check_vocabulary_matches_rust()
    check(
        "run_bench.TASK_SPLITS equals the Rust wire strings, in order",
        not problems,
        problems[0][:150] if problems else f"{(REPO / RUST_SPLIT_OWNER).as_posix()} and run_bench agree",
    )

    # On the repository's own fixtures, NOT on a copy this guard rewrites. Every
    # other check in this file works on the copy; this is the one that makes the
    # committed dataset itself auditable.
    print("\nthe COMMITTED dataset, not the guard's own copy")
    check_committed_tree_matches_the_rule(run_bench, TASKS_DIR)

    # One mkdtemp for the whole run, removed in the `finally`. Every file this
    # guard writes lives under it -- including the planted Rust source, which
    # must not land at a fixed name in the shared system temp.
    work = Path(tempfile.mkdtemp(prefix="windagent-split-contract-"))
    try:
        check_vocabulary_guard_is_not_a_tautology(run_bench, work / "drift")
        check_refusals_fire(run_bench, work)
        check_pin_detects_drift(run_bench, work)
        check_artifact_reports_splits(run_bench, harness_path, work)
    finally:
        shutil.rmtree(work, ignore_errors=True)

    print()
    print(
        "examined: "
        + ", ".join(f"{k}={v}" for k, v in sorted(EXAMINED.items()))
        + f", refusals asserted={len([f for f in FAILURES])} failed so far"
    )
    if FAILURES:
        print(f"FAILED: {len(FAILURES)} check(s) -- " + "; ".join(FAILURES))
        return 1
    print("ok: every split refusal in this file fired, and every healthy path stayed healthy")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
