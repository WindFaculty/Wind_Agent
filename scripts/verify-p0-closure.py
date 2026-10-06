"""Verify reproducible P0 closure under the recorded user CI waiver."""
import datetime as dt
import hashlib
import json
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent
paths = [ROOT / "docs/roadmap" / name for name in
         ("CURRENT_STATE.md", "BASELINE.json", "FAILURE_TAXONOMY.md")]


def hashes():
    return {p.relative_to(ROOT).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest() for p in paths}


commands = [[sys.executable, "-X", "utf8", "scripts/capture-v2-ground-truth.py"],
            [sys.executable, "-X", "utf8", "scripts/reconcile-p0-ground-truth.py"],
            [sys.executable, "-X", "utf8", "scripts/render-v2-roadmap.py"],
            [sys.executable, "-X", "utf8", "scripts/render-v2-roadmap.py", "--check", "--verify"]]
before = hashes()
checks = []
for command in commands:
    process = subprocess.run(command, cwd=ROOT, capture_output=True, encoding="utf-8")
    checks.append({"command": command, "exit_code": process.returncode,
                   "output": process.stdout + process.stderr})
    if process.returncode:
        raise SystemExit(process.stdout + process.stderr)
after = hashes()
baseline = json.loads(paths[1].read_text(encoding="utf-8"))
assert before == after, "Canonical P0 regeneration changed the reconciled outputs"
assert baseline["current_p0"]["measurement_status"] == "CLOSED_WITH_USER_CI_WAIVER"
assert baseline["current_p0"]["sandbox_hosted_ci"] == "WAIVED_BY_USER"
current = json.loads((ROOT / "evidence/v2_execution/ground-truth.json").read_text(encoding="utf-8"))
tested = json.loads((ROOT / "evidence/v2_execution/p0/tested-ground-truth.json").read_text(encoding="utf-8"))
assert current["head_sha"] == tested["head_sha"]
assert current["source_files"] == tested["source_files"]
assert current["persistence"] == tested["persistence"]
record = {"status": "VERIFIED_LOCAL_CLOSURE_WITH_USER_WAIVER",
          "checked_at": dt.datetime.now(dt.timezone.utc).isoformat(),
          "canonical_hashes": after, "regeneration_idempotent": True,
          "checks": checks, "hosted_ci": "WAIVED_BY_USER", "hosted_ci_pass_claimed": False}
record["current_rust_and_migrations_match_tested_snapshot"] = True
(ROOT / "evidence/v2_execution/p0/closure-integrity.json").write_text(
    json.dumps(record, indent=2) + "\n", encoding="utf-8")
print(record["status"])
