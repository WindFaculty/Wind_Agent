"""Extract task outcomes and bounded runtime error evidence, excluding credentials."""
import argparse
from collections import Counter
import json
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("path", type=Path)
parser.add_argument("--summary", action="store_true")
args = parser.parse_args()
payload = json.loads(args.path.read_text(encoding="utf-8"))
suite = payload.get("agent", {})
print(json.dumps({key: suite.get(key) for key in
                  ("status", "score", "coverage", "tasks_loaded", "provider_calls_made", "notes")}, indent=2))
if args.summary:
    tasks = suite.get("per_task", [])
    print(json.dumps({"outcomes": dict(Counter(t.get("outcome") for t in tasks)),
                      "physical_error_kinds": dict(Counter(a.get("error_kind") for t in tasks
                          for a in (t.get("diagnostics") or {}).get("model_attempts", []) or []
                          if a.get("outcome") == "failure")),
                      "error_examples": [{"task_id": t.get("task_id"), "stderr_tail": t.get("stderr_tail")}
                                         for t in tasks if t.get("outcome") == "ERROR"][:2]},
                     ensure_ascii=False, indent=2))
    raise SystemExit(0)
for task in suite.get("per_task", []):
    diagnostics = task.get("diagnostics") or {}
    print(json.dumps({"task_id": task.get("task_id"), "outcome": task.get("outcome"),
                      "reason": task.get("reason"), "error": task.get("error"),
                      "stderr_tail": (task.get("stderr_tail") or "")[-1200:],
                      "diagnostics": {key: diagnostics.get(key) for key in
                                      ("outcome", "model_attempts", "stderr_tail", "runner_exit", "reason")}},
                     ensure_ascii=False))
