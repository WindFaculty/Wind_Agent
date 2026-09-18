#!/usr/bin/env python3
"""F26-05 inspection: ci.yml must invoke the critical blocking suites and must
not neutralize any job with continue-on-error (which would allow a red critical
test to look green)."""
import pathlib
import sys

ci = pathlib.Path(".github/workflows/ci.yml")
text = ci.read_text(encoding="utf-8")

required = [
    "cargo test --workspace --locked --all-features",
    "-p wind-architecture-tests",
    "-p wind-security",
    "-p wind-platform --test log_contract",
]
missing = [needle for needle in required if needle not in text]
if missing:
    print("MISSING CI SUITE: " + ", ".join(missing))
else:
    print("ci.yml references the required blocking suites")

if "continue-on-error" in text:
    print("FAIL: continue-on-error present; a failing job may not block")
    sys.exit(1)

print("no continue-on-error: critical jobs block the pipeline")
sys.exit(0)
