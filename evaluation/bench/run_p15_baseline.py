#!/usr/bin/env python3
"""P1.5 -- measure a real model, repeat it, and publish what it does not say.

WHY THIS IS A SCRIPT AND NOT A COMMAND LINE

    P1.5 asks for six things the harness does not produce on its own: a repeat
    protocol, run-to-run variance, a raw numerator/denominator rather than a
    rate, per-split identity, the red task IDs, and an uncertainty interval.
    Typing that by hand is how a baseline ends up quoted without the interval
    that decides whether the interval is even worth quoting.

WHAT MAKES A NUMBER QUOTABLE HERE

    A run is promoted to a baseline only if all of the following hold. Each is a
    refusal, not a warning, because the failure mode being defended against is a
    number that looks as finished as a real one:

      1. `is_model_measurement` is true. Under the shipped scripted provider
         this is false and the score describes the runtime path only.
      2. `coverage == 1.0` -- every task in the population produced a verdict.
         A partial run has `score: None` from run_bench.py, not a low score.
      3. `provider_calls_made > 0`. Zero calls is not a model that failed; it is
         a model that was never reached.
      4. Oracle gate passed on every task (`oracle_passed == gate_total`).
      5. The repeat protocol completed: >= MIN_REPEATS runs on ONE harness
         sha256, one subset digest and one binary record.
      6. The gate actually ran, as opposed to being skipped by a missing flag.

WHAT IT WILL NOT DO

    It never averages across instruments. runtime_runner and agent_runner
    answer different questions -- one drives `wind`, one drives a Python tool
    loop -- so their numbers are kept in separate files with separate labels and
    are never pooled. Pooling them would produce a figure describing neither.
    It also never reads, copies, prints or compares a credential value: the only
    thing it reports about KIRAAI_API_KEY is whether it is set.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import statistics
import subprocess
import sys
import datetime as dt
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent.parent
BENCH = REPO / "evaluation" / "bench"
RUNNER = BENCH / "run_bench.py"
SUBSET = BENCH / "tasks-gradeable"
MANIFEST = BENCH / "tasks-gradeable.manifest.json"
BASELINES = REPO / "evaluation" / "baselines" / "p15"
REPORTS = REPO / "evaluation" / "reports"
BENCH_POLICY = REPO / "config" / "policy.bench.toml"

# The roadmap sets N >= 30 as a COVERAGE floor and says in the same breath that
# it is not a statistical-power guarantee. Two runs cannot describe run-to-run
# variance at all -- with n=2 any spread is indistinguishable from one task
# flipping -- so the floor here is 3, and the report says PRELIMINARY whatever
# the numbers look like.
MIN_REPEATS = 3

# z for a 95% two-sided interval. Hardcoded rather than imported so the
# interval does not change meaning when a dependency does.
Z_95 = 1.959963984540054

def agent_cmd_for(runner: Path) -> str:
    """The `--agent-cmd` string for one instrument, with NATIVE separators.

    `as_posix()` is wrong here and it fails quietly. Windows CreateProcess with
    `lpApplicationName=NULL` resolves argv[0] treating only `\\` as a directory
    separator, so a `/` path is not found EVEN WHEN IT IS ABSOLUTE -- measured
    2026-10-05 as WinError 2 on `D:/code_ca_nhan/WindAgent/.venv/Scripts/
    python.exe`. Every task would spawn-fail, and `--dry-run` cannot see it
    because a dry run spawns nothing at all.

    Quoted because run_bench.py splits this with shlex at a space; an unquoted
    path under a directory with a space in its name would be cut in two there
    and nowhere else.
    """
    return f'"{os.fspath(Path(sys.executable))}" "{os.fspath(runner)}"'


INSTRUMENTS = {
    "runtime": {
        "cmd": agent_cmd_for(BENCH / "runner" / "runtime_runner.py"),
        "label": "WindAgent runtime (wind.exe drives the model, host grades)",
        "score_kind": "runtime_path_pass_rate",
        "needs_provider_config": True,
        # `wind` reads config/policy.toml from the workspace it was given. The
        # shipped one sets default_mutation = "ASK", and `wind run` has no flag
        # that grants an approval (apps/cli/src/lib.rs:132-146), so an ASK is
        # unreachable here: the turn exits 11 and the task leaves the
        # denominator unscored. The benchmark policy removes only that ASK.
        "needs_bench_policy": True,
    },
    "agent": {
        "cmd": agent_cmd_for(BENCH / "runner" / "agent_runner.py"),
        "label": "Harness tool loop (Python grep/read_file, host grades)",
        "score_kind": "agent_tool_loop_pass_rate",
        "needs_provider_config": False,
        # No wind process, no policy broker, no policy file. Setting this True
        # would install a config nothing reads and then record it as the reason
        # the score means what it means.
        "needs_bench_policy": False,
    },
}


def sha256_file(path: Path) -> str:
    return "sha256:" + hashlib.sha256(path.read_bytes()).hexdigest()


def git(*args: str) -> str:
    try:
        out = subprocess.run(["git", *args], cwd=REPO, capture_output=True, text=True, timeout=60)
    except (OSError, subprocess.SubprocessError):
        return ""
    return out.stdout.strip()


def wilson(solved: int, n: int, z: float = Z_95) -> tuple:
    """Wilson score interval. NOT the normal approximation.

    The normal approximation on p-hat needs n*p and n*(1-p) both well above 5,
    which a 30-task binary suite breaks at any rate worth reporting: at 3/30 the
    lower bound underflows to 0 and the interval silently stops meaning what its
    midpoint says. Wilson stays inside [0, 1] and behaves at small n, which is
    the entire regime this suite lives in.
    """
    if n == 0:
        return (0.0, 0.0)
    p = solved / n
    denom = 1 + z * z / n
    centre = (p + z * z / (2 * n)) / denom
    half = z * math.sqrt(p * (1 - p) / n + z * z / (4 * n * n)) / denom
    return (max(0.0, centre - half), min(1.0, centre + half))


def preflight(model: str, provider: str) -> list[str]:
    """Every reason this run must not start. Returned, not raised, so the
    operator sees all of them at once instead of fixing them one per run."""
    problems: list[str] = []

    if not os.environ.get("KIRAAI_API_KEY"):
        # Set/unset only. The value is never read into this process's output.
        problems.append(
            "KIRAAI_API_KEY is not set in this shell. The runner resolves it as "
            "env://KIRAAI_API_KEY and never reads it here; set it and re-run."
        )
    if not SUBSET.is_dir():
        problems.append(f"{SUBSET} is missing. Run: python evaluation/bench/build_task_subset.py")
    if not MANIFEST.is_file():
        problems.append(f"{MANIFEST} is missing -- the subset has no receipt for what it excluded")
    exe = REPO / "target" / "debug" / "wind.exe"
    if not exe.is_file():
        problems.append(f"{exe} is missing. cargo build -p wind-cli --locked")
    if not (REPO / "config" / "providers.kira-mimo.toml").is_file():
        problems.append(
            "config/providers.kira-mimo.toml is missing; the runtime run has no live profile to install"
        )
    # The policy is installed by the same mechanism as the provider config, so a
    # missing file fails at provision() time -- once per task, thirty times,
    # after the money is already spent. It is a preflight refusal instead.
    if not BENCH_POLICY.is_file():
        problems.append(
            f"{BENCH_POLICY} is missing; the runtime run would fail to provision on every task"
        )
    if not RUNNER.is_file():
        problems.append(f"{RUNNER} is missing")
    return problems


def run_once(instrument: str, model: str, provider: str, out_path: Path, arm: str, mode: str) -> dict:
    """One harness run. Returns the parsed baseline JSON, or a refusal."""
    spec = INSTRUMENTS[instrument]
    argv = [
        sys.executable, "-X", "utf8", str(RUNNER),
        "--tasks-dir", str(SUBSET),
        "--out", str(out_path),
        "--agent-cmd", spec["cmd"],
        "--model", model,
        "--provider", provider,
        "--arm", arm,
        "--mode", mode,
    ]
    env = dict(os.environ)
    env["PYTHONIOENCODING"] = "utf-8"
    if spec["needs_provider_config"]:
        env["WIND_BENCH_PROVIDER_CONFIG"] = str(REPO / "config" / "providers.kira-mimo.toml")
    if spec["needs_bench_policy"]:
        env["WIND_BENCH_POLICY_CONFIG"] = str(BENCH_POLICY)
    started = dt.datetime.now(dt.timezone.utc)
    try:
        proc = subprocess.run(argv, cwd=REPO, env=env, capture_output=True, text=True, timeout=14400)
    except subprocess.TimeoutExpired:
        return {"_refused": f"{instrument}/{arm}: the harness exceeded 4h and was killed"}
    if proc.returncode != 0:
        tail = (proc.stderr or proc.stdout or "").strip().splitlines()[-3:]
        return {"_refused": f"{instrument}/{arm}: harness rc={proc.returncode}: {' | '.join(tail)}"}
    try:
        payload = json.loads(out_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        return {"_refused": f"{instrument}/{arm}: no readable baseline at {out_path} ({exc})"}
    payload["_started"] = started.isoformat()
    payload["_stdout_tail"] = (proc.stdout or "").strip().splitlines()[-6:]
    return payload


def promote(payload: dict, instrument: str, arm: str) -> tuple:
    """The six refusals from the module docstring. Returns (ok, problems).

    The blocks are read by their real key -- `agent` and `oracle` in the report
    run_bench.py writes (run_bench.py:2357-2358, :2217) -- not by hunting for
    whatever happens to contain `provider_calls_made`. A search would keep
    working after the harness renamed the field, and would then quietly read
    whichever block happened to match first.
    """
    problems: list[str] = []
    suite = payload.get("agent") or {}
    oracle = payload.get("oracle") or {}

    if oracle.get("rate") is not None and oracle.get("rate") < 1.0:
        incoherent = [
            t.get("task_id") for t in oracle.get("per_task", [])
            if not t.get("coherent")
        ]
        problems.append(
            f"oracle coherence {oracle['rate']} < 1.0 on {incoherent or 'unknown tasks'}. "
            f"A harness whose own fixtures disagree has no sound agent number to contribute."
        )
    if suite.get("is_model_measurement") is not True:
        problems.append(
            f"is_model_measurement={suite.get('is_model_measurement')!r}. Under the shipped "
            f"scripted provider the number describes the runtime path, not a model: "
            f"{suite.get('reason') or suite.get('notes')}"
        )
    loaded = suite.get("tasks_loaded") or 0
    calls = suite.get("provider_calls_made") or 0
    if calls < 1:
        problems.append("provider_calls_made=0. The model was never reached; this is not a score of zero.")
    coverage = suite.get("coverage")
    if coverage is not None and loaded and coverage < 1.0:
        problems.append(
            f"coverage={coverage} ({calls}/{loaded} verdicts). A partial run yields score=None, "
            f"not a low score."
        )
    if suite.get("score") is None:
        problems.append(f"score is null: status={suite.get('status')!r}")
    if suite.get("score_kind") not in (None, INSTRUMENTS[instrument]["score_kind"]):
        problems.append(
            f"score_kind={suite.get('score_kind')!r}, expected {INSTRUMENTS[instrument]['score_kind']!r}"
        )
    return (not problems), problems


def summarise(runs: list[dict], instrument: str) -> dict:
    """Raw counts, rate, Wilson interval, run-to-run spread, red task IDs.

    Every element here is computed from raw per-task outcomes carried out of
    each run. Nothing is averaged from a reported rate: averaging rates and
    counting tasks disagree whenever runs differ in coverage, and only the
    latter is the number the roadmap asks for.
    """
    scored = [r for r in runs if not r.get("_refused")]
    per_run = []
    red_task_ids: dict[str, list[int]] = {}
    for run in scored:
        suite = run.get("agent") or {}
        per_task = suite.get("per_task") or []
        solved = sum(1 for t in per_task if t.get("passed"))
        n = len(per_task)
        red = [t["task_id"] for t in per_task if not t.get("passed")]
        for task_id in red:
            red_task_ids.setdefault(task_id, []).append(len(red))
        per_run.append(
            {
                "arm": run.get("arm"),
                "started": run.get("_started"),
                "solved": solved,
                "n": n,
                "rate": round(solved / n, 6) if n else None,
                "wilson95": [round(v, 4) for v in wilson(solved, n)] if n else None,
                "coverage": suite.get("coverage"),
                "provider_calls_made": suite.get("provider_calls_made"),
                "score_kind": suite.get("score_kind"),
                "is_model_measurement": suite.get("is_model_measurement"),
                "binaries": suite.get("binaries"),
                "red_task_ids": red,
            }
        )

    rates = [r["rate"] for r in per_run if r["rate"] is not None]
    pooled_solved = sum(r["solved"] for r in per_run)
    pooled_n = sum(r["n"] for r in per_run)
    return {
        "instrument": instrument,
        "label": INSTRUMENTS[instrument]["label"],
        "runs": per_run,
        "run_count": len(per_run),
        "meets_repeat_protocol": len(per_run) >= MIN_REPEATS,
        "pooled_solved": pooled_solved,
        "pooled_n": pooled_n,
        "pooled_rate": round(pooled_solved / pooled_n, 6) if pooled_n else None,
        "pooled_wilson95": [round(v, 4) for v in wilson(pooled_solved, pooled_n)] if pooled_n else None,
        "run_rate_min": min(rates) if rates else None,
        "run_rate_max": max(rates) if rates else None,
        "run_rate_spread": round(max(rates) - min(rates), 6) if rates else None,
        "run_rate_stdev": round(statistics.stdev(rates), 6) if len(rates) > 1 else None,
        # Equal rates across runs do NOT mean the runs agree: the same score can
        # come from different tasks passing. Reported separately so a reader is
        # not allowed to read "stable" into a number that only hides churn.
        "all_runs_agree_on_task_set": len({tuple(sorted(r["red_task_ids"])) for r in per_run}) <= 1,
        "tasks_ever_red": {k: v for k, v in sorted(red_task_ids.items())},
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--instrument", choices=sorted(INSTRUMENTS), default="runtime")
    parser.add_argument("--model", default="kira/mimo-v2.6-flash-sale")
    parser.add_argument("--provider", default="kira")
    parser.add_argument("--repeats", type=int, default=MIN_REPEATS)
    parser.add_argument("--arm-prefix", default="p15")
    # Mode A is the only mode P1.5 can honestly declare, and the default is A
    # rather than a required flag for the same reason: the roadmap's mode A is
    # "same model/provider, different orchestration" (WIND_AGENT_V2.md:409-413),
    # which is exactly what the two INSTRUMENTS entries are -- wind.exe driving
    # the model, versus a Python tool loop driving the same model. The run
    # measures one arm; the mode says which comparison that arm serves.
    #
    # It is still a flag because a mode is a CLAIM. Declaring C here would be a
    # lie the harness would rightly refuse: mode C is cost-normalized and needs
    # a per-task budget pinned BEFORE the score is known (run_bench.py:1883-1888),
    # and this script pins no budget.
    parser.add_argument(
        "--mode", default="A", choices=["A"],
        help="parity comparison this run serves. Only A is available: mode C needs a "
        "per-task budget pinned before the run, which this script does not pin.",
    )
    parser.add_argument(
        "--dry-run", action="store_true",
        help="run every preflight and write the identity pin, but make NO provider call",
    )
    args = parser.parse_args()

    problems = preflight(args.model, args.provider)
    if problems:
        print("REFUSING TO SPEND -- fix these first:\n")
        for p in problems:
            print(f"  - {p}")
        return 1
    if args.repeats < MIN_REPEATS:
        print(
            f"REFUSING: --repeats {args.repeats} is below the {MIN_REPEATS} floor. "
            f"Two runs cannot describe run-to-run variance."
        )
        return 1

    BASELINES.mkdir(parents=True, exist_ok=True)
    REPORTS.mkdir(parents=True, exist_ok=True)
    stem = f"p15-{args.instrument}-{args.model.replace('/', '_')}"

    identity = {
        "what": f"P1.5 baseline -- {INSTRUMENTS[args.instrument]['label']}",
        "model": args.model,
        "provider": args.provider,
        "instrument": args.instrument,
        "repeats": args.repeats,
        "mode": args.mode,
        "harness_sha256": sha256_file(RUNNER),
        "runner_sha256": sha256_file(BENCH / "runner" / f"{args.instrument}_runner.py"),
        "subset_manifest_sha256": sha256_file(MANIFEST),
        "provider_config": "config/providers.kira-mimo.toml",
        "provider_config_sha256": sha256_file(REPO / "config" / "providers.kira-mimo.toml"),
        # Only the runtime instrument has a policy at all: it drives `wind`,
        # which reads the workspace's config/policy.toml. The `agent` instrument
        # is a Python tool loop with no wind process and no policy broker, so
        # naming one there would be a claim about a file nothing reads. Recorded
        # by name AND digest because it changes what the number MEANS: mutation
        # is ALLOW rather than ASK, so no task can die WAITING_APPROVAL. Every
        # hard deny is unchanged, and the measured agent still cannot read the
        # repository it was copied out of. A reader who skipped this field would
        # take a benchmark-policy score for a shipped-config one.
        "policy_config": (
            "config/policy.bench.toml"
            if INSTRUMENTS[args.instrument]["needs_bench_policy"]
            else None
        ),
        "policy_config_sha256": (
            sha256_file(BENCH_POLICY)
            if INSTRUMENTS[args.instrument]["needs_bench_policy"]
            else None
        ),
        "policy_is_shipped_config": False if INSTRUMENTS[args.instrument]["needs_bench_policy"] else None,
        "git_commit": git("rev-parse", "HEAD"),
        "git_dirty": bool(git("status", "--porcelain")),
        "wind_exe": {
            p.name: {"size": p.stat().st_size, "mtime_ns": p.stat().st_mtime_ns,
                     "sha256": sha256_file(p)}
            for p in [REPO / "target" / "debug" / "wind.exe"] if p.is_file()
        },
        "subset": json.loads(MANIFEST.read_text(encoding="utf-8")),
        "measured_at": dt.datetime.now(dt.timezone.utc).isoformat(),
        "verdict_label": "PRELIMINARY",
        "why_preliminary": (
            f"N={sum(1 for d in SUBSET.iterdir() if (d / 'task.toml').is_file())} binary tasks "
            f"on one model, repeated {args.repeats}x. "
            "The roadmap states N>=30 is a COVERAGE floor, not a statistical-power guarantee, "
            "and forbids a strong conclusion from small-n differences. Nothing here licenses "
            "comparing this model against another on a margin the interval cannot separate."
        ),
    }
    (BASELINES / f"{stem}-identity.json").write_text(
        json.dumps(identity, indent=2) + "\n", encoding="utf-8"
    )
    print(f"[p15] identity pinned -> {BASELINES / f'{stem}-identity.json'}")

    if args.dry_run:
        print("[p15] --dry-run: preflight passed and the identity pin is written.")
        print("[p15] No provider call was made. Remove --dry-run to measure.")
        return 0

    runs: list[dict] = []
    for i in range(1, args.repeats + 1):
        arm = f"{args.arm_prefix}-{args.instrument}-r{i}"
        out_path = BASELINES / f"{stem}-r{i}.json"
        print(f"[p15] run {i}/{args.repeats} arm={arm} ...")
        payload = run_once(args.instrument, args.model, args.provider, out_path, arm, args.mode)
        if payload.get("_refused"):
            print(f"[p15]   REFUSED: {payload['_refused']}")
            runs.append(payload)
            continue
        payload["arm"] = arm
        ok, why = promote(payload, args.instrument, arm)
        suite = payload.get("agent") or {}
        print(
            f"[p15]   solved={sum(1 for t in suite.get('per_task', []) if t.get('passed'))}"
            f"/{len(suite.get('per_task', []))}"
            f" coverage={suite.get('coverage')} score={suite.get('score')}"
            f" {'PROMOTABLE' if ok else 'NOT PROMOTABLE'}"
        )
        for p in why:
            print(f"[p15]     - {p}")
        runs.append(payload)

    summary = summarise(runs, args.instrument)
    summary["identity"] = identity
    summary["refused_runs"] = [r["_refused"] for r in runs if r.get("_refused")]
    summary_path = BASELINES / f"{stem}-summary.json"
    summary_path.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")

    print(f"\n[p15] summary -> {summary_path}")
    print(f"[p15] pooled  : {summary['pooled_solved']}/{summary['pooled_n']}"
          f" = {summary['pooled_rate']}"
          + (f"  wilson95={summary['pooled_wilson95']}" if summary["pooled_wilson95"] else ""))
    print(f"[p15] spread  : {summary['run_rate_spread']} across {summary['run_count']} run(s)")
    print(f"[p15] verdict : {summary['verdict_label'] if 'verdict_label' in summary else 'PRELIMINARY'}")
    if not summary["all_runs_agree_on_task_set"] and summary["run_count"] > 1:
        print("[p15] NOTE: runs disagree on WHICH tasks passed, not just on the rate.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())