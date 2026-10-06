"""Run one live source-QA wiring smoke, without claiming runtime parity."""
import json
from pathlib import Path
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "evidence/v2_execution/opencode-source-qa-smoke.json"


def main():
    task = tomllib.loads((ROOT / "evaluation/tasks/kernel/task.toml").read_text(encoding="utf-8"))
    payload = {"domain": "kernel", "task_id": task["task_id"]}
    process = subprocess.run(
        [sys.executable, "evaluation/bench/runner/opencode_runner.py", "--execute", "--timeout", "540"],
        cwd=ROOT, input=json.dumps(payload), capture_output=True, text=True, encoding="utf-8", timeout=570,
    )
    try:
        record = json.loads(process.stdout)
    except ValueError:
        record = {"status": "INVALID_RUNNER_OUTPUT", "is_model_measurement": False}
    OUT.write_text(json.dumps({"scope": "one source-QA wiring smoke; no campaign/parity acceptance",
                               "exit_code": process.returncode, "record": record}, indent=2) + "\n",
                   encoding="utf-8")
    print(json.dumps({"artifact": str(OUT.relative_to(ROOT)), "exit_code": process.returncode,
                      "verdict": record.get("verdict"), "reason": record.get("reason")}, ensure_ascii=True))
    return process.returncode


if __name__ == "__main__":
    raise SystemExit(main())
