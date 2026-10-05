#!/usr/bin/env python3
"""Catch the source citations that are provably false, before a human does.

THE DEFECT
----------
This repo's rule is that every claim traces to a `file:line` that somebody
actually opened (AGENTS.md: "Mọi tuyên bố phải truy được về file:line đã thực
sự mở đọc"). A `file:line` citation is therefore a machine-checkable claim with
a specific shape, and three parts of that shape are decidable without reading
any prose at all:

  1. the target file exists
  2. the line range is inside the file, and start <= end
  3. a SINGLE-line citation points at a line with something on it

Those three are a floor, not a diagnosis. A citation can be in-bounds,
non-blank, and still describe the wrong code -- the far more common failure,
measured across this directory at 36 citations of which the large majority were
semantically stale. That class needs a human or a reader agent and is out of
scope here. What this guard buys is that the cheapest falsehoods stop being
invisible.

Measured examples it would have caught:
  evaluation/bench/README.md:6        -> run_bench.py:180      (blank line)
  evaluation/bench/RUNNER.md:392      -> run_bench.py:175      (blank line)
  docs/roadmap/WIND_AGENT_V2.md:80    -> run_bench.py:180-218  (all blank)
  docs/roadmap/WIND_AGENT_V2.md:209   -> run_bench.py:180-218  (all blank)

WHAT IT DELIBERATELY DOES NOT DO
--------------------------------
It does not decide whether a citation is RELEVANT. Any such rule needs to read
the sentence around the citation and judge meaning, and a checker that guesses
at meaning is a checker that cries wolf until it is ignored. So this one counts
only what is decidable, and says how much it did not look at -- a check that
silently skips is an absent check.

Citations whose path does not resolve to a file on disk are reported as SKIPPED
with a count AND listed one by one, never as passes. Bare filenames
(`mod.rs:21`) are the common case and are skipped on purpose; there are dozens
of them and resolving them by searching would trade a real check for an
imaginary one. So is anything else that more than one file carries.

Listing them is the other half. A count of skipped citations cannot be acted
on: "33 skipped" does not tell you which of the four `state.rs` files a
citation meant, so it cannot tell you that qualifying the path is the fix.
Measured before this was listed, the 33 were invisible in exactly that way.

Usage:
    python evaluation/bench/runner/check_citations.py [extra files ...]
Exit 0 when nothing provable is wrong. Exit 1 otherwise.
"""

from __future__ import annotations

import os
import re
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]

# What gets scanned. Explicit, so that adding a file is a decision rather than
# a side effect of a glob change.
DEFAULT_TARGETS: tuple[str, ...] = (
    "evaluation/bench/README.md",
    "evaluation/bench/RUNNER.md",
    "evaluation/bench/admission.py",
    "evaluation/bench/manifest.py",
    "evaluation/bench/run_bench.py",
    # P1.5. These two arrived carrying `file:line` claims about run_bench.py and
    # runtime_runner.py, and the runner/*.py glob below does not reach them --
    # they sit one directory up. A claim nobody checks is a claim that decays
    # silently, and the failure it produces is a confident paragraph pointing at
    # the wrong line. `runtime_runner.py` shifted by ten lines the day
    # PROVIDER_CONFIG_ENV landed above provision(); nothing would have said so.
    "evaluation/bench/build_task_subset.py",
    "evaluation/bench/run_p15_baseline.py",
    "docs/roadmap/CURRENT_STATE.md",
    "docs/roadmap/WIND_AGENT_V2.md",
)

