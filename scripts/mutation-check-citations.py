#!/usr/bin/env python3
"""Prove the citation guard can still fail, and that its two fixes are load-bearing.

WHY THIS FILE EXISTS
--------------------
`evaluation/bench/runner/check_citations.py` gained two behaviours after
`git grep` showed that a quarter of the document's citations were being
skipped rather than checked:

  1. a directory-qualified citation (`tools/pipeline/execution.rs`) resolves
     against every path SUFFIX, not only against the last path segment
  2. every skipped citation is printed with the reason it could not be
     resolved, not merely counted

Both are easy to write, easy to believe, and easy to leave in as decoration.
A guard that cannot fail is not a guard. So each is broken here on purpose
and the guard is required to notice.

WHAT IT DOES NOT DO
-------------------
It does not check that the citations are SEMANTICALLY right. A range can be
in bounds and still describe the wrong code; that class needs a reader, and
`check_citations.py` says so in its own docstring. This proves only that the
guard's own new paths are exercised.

MUTATIONS, one at a time, each restored byte-exactly from the bytes read
before the run. Each asserts a RELATION between two runs, never a literal
count, because the counts move every time the documents legitimately change:

  A  unmutated                    expect EXIT=0 and a printed count
  B  a SUFFIX-resolved citation  expect EXIT=1, naming the resolved file and
     pointed past EOF                    its real line count
  C  suffix resolution disabled   expect the checked count to strictly DROP,
     inside the guard                     proving the new checks came from
                                         that code path and not from luck
  D  the skip listing removed      expect zero detail lines, proving the
                                         listing is what makes the count
                                         actionable
  E  restored                      expect byte-identical to run A

Nothing here is allowed to leave a byte changed: both files are put back
from the bytes read before the run, and that equality is asserted at the end
rather than assumed.

Run: python scripts/mutation-check-citations.py
Exit 0 when every mutation behaved as described, 1 otherwise.
"""

from __future__ import annotations

import pathlib
import re
import subprocess
import sys
from typing import Iterable

REPO = pathlib.Path(__file__).resolve().parents[1]
GATE = REPO / "evaluation" / "bench" / "runner" / "check_citations.py"
# The citation edited for mutation B. Its path is a directory SUFFIX, not a
# repo-relative path, so it is only checked because of the suffix rule --
# which is exactly why it is the one worth breaking.
DOC = REPO / "docs" / "roadmap" / "WIND_AGENT_V2.md"
TASK_MOD = REPO / "evaluation" / "wind-evaluation" / "src" / "tasks" / "mod.rs"
DOC_NEEDLE = b"`wind-evaluation/src/tasks/mod.rs:20-50,139-181`"
# Both the out-of-range line and the length the guard should quote are DERIVED.
# Writing `139-9999` as a literal only stays past EOF until the file grows past
# 9998 lines, and writing the expected message as a literal is the same mistake
# one level down: it asserts a number about a file this script does not own.
REAL_LINE_COUNT = len(TASK_MOD.read_text(encoding="utf-8").splitlines())
DOC_MUTATED = DOC_NEEDLE.replace(b"139-181", f"139-{REAL_LINE_COUNT + 7000}".encode())
# The `if len(suffixed) == 1:` arm of resolve_with_reason.
SUFFIX_ARM = b"    if len(suffixed) == 1:"
SUFFIX_OFF = b"    if False and len(suffixed) == 1:"
LISTING_LINE = b'            print(f"    {rel}:{lineno}  {raw}")'
LISTING_OFF = b"            pass  # listing removed"

# NO absolute counts here, and that is the point.
#
# The first version of this file asserted "205 checked / 33 skipped". Both
# numbers were correct the day it was written and both were wrong a few
# minutes later, the moment thirteen roadmap citations were qualified and
# legitimately moved to 225 / 20. A mutation check whose expected values are
# literals does not fail when the guard breaks -- it fails whenever the
# documents move, which is the opposite of rare in a repo whose whole job is
# editing documents. It reported three mutations "misbehaving" when the guard
# had not misbehaved at all.
#
# So each mutation asserts a RELATION between two runs, which holds no matter
# how many citations the documents currently carry:
#   A  the guard passes and prints a count
#   B  breaking a suffix-resolved citation turns it red, naming the file
#   C  removing the suffix rule strictly REDUCES the count -- the new checks
#      came from that code path and not from luck
#   D  removing the listing removes the detail lines the count stands in for
#   E  everything is restored, byte-exactly, to exactly what A saw


class MutationFailed(RuntimeError):
    """A mutation did not behave the way this file says it will."""


