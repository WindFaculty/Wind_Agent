#!/usr/bin/env python3
"""Measure how much of the task suite the Rust source can actually answer.

THE FINDING THIS EXISTS TO QUANTIFY
-----------------------------------
The 33-task suite reports 245/245 gate checks and coherence 1.0. That number
is the task document agreeing with the oracle document. Neither is checked
against the code they describe, so the suite would stay perfectly green if the
crates were deleted.

A benchmark of the form "read this crate and tell me what it returns" is only
answerable if the expected answer is something the crate defines. Where it is
not, the only way a model can score is by confabulating a string that appears
nowhere -- which measures a willingness to invent, not an ability to read.

WHAT IT CHECKS
--------------
Every ground-truth string a task asserts is matched against the text of every
`.rs` file in the repository, and graded by how strong the evidence is:

  exact    the answer appears verbatim in one .rs file
            (covers `LeaseError::StaleGeneration`, `REPORTED_STALE`)
  split    the answer is a dotted access, so each segment is looked for in the
            same file -- `SoakReport.bounded` is written `report.bounded` at
            the call site and the two halves never appear adjacently
  absent   no file in the repository contains it. A task expecting a name the
            crate cannot produce is not a task.

VACUITY IS REPORTED, NOT SCORED
-------------------------------
This is the trap that bit an earlier version of this file. It only recognised
SCREAMING_SNAKE tokens. The moment an invented `WRITE_FENCED` was renamed to the
real `LeaseError::StaleGeneration`, the regex stopped matching that task at all,
the token count fell to zero, and the task was reported clean -- having been
scanned by nothing. A gate that is green because it looked at no evidence looks
exactly like a gate that is green because the evidence is good.

So a task that yields zero recognised answers is counted as UNMEASURED and
printed as such. It never contributes to "grounded". Silence is not a pass.

Stdlib only, like the harness. `tomllib` needs CPython >= 3.11.
"""

from __future__ import annotations

import glob
import json
import os
import re
import subprocess
import sys
import tomllib

REPO_ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "..", ".."))

# The shapes a ground-truth answer can now take, after the suite was repointed
# at identifiers the code actually defines. Rust names things `Type::Variant`,
# config names things `section.key.flag`, and code reads fields off a value --
# so all three are recognised, and anything unrecognised is surfaced as
# unrecognised rather than silently dropped.
PATTERNS = (
    # LeaseError::StaleGeneration, ResourceConflict::HeldBy
    re.compile(r"\b[A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)+\b"),
    # hard.deny.sandbox_unavailable
    re.compile(r"\b[a-z][a-z0-9_]*(?:\.[a-z][a-z0-9_]*){2,}\b"),
    # SoakReport.bounded (a field read, spelled with its type in the fixture)
    re.compile(r"\b[A-Z][A-Za-z0-9_]*\.[a-z_][a-z0-9_]*\b"),
    # A bare verdict code in the house style that predates this rewrite.
    re.compile(r"\b[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)+\b"),
)

# Domain vocabulary rather than answers to a question.
VOCABULARY = {"PII"}


def rust_files() -> list[tuple[str, str]]:
    """Every tracked .rs file and its text.

    Enumerated through `git ls-files` so the scan cannot wander into target/,
    which is both enormous and not source.
    """
    listing = subprocess.run(
        ["git", "ls-files", "*.rs"],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
        check=True,
    ).stdout.split()
    out: list[tuple[str, str]] = []
    for rel in listing:
        try:
            with open(os.path.join(REPO_ROOT, rel), encoding="utf-8", errors="replace") as fh:
                out.append((rel, fh.read()))
        except OSError:
            continue
    return out


def answers_in(node) -> set[str]:
    """Every answer-shaped string anywhere in a task's documents."""
    found: set[str] = set()

    def walk(value):
        if isinstance(value, dict):
            for key, item in value.items():
                if isinstance(item, str) and key in (
                    "expected", "verdict", "code", "outcome", "stale_worker",
                    "lease_expired", "partial_write", "journal_ahead_of_store",
                    "unavailable_verdict", "write_verdict", "state_after_restart",
                ):
                    found.update(extract(item))
                walk(item)
        elif isinstance(value, list):
            for item in value:
                walk(item)
        elif isinstance(value, str):
            found.update(extract(value))

    walk(node)
    return found


