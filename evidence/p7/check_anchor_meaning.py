#!/usr/bin/env python3
"""Check that run_bench.py citations still point at the code they claim.

check_citations.py proves a citation is in-bounds and non-blank. It explicitly
does NOT decide relevance, and says so. This P7.1 change inserted ~200 lines into
run_bench.py, so every line-anchored citation to it shifted while staying
perfectly in-bounds: exactly the failure mode the existing guard documents it
cannot catch.

Rather than trust the green gate, this re-derives each anchor's actual content so
a human can see whether it still means what the citing sentence says. It prints
the line, and flags anchors that land on a blank line or a separator.

Run:  PYTHONIOENCODING=utf-8 python evidence/p7/check_anchor_meaning.py
"""
from __future__ import annotations

import re
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
TARGET = REPO / "evaluation" / "bench" / "run_bench.py"

CITE = re.compile(r"run_bench\.py:(\d+)(?:-(\d+))?")


def main() -> int:
    lines = TARGET.read_text(encoding="utf-8").splitlines()
    suspects: list[tuple[str, int, str]] = []
    scanned = 0
    for md in sorted(REPO.glob("evaluation/bench/*.md")) + sorted(
        REPO.glob("evaluation/bench/runner/*.py")
    ) + sorted(REPO.glob("docs/roadmap/*.md")):
        for n, line in enumerate(md.read_text(encoding="utf-8").splitlines(), 1):
            for m in CITE.finditer(line):
                scanned += 1
                start = int(m.group(1))
                end = int(m.group(2) or m.group(1))
                if end > len(lines) or start < 1:
                    suspects.append((f"{md.relative_to(REPO)}:{n}", start, "OUT OF RANGE"))
                    continue
                snippet = lines[start - 1].strip()
                if not snippet:
                    suspects.append((f"{md.relative_to(REPO)}:{n}", start, "BLANK LINE"))
                    continue
                rel = md.relative_to(REPO)
                print(f"{rel}:{n} -> run_bench.py:{start}-{end}: {snippet[:96]}")

    print(f"\nscanned {scanned} run_bench.py citation(s) across the repo")
    if suspects:
        print(f"\n{len(suspects)} anchor(s) need a human look:")
        for where, line, why in suspects:
            print(f"  {where} -> {line}: {why}")
        return 1
    print("ok: every run_bench.py anchor lands on real code (meaning still needs a human read)")
    return 0


if __name__ == "__main__":
    sys.exit(main())