def run_gate() -> tuple[int, str, int, str]:
    """(exit code, checked, skipped, combined output) from a real gate run."""
    proc = subprocess.run(
        [sys.executable, str(GATE)],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        cwd=REPO,
    )
    output = proc.stdout + proc.stderr
    checked = re.search(r"citations checked\s*:\s*(\d+)", output)
    skipped = re.search(r"skipped .*?:\s*(\d+)", output)
    if checked is None or skipped is None:
        raise MutationFailed(
            "the gate did not report a checked/skipped count, so nothing below "
            f"can be trusted. Its output was:\n{output}"
        )
    return proc.returncode, checked.group(1), int(skipped.group(1)), output


def swap(path: pathlib.Path, needle: bytes, replacement: bytes) -> None:
    """Replace, refusing to continue if the needle is not exactly one match."""
    count = path.read_bytes().count(needle)
    if count != 1:
        raise MutationFailed(
            f"{path.name}: expected exactly one occurrence of {needle!r}, found {count}. "
            "The mutation would be ambiguous, so it is refused rather than guessed."
        )
    path.write_bytes(path.read_bytes().replace(needle, replacement))


def report(label: str, expectation: str, ok: bool, detail: str) -> bool:
    mark = "ok  " if ok else "FAIL"
    print(f"[{mark}] {label:38} {detail}   -- {expectation}")
    return ok


def expect(label: str, expectation: str, actual: str, ok: bool) -> bool:
    return report(label, expectation, ok, actual)


def main() -> int:
    if not GATE.is_file():
        print(f"FAILED: {GATE} is not on disk")
        return 1
    gate_before, doc_before = GATE.read_bytes(), DOC.read_bytes()
    passed: list[bool] = []
    try:
        code_a, checked_a, skipped_a, _ = run_gate()
        passed.append(expect(
            "A unmutated", "EXIT=0, and it prints a count",
            f"EXIT={code_a} {checked_a}/{skipped_a}",
            code_a == 0 and int(checked_a) > 0,
        ))

        # B -- break a citation that ONLY the suffix rule can resolve.
        swap(DOC, DOC_NEEDLE, DOC_MUTATED)
        code_b, _, _, output = run_gate()
        # The message must name the file AND its real length, or the gate went
        # red for some unrelated reason and this proves nothing.
        names_the_file = f"has {REAL_LINE_COUNT} line(s)" in output
        passed.append(expect(
            "B suffix citation past EOF", "EXIT=1, naming the file and its real length",
            f"EXIT={code_b}, reason named={names_the_file}",
            code_b == 1 and names_the_file,
        ))
        DOC.write_bytes(doc_before)

        # C -- switch the suffix rule off inside the guard.
        swap(GATE, SUFFIX_ARM, SUFFIX_OFF)
        code_c, checked_c, skipped_c, _ = run_gate()
        dropped = int(checked_a) - int(checked_c)
        passed.append(expect(
            "C suffix rule disabled", f"checked count strictly drops (was {checked_a})",
            f"{checked_c}/{skipped_c}, dropped by {dropped}",
            dropped > 0,
        ))
        GATE.write_bytes(gate_before)

        # D -- remove the listing, and show the count is then unactionable.
        swap(GATE, LISTING_LINE, LISTING_OFF)
        _, _, _, output = run_gate()
        detail_lines = [l for l in output.splitlines() if l.startswith("    ") and ": (" in l]
        passed.append(expect(
            "D skip listing removed", "0 detail lines; the count alone is not actionable",
            f"{len(detail_lines)} detail lines",
            len(detail_lines) == 0,
        ))
        GATE.write_bytes(gate_before)
    finally:
        GATE.write_bytes(gate_before)
        DOC.write_bytes(doc_before)

    code_e, checked_e, skipped_e, _ = run_gate()
    passed.append(expect(
        "E restored", "byte-identical to run A",
        f"EXIT={code_e} {checked_e}/{skipped_e} vs A {checked_a}/{skipped_a}",
        (code_e, checked_e, skipped_e) == (code_a, checked_a, skipped_a),
    ))

    if GATE.read_bytes() != gate_before or DOC.read_bytes() != doc_before:
        print("\nFAILED: a file was not restored byte-exactly. Do not trust the run above.")
        return 1
    if not all(passed):
        print(f"\nFAILED: {passed.count(False)} mutation(s) did not behave as documented")
        return 1
    print("\nok: all 5 mutations behaved as documented, and both files are byte-identical")
    return 0


if __name__ == "__main__":
    sys.exit(main())