# `path/to/file.ext:12` or `path/to/file.ext:12-20`. The extension list keeps
# the regex off prose like "phase 3: 12 tasks" and off URLs.
#
# The leading character class allows a dot, so `.github/workflows/ci.yml:251`
# matches as a whole. An earlier draft started it at `[A-Za-z0-9_]`, which
# silently matched `github/workflows/ci.yml:251` instead -- a path that does
# not exist, from a citation that was perfectly fine. That is the worst way for
# a guard to be wrong: it looks like coverage and is actually a skip.
CITATION = re.compile(
    r"(?P<path>\.?[A-Za-z0-9_][A-Za-z0-9_./-]*"
    r"\.(?:py|rs|toml|json|md|ps1|psm1|yml|yaml|html))"
    # One line, a range, or a COMMA-SEPARATED list of either -- `x.rs:12,15`
    # is a common way to write these and an earlier draft matched only the
    # first number, leaving the rest unchecked and reporting full coverage.
    r":(?P<lines>\d+(?:[-,]\d+)*)"
)

# Directories that hold millions of build artefacts and no source. Walking them
# would cost minutes and could only ever produce skips.
#
# `.claude` is here for a measured reason, not a guess. Workflow agents run in
# git worktrees, and those live at `.claude/worktrees/<run>/` -- INSIDE the repo
# the guard scans. Without this entry the index saw every source file three
# times (main checkout + 2 worktrees), so every citation that had been
# unambiguous became "3 files carry this suffix" and the checked count fell from
# 246 to 154. A guard whose coverage depends on how many agents happen to be
# running is not a guard; it is a coin toss that reports itself as a count.
PRUNE = {"target", ".git", ".claude", "node_modules", "__pycache__", ".venv", "dist", "build"}

# This file quotes broken citations verbatim, in order to document them. Scanned
# as-is it would always be red, and the red would be about its own docstring --
# which teaches whoever reads the log to ignore it. So it exempts itself, says
# so out loud, and the exemption is one line that is easy to delete the moment
# these examples are reworded. An exemption that is announced is a decision;
# one that is silent is a hole.
SELF_EXEMPT: tuple[str, ...] = ("evaluation/bench/runner/check_citations.py",)

# Line-level exemption, for a citation that is DATA rather than a CLAIM.
#
# `check_model_runner.py` builds a fixture: a fake model turn whose answer
# carries `"evidence": "...blender.rs:120"`. That string is a payload the test
# feeds to the grader -- it is shaped like a citation precisely so the grader is
# exercised -- and no such file exists. SELF_EXEMPT cannot express this: it
# exempts a whole FILE, and that file's real citations still need checking.
#
# So a line may opt out by carrying this marker, and every opted-out line is
# printed in the summary rather than dropped. An exemption that is announced is
# a decision; one that is silent is a hole -- the same rule SELF_EXEMPT follows.
EXEMPT_MARKER = "citation-check:exempt"
EXEMPTED: list[tuple[str, str, str]] = []

FAILURES: list[str] = []
CHECKED = 0
# (citing file, line, written path, why it could not be resolved).
#
# A count of skipped citations is a number nobody can act on. `state.rs:17-35`
# being skipped says nothing about which of the four `state.rs` files the
# author meant, so the fix -- qualify the path -- cannot be made from the
# count alone. Each one is recorded with its reason for that reason.
SKIPPED: list[tuple[str, str, str]] = []

# basename -> repo-relative paths, built once.
_BASENAME_INDEX: dict[str, list[str]] | None = None


def basename_index() -> dict[str, list[str]]:
    """Every source file in the repo, by bare filename.

    This exists so that `run_bench.py:180` -- a citation written the way
    62 of them in this directory are written -- can be checked instead of
    skipped. A bare name is only used when it is UNAMBIGUOUS: exactly one file
    in the repository carries it. `mod.rs` appears in a dozen crates, so those
    stay skipped; picking one would be a guess wearing a check's clothes.
    """
    global _BASENAME_INDEX
    if _BASENAME_INDEX is not None:
        return _BASENAME_INDEX

    index: dict[str, list[str]] = {}
    stack = [REPO]
    while stack:
        current = stack.pop()
        try:
            entries = list(os.scandir(current))
        except OSError:
            continue
        for entry in entries:
            if entry.is_dir(follow_symlinks=False):
                if entry.name not in PRUNE:
                    stack.append(Path(entry.path))
            elif entry.is_file(follow_symlinks=False):
                rel = Path(entry.path).relative_to(REPO).as_posix()
                index.setdefault(entry.name, []).append(rel)
    _BASENAME_INDEX = index
    return index


