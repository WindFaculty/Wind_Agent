"""Tests for the P37 Harbor canary verifier (exact requested/scheduled counts).

Run offline: `uv run --locked pytest benchmark_runs/harness/test_verify_canary.py -q`
"""

from __future__ import annotations

import json
import sys
from pathlib import Path

HARNESS = Path(__file__).resolve().parent
sys.path.insert(0, str(HARNESS))

from verify_canary import VERDICT_FAIL, VERDICT_PASS, verify  # noqa: E402

TASKS = [f"terminal-bench/task-{index}" for index in range(10)]


def write_job(
    directory: Path,
    requested: list[str],
    scheduled: list[str],
    stats: dict,
    exception_stats: dict | None = None,
) -> Path:
    job = directory / "job"
    job.mkdir(parents=True)
    (job / "config.json").write_text(
        json.dumps({"datasets": [{"task_names": requested}]}), encoding="utf-8"
    )
    (job / "lock.json").write_text(
        json.dumps({"trials": [{"task": {"name": name}} for name in scheduled]}),
        encoding="utf-8",
    )
    if exception_stats is not None:
        stats = {**stats, "evals": {"wind/bench/dataset": {"exception_stats": exception_stats}}}
    (job / "result.json").write_text(
        json.dumps({"n_total_trials": len(scheduled), "stats": stats}), encoding="utf-8"
    )
    return job


def complete_stats(count: int) -> dict:
    return {
        "n_completed_trials": count,
        "n_errored_trials": 0,
        "n_running_trials": 0,
        "n_pending_trials": 0,
        "n_cancelled_trials": 0,
    }


def test_exact_ten_of_ten_passes(tmp_path: Path) -> None:
    job = write_job(tmp_path, TASKS, TASKS, complete_stats(10))
    report = verify(job)
    assert report["verdict"] == VERDICT_PASS
    assert report["counts"] == {
        "requested": 10,
        "scheduled": 10,
        "started": 10,
        "finished": 10,
        "errored": 0,
        "pending": 0,
        "running": 0,
        "cancelled": 0,
    }


def test_errored_trials_are_not_finished(tmp_path: Path) -> None:
    # G7.1: harbor folds errored trials into n_completed_trials
    # (JobResult.increment), so `completed` alone would report 10 finished for a
    # job in which 6 trials died. finished = completed - errored.
    stats = complete_stats(10)
    stats["n_errored_trials"] = 6
    job = write_job(tmp_path, TASKS, TASKS, stats)
    report = verify(job)
    assert report["verdict"] == VERDICT_FAIL
    assert report["counts"]["finished"] == 4
    assert report["counts"]["errored"] == 6


def test_a_dead_overfull_hbox_trial_fails_the_canary(tmp_path: Path) -> None:
    # The exact shape of the 2026-09-26 a-mimo-10 run: 10 requested / 10
    # scheduled / 10 started, n_completed_trials = 10 and n_errored_trials = 1,
    # because overfull-hbox was killed by harbor's AgentTimeoutError at its
    # 750s agent deadline. Before G7.1 this job verified PASS with exit 0.
    stats = complete_stats(10)
    stats["n_errored_trials"] = 1
    job = write_job(
        tmp_path,
        TASKS,
        TASKS,
        stats,
        exception_stats={"AgentTimeoutError": ["overfull-hbox__TxMYFzd"]},
    )
    report = verify(job)
    assert report["verdict"] == VERDICT_FAIL
    assert report["counts"]["started"] == 10
    assert report["counts"]["finished"] == 9
    assert report["errored_trials"] == ["overfull-hbox__TxMYFzd (AgentTimeoutError)"]
    assert any("overfull-hbox__TxMYFzd" in finding for finding in report["findings"])


def test_cancelled_trials_are_excluded_from_finished(tmp_path: Path) -> None:
    # CancelledError is an exception type, so cancelled trials are already
    # inside n_errored_trials and must not be double-subtracted.
    stats = complete_stats(10)
    stats["n_errored_trials"] = 2
    stats["n_cancelled_trials"] = 2
    job = write_job(
        tmp_path,
        TASKS,
        TASKS,
        stats,
        exception_stats={"CancelledError": ["task-0", "task-1"]},
    )
    report = verify(job)
    assert report["verdict"] == VERDICT_FAIL
    assert report["counts"]["finished"] == 8
    assert report["counts"]["cancelled"] == 2


def test_finished_never_goes_negative(tmp_path: Path) -> None:
    # Harbor counts an errored trial into both tallies, so a hand-edited or
    # partial result.json can report errored > completed. Clamp instead of
    # producing a negative count.
    stats = complete_stats(3)
    stats["n_errored_trials"] = 5
    job = write_job(tmp_path, TASKS[:3], TASKS[:3], stats)
    report = verify(job)
    assert report["counts"]["finished"] == 0
    assert report["verdict"] == VERDICT_FAIL


def test_typo_task_name_is_a_hard_failure(tmp_path: Path) -> None:
    # P36 regression: "schemalike-metacircular-eval" does not exist (the
    # dataset spells it "schemelike"); harbor dropped it silently and
    # scheduled only 9 of the 10 requested tasks.
    requested = [*TASKS[:9], "terminal-bench/schemalike-metacircular-eval"]
    scheduled = TASKS[:9]
    job = write_job(tmp_path, requested, scheduled, complete_stats(9))
    report = verify(job)
    assert report["verdict"] == VERDICT_FAIL
    assert report["missing"] == ["terminal-bench/schemalike-metacircular-eval"]
    assert report["counts"]["requested"] == 10
    assert report["counts"]["scheduled"] == 9


def test_duplicate_task_names_are_rejected(tmp_path: Path) -> None:
    requested = [*TASKS[:9], TASKS[0]]
    job = write_job(tmp_path, requested, TASKS[:9], complete_stats(9))
    report = verify(job)
    assert report["verdict"] == VERDICT_FAIL
    assert report["duplicates"] == [TASKS[0]]


def test_pending_or_running_trials_fail_the_canary(tmp_path: Path) -> None:
    stats = complete_stats(8)
    stats["n_pending_trials"] = 1
    stats["n_running_trials"] = 1
    job = write_job(tmp_path, TASKS, TASKS, stats)
    report = verify(job)
    assert report["verdict"] == VERDICT_FAIL
    assert any("finished" in finding for finding in report["findings"])


def test_unrequested_scheduled_task_fails(tmp_path: Path) -> None:
    job = write_job(
        tmp_path,
        TASKS[:9],
        [*TASKS[:9], "terminal-bench/surprise-task"],
        complete_stats(10),
    )
    report = verify(job)
    assert report["verdict"] == VERDICT_FAIL
    assert report["unexpected"] == ["terminal-bench/surprise-task"]
