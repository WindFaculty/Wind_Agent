"""Summarize Cargo's completed test binary results from a saved log."""

import json
import pathlib
import re
import sys

source = pathlib.Path(sys.argv[1])
destination = pathlib.Path(sys.argv[2])
content = source.read_text(encoding="utf-8", errors="replace")
pattern = re.compile(
    r"test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; "
    r"(\d+) ignored; (\d+) measured; (\d+) filtered out"
)
rows = [
    {
        "status": match.group(1),
        "passed": int(match.group(2)),
        "failed": int(match.group(3)),
        "ignored": int(match.group(4)),
    }
    for match in pattern.finditer(content)
]
summary = {
    "completed_test_binaries": len(rows),
    "passed": sum(row["passed"] for row in rows),
    "failed": sum(row["failed"] for row in rows),
    "ignored": sum(row["ignored"] for row in rows),
    "failed_suites": re.findall(r"error: test failed, to rerun pass `([^`]+)`", content),
    "cargo_tail": content.splitlines()[-18:],
    "note": "The wrapper was interrupted after Cargo wrote its final failure list because a descendant retained its output handle. Cargo's final status is failure.",
}
destination.write_text(json.dumps(summary, indent=2), encoding="utf-8")