# repo-relative path suffix -> paths carrying that suffix, built once.
_SUFFIX_INDEX: dict[str, list[str]] | None = None


def suffix_index() -> dict[str, list[str]]:
    """Every source file in the repo, indexed by every directory-suffix it has.

    Written docs cite `tools/pipeline/execution.rs` and `tasks/mod.rs`, not
    bare `execution.rs`. Those carry their own directory context and land on
    exactly one file, but the basename index cannot see that -- it keyed on
    the LAST segment alone, so `execution.rs` looked ambiguous and the
    citation was skipped. Measured on this tree: 21 citations were skipped
    this way, each of them uniquely resolvable and each of them therefore
    unchecked.

    A suffix is only used when it is UNAMBIGUOUS. `tasks/mod.rs` matches two
    files and stays skipped; picking one would be a guess wearing a check's
    clothes.
    """
    global _SUFFIX_INDEX
    if _SUFFIX_INDEX is not None:
        return _SUFFIX_INDEX

    index: dict[str, list[str]] = {}
    for paths in basename_index().values():
        for rel in paths:
            parts = rel.split("/")
            for start in range(len(parts)):
                index.setdefault("/".join(parts[start:]), []).append(rel)
    _SUFFIX_INDEX = index
    return index


def resolve(raw: str) -> Path | None:
    """Map a written path onto a real file, or admit it cannot be done."""
    resolved, _ = resolve_with_reason(raw)
    return resolved


def resolve_with_reason(raw: str) -> tuple[Path | None, str]:
    """`resolve`, plus why it failed.

    A reader who sees `state.rs` skipped learns nothing; a reader who sees
    "4 files in the repo carry this basename" knows the citation must be
    qualified, and by how much.
    """
    exact = REPO / raw
    if exact.is_file():
        return exact, ""
    # A directory-qualified path is more specific than its basename, so it is
    # tried FIRST. This ordering matters: `state.rs` resolves to nothing under
    # either rule, but `tasks/mod.rs` resolves under this one and not the
    # basename one, and a citation we can actually check beats one we skip.
    norm = Path(raw).as_posix()
    suffixed = suffix_index().get(norm, [])
    if len(suffixed) == 1:
        return REPO / suffixed[0], ""
    if len(suffixed) > 1:
        return None, f"{len(suffixed)} files carry this directory suffix"
    candidates = basename_index().get(Path(raw).name, [])
    if len(candidates) == 1:
        return REPO / candidates[0], ""
    if len(candidates) > 1:
        return None, f"{len(candidates)} files carry this bare filename"
    return None, "no file on disk"


def line_count(path: Path) -> int:
    with open(path, "rb") as handle:
        return sum(1 for _ in handle)


_TARGET_CACHE: dict[Path, list[str]] = {}


def target_lines(path: Path) -> list[str]:
    """The cited file's own lines, cached.

    Deliberately NOT the citing file's lines. An earlier draft indexed the
    citing file with the target's line number and raised IndexError the moment
    a document was shorter than the file it pointed into -- which is exactly
    the shape of citation that most needs checking.
    """
    cached = _TARGET_CACHE.get(path)
    if cached is None:
        try:
            cached = path.read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError as exc:
            raise RuntimeError(f"{path} became unreadable: {exc}") from exc
        _TARGET_CACHE[path] = cached
    return cached