def extract(text: str) -> set[str]:
    hits: set[str] = set()
    for pattern in PATTERNS:
        hits.update(pattern.findall(text))
    return {h for h in hits if len(h) >= 5 and h not in VOCABULARY}


def grade(answer: str, files: list[tuple[str, str]]) -> tuple[str, str]:
    """Grade one answer. Returns (verdict, where). Verdict is exact/split/absent."""
    stripped = answer.lstrip("!").strip()
    for rel, text in files:
        if stripped in text:
            return "exact", rel
    if "." in stripped and "::" not in stripped:
        head, _, tail = stripped.rpartition(".")
        for rel, text in files:
            if head in text and ("." + tail) in text:
                return "split", rel
    return "absent", "-"


def main() -> int:
    files = rust_files()
    rows = []
    for task_path in sorted(glob.glob(os.path.join(REPO_ROOT, "evaluation", "tasks", "*", "task.toml"))):
        domain = os.path.basename(os.path.dirname(task_path))
        with open(task_path, "rb") as fh:
            task = tomllib.load(fh)
        oracle_path = os.path.join(os.path.dirname(task_path), "oracle.json")
        oracle = {}
        if os.path.exists(oracle_path):
            with open(oracle_path, encoding="utf-8") as fh:
                oracle = json.load(fh)

        answers = answers_in(task) | answers_in(oracle)
        graded = [(a, *grade(a, files)) for a in sorted(answers)]
        absent = [(a, w) for a, v, w in graded if v == "absent"]
        weak = [(a, w) for a, v, w in graded if v == "split"]
        rows.append(
            {
                "domain": domain,
                "answers": len(answers),
                "exact": sum(1 for _, v, _ in graded if v == "exact"),
                "split": len(weak),
                "absent": len(absent),
                "unmeasured": len(answers) == 0,
                "absent_list": absent,
                "split_list": weak,
            }
        )

    measured = [r for r in rows if not r["unmeasured"]]
    unmeasured = [r for r in rows if r["unmeasured"]]
    total = sum(r["answers"] for r in rows)
    exact = sum(r["exact"] for r in rows)
    split = sum(r["split"] for r in rows)
    absent = sum(r["absent"] for r in rows)

    print(f"tasks scanned            : {len(rows)}")
    print(f"  measured               : {len(measured)}")
    print(f"  UNMEASURED (0 answers) : {len(unmeasured)}")
    print(f"ground-truth answers     : {total}")
    print(f"  exact in a .rs file    : {exact}")
    print(f"  split across a .rs file: {split}")
    print(f"  ABSENT from Rust       : {absent}")
    print()
    print(f"{'domain':14s} {'ans':>4s} {'exact':>6s} {'split':>6s} {'ABSENT':>7s}  detail")
    for r in rows:
        if r["unmeasured"]:
            flag = "  <-- UNMEASURED: no answer-shaped token; nothing was checked"
            detail = "(scanned nothing -- this is not a pass)"
        elif r["absent"]:
            flag = "  <-- cannot be answered from source"
            detail = ", ".join(a for a, _ in r["absent_list"][:5])
        elif r["split"]:
            flag = "  (split evidence: type and field co-located, not adjacent)"
            detail = ", ".join(a for a, _ in r["split_list"][:5])
        else:
            flag, detail = "", ""
        print(
            f"{r['domain']:14s} {r['answers']:>4d} {r['exact']:>6d} {r['split']:>6d} "
            f"{r['absent']:>7d}  {detail}{flag}"
        )

    print()
    if absent:
        print(
            f"{absent}/{total} expected answers ({100 * absent / max(total, 1):.0f}%) appear nowhere in\n"
            "the Rust source. A task expecting a name the crate cannot produce is not a task:\n"
            "the only way to score on it is to invent the string, which measures\n"
            "confabulation. Point the oracle at what the code actually defines --\n"
            "scheduler/lease.rs:50 spells it `StaleGeneration`, restore/error.rs:10 spells it\n"
            "`RestoreError::Integrity` -- before any agent is pointed at this suite."
        )
    if unmeasured:
        print(
            f"\n{len(unmeasured)} task(s) yielded no answer-shaped token at all. Those are UNMEASURED,\n"
            "not passing: the scan found nothing to check. Give each one an identifier\n"
            "the Rust source defines, or accept that it measures nothing."
        )
    if absent or unmeasured:
        return 1
    print("Every expected answer is present in the Rust source, and every task was measured.")
    return 0


if __name__ == "__main__":
    sys.exit(main())