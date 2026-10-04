#!/usr/bin/env python3
"""Refuse a benchmark whose questions contain their own answers.

WHY THIS EXISTS
---------------
The roadmap treats one thing as unforgivable: a score that looks earned and
was not. The cheapest way to manufacture a pass rate is to write the prompt so
it states the verdict -- "which SkillError variant is raised when the tool is
missing?" hands over both the enum and the condition, and a model scores 1.0
while having learned nothing. The number then means nothing, and it is worse
than no number because it looks like evidence.

So this runs as a gate, not as advice. Exit code is non-zero when any prompt
leaks, which is what a CI step or the runner's pre-flight keys off.

WHAT IT TREATS AS A LEAK
------------------------
  1. the ground truth appearing verbatim in the prompt;
  2. a long distinctive fragment of it (the same leak, spelled differently);
  3. handing over the namespace while asking for the member -- asking "give the
     exact variant name from SkillError" when the answer is
     "SkillError::MissingTool" is a full leak with a plausible-looking surface;
  4. the oracle's own JSON keys appearing in the prompt, which usually means
     the prompt was written by reading the answer document.

(3) and (4) are heuristics and can be wrong. They are reported as WARN, never
as FAIL, because a gate that cries wolf gets switched off -- and a gate nobody
trusts protects nothing.

A PROVEN FALSE GREEN, AND WHAT IT TAUGHT
---------------------------------------
The first version of this file reported green on a prompt that plainly stated
its own answer. The `prompt = ` line had been appended below a `[fixture]`
table header, so tomllib parsed it as a key of that table rather than a
top-level key. The gate then iterated zero prompts and reported zero leaks --
green, having examined nothing. It was fixed by anchoring the insertion on the
`title = ` line instead.

That is why the summary line prints how many prompts were actually scanned, and
why a suite where the count is 0 alongside a non-zero leak count is treated as
suspicious rather than clean.

Stdlib only, like the harness. `tomllib` needs CPython >= 3.11.
"""

from __future__ import annotations

import glob
import json
import os
import re
import sys
import tomllib

REPO_ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "..", ".."))

# Distinctive enough that a shared run of this length is not chance. Eight
# characters of an uppercase SCREAMING_CASE token is already a giveaway.
FRAGMENT_SIZES = (16, 10, 8)


def normalize(text: str) -> str:
    """Collapse the differences that are not information: case, spacing, paths."""
    return re.sub(r"[\s_\-:]+", "", str(text)).lower()


def iter_truth_values(oracle: dict, task: dict) -> list[tuple[str, str]]:
    """Pull every ground-truth string the task asserts, with where it came from.

    Walks the oracle rather than trusting a `claims` key: the fixtures do not
    share one shape, and a gate that only understands its author's layout is a
    gate that silently passes everything else.
    """
    found: list[tuple[str, str]] = []

    def walk(node, path: str) -> None:
        if isinstance(node, dict):
            for key, value in node.items():
                # A key named "expected" is the fixture stating its own answer.
                if key in ("expected", "ground_truth", "answer") and not isinstance(
                    value, (dict, list)
                ):
                    found.append((f"{path}.{key}", value))
                walk(value, f"{path}.{key}")
        elif isinstance(node, list):
            for index, value in enumerate(node):
                walk(value, f"{path}[{index}]")

    walk(oracle.get("claims", {}), "claims")
    walk(task.get("scenarios", {}), "scenarios")
    walk(task.get("invariants", {}), "invariants")
    return [(p, v) for p, v in found if isinstance(v, str) and len(v.strip()) >= 4]


def check_one(domain: str) -> list[tuple[str, str, str]]:
    """Return findings for one task. Empty list means this task passes."""
    base = os.path.join(REPO_ROOT, "evaluation", "tasks", domain)
    task_path = os.path.join(base, "task.toml")
    oracle_path = os.path.join(base, "oracle.json")
    if not (os.path.exists(task_path) and os.path.exists(oracle_path)):
        return [("FAIL", domain, "fixture is missing task.toml or oracle.json")]

    with open(task_path, "rb") as handle:
        task = tomllib.load(handle)
    with open(oracle_path, encoding="utf-8") as handle:
        oracle = json.load(handle)

    prompt = task.get("prompt")
    if not prompt:
        # Not a leak. A missing prompt is a different problem, and conflating the
        # two would let "no prompt at all" pass this gate. It is counted and
        # reported separately so the zero is visible.
        return []

    low = prompt.lower()
    flat = normalize(prompt)
    findings: list[tuple[str, str, str]] = []

    for path, truth in iter_truth_values(oracle, task):
        token = truth.strip()
        if token.lower() in low:
            findings.append(("FAIL", domain, f"{path} = {token!r} appears verbatim in the prompt"))
            continue
        nflat = normalize(token)
        for size in FRAGMENT_SIZES:
            if len(nflat) > size:
                if any(nflat[i : i + size] in flat for i in range(0, len(nflat) - size + 1, 4)):
                    findings.append(
                        ("FAIL", domain, f"a {size}-char fragment of {path} ({token!r}) is in the prompt")
                    )
                    break
        # Namespace handed over, member asked for.
        if "::" in token:
            head = token.split("::", 1)[0]
            if len(head) >= 5 and normalize(head) in flat:
                findings.append(
                    ("WARN", domain, f"prompt names {head!r}, the parent of the answer {token!r}")
                )

    oracle_keys = set(re.findall(r'"([a-z_]{4,})"\s*:', json.dumps(oracle)))
    handed_over = sorted(k for k in oracle_keys if k in low)
    if handed_over:
        findings.append(
            ("WARN", domain, f"prompt reuses oracle key names: {handed_over[:6]}")
        )

    return findings


def main() -> int:
    roots = sorted(
        d
        for d in glob.glob(os.path.join(REPO_ROOT, "evaluation", "tasks", "*"))
        if os.path.isdir(d)
    )
    domains = [os.path.basename(d) for d in roots]
    all_findings = [f for domain in domains for f in check_one(domain)]

    fails = [f for f in all_findings if f[0] == "FAIL"]
    warns = [f for f in all_findings if f[0] == "WARN"]
    prompted = []
    for d in domains:
        with open(os.path.join(REPO_ROOT, "evaluation", "tasks", d, "task.toml"), "rb") as fh:
            if tomllib.load(fh).get("prompt"):
                prompted.append(d)

    print(f"tasks scanned : {len(domains)}")
    print(f"with a prompt : {len(prompted)}")
    if warns:
        print("\n-- warnings (heuristic; review by hand) --")
        for _, domain, detail in warns:
            print(f"  [{domain}] {detail}")
    if fails:
        print(f"leaks (FAIL)  : {len(fails)}")
        print("\n-- LEAKS: these questions already contain their answers --")
        for _, domain, detail in fails:
            print(f"  [{domain}] {detail}")
        print(
            "\nA score measured on a leaking prompt is not a result. "
            "Rewrite the question to describe the situation and withhold the verdict."
        )
        return 1

    print(f"leaks (FAIL)  : 0")
    if not prompted:
        print(
            "\nNOTE: no task carries a prompt yet, so nothing was examined. That is not a\n"
            "pass -- the suite falls back to each task's title, which asks nothing.\n"
            "Write a prompt for every task before quoting any agent score."
        )
    print("\nNo prompt contains its own ground truth.")
    return 0


if __name__ == "__main__":
    sys.exit(main())