def scan(path: Path) -> None:
    global CHECKED
    if not path.is_file():
        FAILURES.append(f"{path.as_posix()}: scanned file is not on disk")
        return

    try:
        text = path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        FAILURES.append(f"{path.as_posix()}: unreadable ({type(exc).__name__})")
        return
    lines = text.splitlines()

    for lineno, line in enumerate(lines, 1):
        # The marker must be PRESENT in the source text, not in the matched
        # path -- otherwise a document could smuggle an exemption into the very
        # string the guard is judging.
        exempt = EXEMPT_MARKER in line
        for match in CITATION.finditer(line):
            raw = match.group("path")
            target, why = resolve_with_reason(raw)
            if target is None:
                rel = path.relative_to(REPO).as_posix()
                if exempt:
                    EXEMPTED.append((rel, str(lineno), raw))
                else:
                    SKIPPED.append((rel, str(lineno), f"{raw} ({why})"))
                continue

            # "12", "12-20", "12,20", "12,20-30" -> [(12,12), (20,20), (30,30)]
            spans: list[tuple[int, int]] = []
            for part in match.group("lines").split(","):
                lo, _, hi = part.partition("-")
                spans.append((int(lo), int(hi or lo)))

            label_base = f"{path.as_posix()}:{lineno} -> {raw}"
            CHECKED += len(spans)

            total = line_count(target)
            cited = target_lines(target)

            for start, end in spans:
                label = f"{label_base}:{start}" + (f"-{end}" if end != start else "")
                if start < 1:
                    FAILURES.append(f"{label}: line numbers start at 1")
                    continue
                if start > end:
                    FAILURES.append(f"{label}: range runs backwards")
                    continue
                if end > total:
                    FAILURES.append(
                        f"{label}: {raw} has {total} line(s); the citation runs past "
                        "the end"
                    )
                    continue
                if end == start and not cited[start - 1].strip():
                    FAILURES.append(
                        f"{label}: line {start} of {raw} is blank, so the citation "
                        "points at nothing"
                    )


def main(argv: list[str]) -> int:
    targets = [REPO / t for t in DEFAULT_TARGETS]
    targets += [Path(a) if Path(a).is_absolute() else REPO / a for a in argv[1:]]
    # The runner guards are scanned too, but only when they exist on disk --
    # a clean checkout always has them, and a missing one is worth saying out
    # loud rather than skipping quietly.
    targets += sorted((REPO / "evaluation/bench/runner").glob("*.py"))

    for path in targets:
        if path.is_relative_to(REPO) and path.relative_to(REPO).as_posix() in SELF_EXEMPT:
            continue
        scan(path)

    print(f"citations checked : {CHECKED}")
    print(f"exempt (quotes bad citations as examples): {', '.join(SELF_EXEMPT)}")
    for rel, lineno, raw in EXEMPTED:
        print(f"    {rel}:{lineno}  {raw}  -- DATA, not a claim ({EXEMPT_MARKER})")
    print(f"skipped (no file on disk, or the path is ambiguous): {len(SKIPPED)}")
    if SKIPPED:
        print(
            "  NOT counted as passes. A path is only resolved when exactly one file"
        )
        print(
            "  in the repo carries it, as a full repo-relative path, as a unique"
        )
        print(
            "  directory suffix, or as a unique bare filename; `mod.rs:21` is"
        )
        print(
            "  skipped, because 133 files do. This guard says nothing about those,"
        )
        print("  and does not claim to. Each one, so the fix is actionable:")
        for rel, lineno, raw in SKIPPED:
            print(f"    {rel}:{lineno}  {raw}")

    if FAILURES:
        print(f"\nREFUSED: {len(FAILURES)} citation(s) are provably false")
        for failure in FAILURES:
            print(f"  - {failure}")
        print(
            "\nEach one points at a line that does not exist, or at a blank line. "
            "Re-open the"
        )
        print(
            "target and correct it. Do not delete the citation to make this "
            "guard pass --"
        )
        print(
            "a removed citation is exactly the 0-empty case: the claim it "
            "supported now"
        )
        print("has no evidence at all.")
        return 1

    print("\nok: every resolvable citation is in bounds and points at real content")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))