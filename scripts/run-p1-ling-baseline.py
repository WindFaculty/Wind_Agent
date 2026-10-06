"""Launch the authorized Ling baseline without putting credentials in argv or files."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--dry-run", action="store_true")
parser.add_argument("--workers", type=int, choices=range(1, 9), default=1)
parser.add_argument("--instrument", choices=("runtime", "coding"), default="runtime")
args = parser.parse_args()
env = dict(os.environ, PYTHONIOENCODING="utf-8", PYTHONUNBUFFERED="1")
if not args.dry_run and not env.get("OPENROUTER_API_KEY"):
    # Reuse the already-authorized OpenRouter credential only in child environment.
    settings = json.loads((Path.home() / ".claude/settings.json").read_text(encoding="utf-8-sig"))
    configured = settings.get("env", {})
    if not str(configured.get("ANTHROPIC_BASE_URL", "")).startswith("https://openrouter.ai/"):
        raise SystemExit("Refusing credential fallback: settings do not name OpenRouter")
    token = configured.get("ANTHROPIC_AUTH_TOKEN")
    if not token:
        raise SystemExit("OpenRouter credential unavailable; no model call made")
    env["OPENROUTER_API_KEY"] = token
interpreter = ROOT / ".venv/Scripts/python.exe"
if not interpreter.is_file():
    raise SystemExit("Pinned repository Python is unavailable; no model call made")
command = [str(interpreter), "scripts/cargo-lock.py", str(interpreter), "-X", "utf8",
           "evaluation/bench/run_p15_baseline.py", "--instrument", args.instrument,
           "--provider", "openrouter", "--model", "openrouter/inclusionai/ling-3.1-flash",
           "--provider-config", "config/providers.openrouter-ling.toml",
           "--credential-env", "OPENROUTER_API_KEY", "--workers", str(args.workers), "--repeats", "3",
           "--arm-prefix", "p1-ling-coding-repair" if args.instrument == "coding" else "p1-ling-source-qa-read-only"]
if args.dry_run:
    command.append("--dry-run")
raise SystemExit(subprocess.call(command, cwd=ROOT, env=env))
