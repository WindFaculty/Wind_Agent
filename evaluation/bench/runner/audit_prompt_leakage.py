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

# The leak gate answers "is this identifier in the prompt?"; the grounding audit
# answers "what are the identifiers?". Sharing the second one's extractor keeps
# them from disagreeing about what the first one is even supposed to look for.
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

# Distinctive enough that a shared run of this length is not chance.
#
# The sizes depend on the SHAPE of the answer, because the two shapes leak
# differently. A SCREAMING_SNAKE verdict is invented for the fixture and exists
# nowhere else, so any run of it in the prompt is a giveaway -- hence the tight
# eight-character window. `Type::Variant` is the opposite: the Type half is the
# crate or module the question is *about*, and a prompt that refuses to name
# the crate asks a question nobody can locate. Windowing across the join
# therefore flags "Blender" -- eight characters of `BlenderError::VersionLocked`
# -- for a prompt that only ever said which adapter it meant. So for a path
# answer the distinctive part is the Variant, and that is what gets windowed.
SCREAMING_FRAGMENT_SIZES = (16, 10, 8)
VARIANT_FRAGMENT_SIZES = (8, 6)


def fragment_sizes(truth: str) -> tuple[tuple[int, ...], str]:
    """Which window sizes apply, and which part of the answer they run over.

    Returns (sizes, subject) where `subject` is the string to window over.
    """
    if "::" in truth:
        # The variant carries the meaning; the type names the subject.
        return VARIANT_FRAGMENT_SIZES, truth.split("::")[-1]
    if truth.isupper() or (truth.replace("_", "").isupper() and "_" in truth):
        return SCREAMING_FRAGMENT_SIZES, truth
    if "." in truth:
        # A dotted config key: window the whole thing, but not this tightly --
        # "hard.deny.sandbox_unavailable" is four ordinary words joined.
        return (12, 9), truth
    return SCREAMING_FRAGMENT_SIZES, truth


def normalize(text: str) -> str:
    """Collapse the differences that are not information: case, spacing, paths."""
    return re.sub(r"[\s_\-:]+", "", str(text)).lower()


DROPPED = re.compile(r"[\s_\-:]+")


def original_span(subject: str, start: int, size: int) -> str:
    """The characters of `subject` that normalise to `subject[start:start+size]`.

    `normalize` drops separators, so a normalised index is not a character
    offset in the original. This walks the original and keeps exactly the
    characters that survived, which is what puts the CamelCase humps back.
    """
    kept: list[str] = []
    seen = 0
    index = 0
    while index < len(subject) and seen < start + size:
        if DROPPED.fullmatch(subject[index]):
            index += 1
            continue
        if seen >= start:
            kept.append(subject[index])
        seen += 1
        index += 1
    return "".join(kept)


def is_distinctive(span: str) -> bool:
    """Does this fragment identify anything, or is it just an English word?

    Normalising lowercases and strips separators, which lets a window slide
    entirely inside one half of a CamelCase answer. For `SkillError::MissingSkill`
    the six-character window at offset 6 is exactly `Skill` -- an ordinary word
    that any question about this crate has to be allowed to say. Flagging that
    is the same false positive as a window landing inside `History`, and it is
    worse here because the word *is* the subject of the question.

    A fragment is distinctive only when it straddles a boundary in the original
    spelling: a hump after the first character, or a separator. That still
    catches every real leak, because a leak has to reproduce the answer's
    internal structure to be worth catching.
    """
    return any(character.isupper() or character.isdigit() for character in span[1:]) or any(
        character in "_" for character in span[1:]
    )


def iter_truth_values(oracle: dict, task: dict) -> list[tuple[str, str]]:
    """Pull every ground-truth string the task asserts, with where it came from.

    Delegates to the grounding audit's extractor instead of keeping a list of key
    names here. Two gates that each decide for themselves what "the answer" is
    will drift, and the drift is invisible from outside: one reports a clean
    result computed over answers the other never counted.

    That drift had already happened twice. This walked `oracle["claims"]` only,
    and `compaction/oracle.json` files its four answers under a `compaction` key,
    so one of four was examined. Widening the walk to the whole oracle did not
    fix it either, because that oracle names them `verdict` / `atomic_unit` /
    `history_ceiling` -- none of which is a key this file knew to look for. The
    keys were the bug, not the walk, so the list of keys is gone.
    """
    from audit_oracle_grounding import answers_in

    from_task = answers_in(task)
    from_oracle = answers_in(oracle)
    return [("task.toml", a) for a in sorted(from_task)] + [
        ("oracle.json", a) for a in sorted(from_oracle - from_task)
    ]


def scan_prompt(prompt: str, truths: list[tuple[str, str]], domain: str = "probe") -> list[tuple[str, str, str]]:
    """Leak findings for one prompt against the ground truth it should withhold.

    Split out from check_one so the detector can be tested by planting violations
    rather than by reading it and agreeing with it. A leak detector that has only
    ever returned clean is indistinguishable from one that does not work.
    """
    low = prompt.lower()
    flat = normalize(prompt)
    findings: list[tuple[str, str, str]] = []

    for path, truth in truths:
        token = truth.strip()
        if token.lower() in low:
            findings.append(("FAIL", domain, f"{path} = {token!r} appears verbatim in the prompt"))
            continue
        # The variant alone is a leak even when the type is not mentioned.
        tail = token.split("::")[-1]
        if "::" in token and len(tail) >= 4 and tail.lower() in low:
            findings.append(
                ("FAIL", domain, f"the variant {tail!r} of {path} ({token!r}) appears in the prompt")
            )
            continue
        sizes, subject = fragment_sizes(token)
        nflat = normalize(subject)
        for size in sizes:
            if len(nflat) > size:
                step = 4 if size in SCREAMING_FRAGMENT_SIZES else 3
                windows = [
                    nflat[i : i + size]
                    for i in range(0, len(nflat) - size + 1, step)
                    # A window that lands inside one word of the answer names no
                    # identifier; only one that straddles a boundary can.
                    if is_distinctive(original_span(subject, i, size))
                ]
                hit = next((w for w in windows if w in flat), None)
                if hit is not None:
                    findings.append(
                        (
                            "FAIL",
                            domain,
                            f"a {size}-char fragment {hit!r} of {subject!r} "
                            f"(from {path} = {token!r}) is in the prompt",
                        )
                    )
                    break
        if "::" in token:
            head = token.split("::", 1)[0]
            if len(head) >= 5 and normalize(head) in flat:
                findings.append(
                    ("WARN", domain, f"prompt names {head!r}, the parent of the answer {token!r}")
                )
    return findings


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

    findings = scan_prompt(prompt, iter_truth_values(oracle, task), domain)

    oracle_keys = set(re.findall(r'"([a-z_]{4,})"\s*:', json.dumps(oracle)))
    handed_over = sorted(k for k in oracle_keys if k in prompt.lower())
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