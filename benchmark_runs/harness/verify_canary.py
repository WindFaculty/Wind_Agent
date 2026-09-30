"""P37 Harbor canary verifier: requested == scheduled == started == finished.

Harbor silently drops requested task names that do not match the dataset
(observed in P36: a typo produced "10 requested / 9 scheduled" and the run was
still marked successful). This verifier turns that failure mode into a hard,
machine-readable verdict.

G7.1 extends the same rule to trials that die: a trial that ended with an
exception was started but never finished, so it no longer counts towards
`finished`. See `result_counts` for why the arithmetic is a subtraction.

Usage:
    python verify_canary.py <job_dir> [--json report.json] [--md report.md]

`<job_dir>` is one harbor job directory containing `config.json`, `lock.json`
and `result.json`.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

VERDICT_PASS = "PASS"
VERDICT_FAIL = "FAIL"


def _load(path: Path) -> dict:
    return json.loads(path.read_text(encoding="utf-8"))


def requested_task_names(config: dict) -> list[str]:
    names: list[str] = []
    for dataset in config.get("datasets", []):
        names.extend(dataset.get("task_names", []))
    return names


def scheduled_task_names(lock: dict) -> list[str]:
    return [trial.get("task", {}).get("name", "") for trial in lock.get("trials", [])]


def errored_trial_names(result: dict) -> list[str]:
    """`<trial name> (<ExceptionType>)` for every trial harbor recorded a failure for.

    Harbor keeps this in `stats.evals.<agent/model/dataset>.exception_stats`;
    there is no top-level list, so the buckets are merged here.
    """
    names: list[str] = []
    evals = result.get("stats", {}).get("evals", {})
    if not isinstance(evals, dict):
        return names
    for bucket in evals.values():
        if not isinstance(bucket, dict):
            continue
        exception_stats = bucket.get("exception_stats", {})
        if not isinstance(exception_stats, dict):
            continue
        for exception_type, trials in exception_stats.items():
            if not isinstance(trials, list):
                continue
            names.extend(
                f"{name} ({exception_type})"
                for name in trials
                if isinstance(name, str)
            )
    return sorted(names)


def result_counts(result: dict) -> dict:
    stats = result.get("stats", {})
    started = int(result.get("n_total_trials", 0))
    pending = int(stats.get("n_pending_trials", 0))
    running = int(stats.get("n_running_trials", 0))
    cancelled = int(stats.get("n_cancelled_trials", 0))
    errored = int(stats.get("n_errored_trials", 0))
    # G7.1: harbor's `JobResult.increment` (harbor/models/job/result.py:130,157)
    # counts EVERY trial into `n_completed_trials` and then, for that same
    # trial, into `n_errored_trials` when it carries an exception -- so the two
    # are nested, not disjoint, and `errored <= completed` always holds. That is
    # also where cancelled trials live (`CancelledError` is an exception type),
    # so subtracting `errored` already excludes them.
    #
    # `finished` must therefore be `completed - errored`. Using `completed`
    # alone is what let a canary go green on a job whose overfull-hbox trial
    # died with AgentTimeoutError: 10 requested / 10 scheduled / 10 started /
    # 10 "finished" with `n_errored_trials = 1` in the same file.
    completed = int(stats.get("n_completed_trials", 0))
    finished = max(completed - errored, 0)
    return {
        "requested": 0,
        "scheduled": 0,
        "started": started,
        "finished": finished,
        "errored": errored,
        "pending": pending,
        "running": running,
        "cancelled": cancelled,
    }


def verify(job_dir: Path) -> dict:
    report: dict = {
        "job_dir": str(job_dir),
        "verdict": VERDICT_FAIL,
        "counts": {},
        "missing": [],
        "duplicates": [],
        "unexpected": [],
        "errored_trials": [],
        "findings": [],
    }
    try:
        config = _load(job_dir / "config.json")
        lock = _load(job_dir / "lock.json")
        result = _load(job_dir / "result.json")
    except (OSError, ValueError) as exc:
        report["findings"].append(f"cannot read harbor evidence: {exc}")
        return report

    requested = requested_task_names(config)
    scheduled = scheduled_task_names(lock)
    counts = result_counts(result)
    counts["requested"] = len(requested)
    counts["scheduled"] = len(scheduled)
    report["counts"] = counts

    duplicates = sorted({name for name in requested if requested.count(name) > 1})
    report["duplicates"] = duplicates
    missing = [name for name in requested if name not in scheduled]
    unexpected = [name for name in scheduled if name not in requested]
    report["missing"] = missing
    report["unexpected"] = unexpected

    # G7.1: name the dead trials. A bare count is not actionable -- the trial
    # directory has to be found by hand, and this is the only place harbor
    # records WHICH trial died and with what exception.
    dead = errored_trial_names(result)
    report["errored_trials"] = dead
    if dead:
        report["findings"].append(
            f"{len(dead)} trial(s) ended with an exception and are NOT finished: "
            + ", ".join(dead)
        )

    if duplicates:
        report["findings"].append(f"duplicate requested task names: {duplicates}")
    if missing:
        report["findings"].append(
            "requested task names were silently dropped by harbor: " + ", ".join(missing)
        )
    if unexpected:
        report["findings"].append(f"harbor scheduled unrequested tasks: {unexpected}")
    if counts["requested"] != counts["scheduled"]:
        report["findings"].append(
            f"requested {counts['requested']} != scheduled {counts['scheduled']}"
        )
    if counts["scheduled"] != counts["started"]:
        report["findings"].append(
            f"scheduled {counts['scheduled']} != started {counts['started']}"
        )
    if counts["started"] != counts["finished"]:
        report["findings"].append(
            f"started {counts['started']} != finished {counts['finished']} "
            f"(pending={counts['pending']}, running={counts['running']}, "
            f"cancelled={counts['cancelled']})"
        )

    if not report["findings"] and counts["requested"] > 0:
        report["verdict"] = VERDICT_PASS
    return report


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("job_dir", type=Path)
    parser.add_argument("--json", dest="json_out", type=Path, default=None)
    parser.add_argument("--md", dest="md_out", type=Path, default=None)
    args = parser.parse_args()

    report = verify(args.job_dir)
    print(json.dumps(report, indent=2))
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(report, indent=2), encoding="utf-8")
    if args.md_out:
        counts = report["counts"]
        lines = [
            "# P37 Harbor canary schedule report",
            "",
            f"- job: `{report['job_dir']}`",
            f"- verdict: **{report['verdict']}**",
            f"- requested={counts.get('requested', '?')} "
            f"scheduled={counts.get('scheduled', '?')} "
            f"started={counts.get('started', '?')} "
            f"finished={counts.get('finished', '?')} "
            f"errored={counts.get('errored', '?')}",
            "",
            "## Findings",
            "",
        ]
        lines.extend(f"- {finding}" for finding in report["findings"] or ["none"])
        args.md_out.parent.mkdir(parents=True, exist_ok=True)
        args.md_out.write_text("\n".join(lines) + "\n", encoding="utf-8")

    return 0 if report["verdict"] == VERDICT_PASS else 1


if __name__ == "__main__":
    sys.exit(main())
