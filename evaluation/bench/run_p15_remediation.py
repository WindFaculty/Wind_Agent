#!/usr/bin/env python3
"""Recheck failed cases as exposed regressions, never as a new baseline."""
from __future__ import annotations

import argparse
import datetime as dt
import json
import os
from pathlib import Path
import subprocess
import sys

import run_p15_baseline as baseline


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--from-run", type=Path, required=True)
    parser.add_argument("--dry-run", action="store_true")
    parser.add_argument("--domains", nargs="+", help="Explicit exposed regressions to recheck")
    args = parser.parse_args()
    original = json.loads(args.from_run.read_text(encoding="utf-8"))
    red = [row for row in original["agent"]["per_task"] if row["outcome"] in ("FAIL", "ERROR")]
    manifest = json.loads(baseline.MANIFEST.read_text(encoding="utf-8"))
    domains = {row["task_id"]: row["domain"] for row in manifest["included"]}
    if args.domains:
        allowed = {domains.get(row['task_id']) for row in red}
        if set(args.domains) - allowed:
            parser.error("--domains must name FAIL/ERROR cases in the source run")
        red = [row for row in red if domains.get(row['task_id']) in args.domains]
    if not red or len(red) > 12 or any(row["task_id"] not in domains for row in red):
        parser.error("expected 1..12 exposed FAIL/ERROR cases in the pinned source-QA population")
    campaign = dt.datetime.now(dt.timezone.utc).strftime("%Y%m%dT%H%M%S%fZ")
    folder = baseline.REPORTS / "p15" / campaign
    folder.mkdir(parents=True, exist_ok=False)
    snapshot = baseline.experiment_snapshot("runtime")
    snapshot[Path(__file__).relative_to(baseline.REPO).as_posix()] = baseline.sha256_file(Path(__file__))
    problems = baseline.preflight("kira/mimo-v2.6-flash-sale", "kira",
                                  require_credential=not args.dry_run)
    _, oracle_problems = baseline.oracle_preflight(folder / "oracle.json")
    problems.extend(oracle_problems)
    current = baseline.experiment_snapshot("runtime")
    current[Path(__file__).relative_to(baseline.REPO).as_posix()] = baseline.sha256_file(Path(__file__))
    if current != snapshot:
        problems.append("experiment changed during preflight")
    identity = {
        "arm": "p15-remediation-read-only", "baseline_accepted": False,
        "score": None, "purpose": "exposed regression diagnostics; no holdout/parity claim",
        "source_run": str(args.from_run.resolve()), "source_run_sha256": baseline.sha256_file(args.from_run),
        "tasks": [{"task_id": row["task_id"], "domain": domains[row["task_id"]],
                   "previous_outcome": row["outcome"]} for row in red],
        "experiment_snapshot": snapshot, "preflight_problems": problems,
        "provider_calls_made": 0, "results": [],
    }
    path = folder / "remediation.json"
    def save():
        path.write_text(json.dumps(identity, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    save()
    print(f"[remediation] evidence -> {path}", flush=True)
    if problems:
        print("[remediation] REFUSED: " + "; ".join(problems), flush=True)
        return 1
    if args.dry_run:
        print(f"[remediation] READY: {len(red)} cases; no provider call made", flush=True)
        return 0
    env = dict(os.environ, WIND_BENCH_SOURCE_QA="1", PYTHONIOENCODING="utf-8",
               WIND_BENCH_PROVIDER_CONFIG=str(baseline.REPO / "config/providers.kira-mimo.toml"),
               WIND_BENCH_POLICY_CONFIG=str(baseline.BENCH_POLICY))
    for task in identity["tasks"]:
        current = baseline.experiment_snapshot("runtime")
        current[Path(__file__).relative_to(baseline.REPO).as_posix()] = baseline.sha256_file(Path(__file__))
        if current != snapshot:
            identity["preflight_problems"].append("experiment changed during diagnostics")
            save()
            return 1
        print(f"[remediation] checking {task['domain']} ...", flush=True)
        proc = subprocess.run(
            [sys.executable, "-X", "utf8", str(baseline.BENCH / "runner/runtime_runner.py")],
            input=json.dumps(task), cwd=baseline.REPO, env=env, capture_output=True,
            encoding="utf-8", timeout=600)
        (folder / f"{task['domain']}.stderr.log").write_text(proc.stderr, encoding="utf-8")
        (folder / f"{task['domain']}.stdout.json").write_text(proc.stdout, encoding="utf-8")
        row = {**task, "exit": proc.returncode, "outcome": "ERROR"}
        if proc.returncode == 0:
            verdict = json.loads(proc.stdout)
            row["verdict"] = verdict
            if verdict.get("is_model_measurement") is True and (verdict.get("metrics", {}).get("actual_model_request_count") or 0) > 0:
                row["outcome"] = "PASS" if verdict.get("passed") is True else "FAIL"
                identity["provider_calls_made"] += 1
        identity["results"].append(row)
        current = baseline.experiment_snapshot("runtime")
        current[Path(__file__).relative_to(baseline.REPO).as_posix()] = baseline.sha256_file(Path(__file__))
        if current != snapshot:
            identity["preflight_problems"].append("experiment changed during diagnostics")
            save()
            return 1
        save()
        print(f"[remediation] {task['domain']}: {row['outcome']}", flush=True)
    identity["regressions_passed"] = sum(row["outcome"] == "PASS" for row in identity["results"])
    identity["regressions_total"] = len(red)
    save()
    return 0 if identity["regressions_passed"] == len(red) else 1


if __name__ == "__main__":
    raise SystemExit(main())
