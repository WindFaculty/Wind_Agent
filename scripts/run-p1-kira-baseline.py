"""Run the requested KiraAI baseline; credentials stay in the child environment."""
import argparse
import os
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parent.parent
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--dry-run", action="store_true")
parser.add_argument("--workers", type=int, choices=range(1, 9), default=1)
parser.add_argument("--instrument", choices=("runtime", "coding"), default="coding")
args = parser.parse_args()
if not args.dry_run and not os.environ.get("KIRAAI_API_KEY"):
    raise SystemExit("KIRAAI_API_KEY unavailable; no request made")
interpreter = ROOT / ".venv/Scripts/python.exe"
if not interpreter.is_file():
    raise SystemExit("Pinned repository Python is unavailable")
command = [str(interpreter), "scripts/cargo-lock.py", str(interpreter), "-X", "utf8",
           "evaluation/bench/run_p15_baseline.py", "--instrument", args.instrument,
           "--provider", "kira", "--model", "kira/mimo-v2.6-flash-sale",
           "--provider-config", "config/providers.kira-mimo.toml",
           "--credential-env", "KIRAAI_API_KEY", "--workers", str(args.workers),
           "--repeats", "3", "--arm-prefix", "p1-kira-" + args.instrument]
if args.dry_run:
    command.append("--dry-run")
raise SystemExit(subprocess.call(command, cwd=ROOT,
    env=dict(os.environ, PYTHONIOENCODING="utf-8", PYTHONUNBUFFERED="1")))
