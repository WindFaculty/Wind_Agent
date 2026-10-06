"""Exercise one requested model task through Wind; this is not a repeat baseline."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tomllib

ROOT = Path(__file__).resolve().parent.parent
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--instrument", choices=("runtime", "coding"), default="runtime")
parser.add_argument("--domain", default="router")
args = parser.parse_args()
folder = ROOT / ("evaluation/tasks-coding" if args.instrument == "coding" else
                 "evaluation/bench/tasks-source-qa")
task_dir = (folder / args.domain).resolve()
if not task_dir.is_relative_to(folder.resolve()) or task_dir.is_symlink():
    raise SystemExit("Domain escapes fixture root")
task = tomllib.loads((task_dir / "task.toml").read_text(encoding="utf-8"))
if not os.environ.get("KIRAAI_API_KEY"):
    raise SystemExit("KIRAAI_API_KEY unavailable")
env = dict(os.environ, PYTHONIOENCODING="utf-8", PYTHONUNBUFFERED="1",
           WIND_BENCH_PROVIDER_CONFIG=str(ROOT / "config/providers.kira-mimo.toml"),
           WIND_BENCH_POLICY_CONFIG=str(ROOT / "config/policy.bench.toml"))
if args.instrument == "coding":
    env.pop("WIND_BENCH_SOURCE_QA", None)
    env["WIND_BENCH_CODING_TASKS_DIR"] = str(folder.resolve())
else:
    env.pop("WIND_BENCH_CODING_TASKS_DIR", None)
    env["WIND_BENCH_SOURCE_QA"] = "1"
payload = {"task_id": task["task_id"], "domain": args.domain,
           "prompt": task["prompt"], "model": "kira/mimo-v2.6-flash-sale", "provider": "kira"}
runner = "coding_runtime_runner.py" if args.instrument == "coding" else "runtime_runner.py"
process = subprocess.run([str(ROOT / ".venv/Scripts/python.exe"), "-X", "utf8",
    str(ROOT / "evaluation/bench/runner" / runner)], input=json.dumps(payload),
    text=True, encoding="utf-8", env=env, cwd=ROOT)
raise SystemExit(process.returncode)
