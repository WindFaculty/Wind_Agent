"""Queue runner for the DeepSWE pilot, launched by a Windows Scheduled Task
(outside Claude Code's background-shell management, so idle reaping cannot
kill the workers). Runs the first 50 DeepSWE tasks (alphabetical) with up to
4 concurrent workers via threads; each task goes through deepswe.run_task
(agent VM -> patch -> eval VM).

Modes per task, decided from any existing result.json:
  skip       already resolved, or already graded with a completed turn
  eval_only  agent patch exists but grading never completed
  force      previous attempt failed (provider error / abort / no patch)
  normal     never attempted

Every non-resolved outcome gets a full failure record:
runs/<task>/FAILURE.md (stage, phases, token usage, tails of setup.out,
session.jsonl errors, eval.out, harness logs) + one line in
runs/failures.jsonl, so infra failures can be told apart from model failures.
"""
import importlib.util
import json
import os
import sys
import time
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

sys.stdout.reconfigure(encoding="utf-8", errors="replace")
os.environ.setdefault(
    "DEEP_BENCH_BIN",
    r"D:\data\deepswe\target-alt\debug\deps\bench_deepswe-4f4dd050c8461493.exe",
)

spec = importlib.util.spec_from_file_location(
    "deepswe", r"D:\code_ca_nhan\Wind_Agent\tools\bench\deepswe.py")
deepswe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(deepswe)

WORKERS = 4
FIRST_N = 50
RUNS = Path(r"D:\data\deepswe\runs")
TASKS_ROOT = Path(r"D:\data\deepswe\deep-swe\tasks")


def log(msg):
    print(f"[queue {time.strftime('%H:%M:%S')}] {msg}", flush=True)


def build_queue():
    ids = sorted(p.name for p in TASKS_ROOT.iterdir() if p.is_dir())[:FIRST_N]
    queue = []
    for tid in ids:
        rp = RUNS / tid / "result.json"
        rec = None
        if rp.exists():
            try:
                rec = json.loads(rp.read_text(encoding="utf-8"))
            except Exception:
                rec = None
        patch_file = RUNS / tid / "model.patch"
        turn = rec.get("agent", {}).get("turn") if rec else None
        turn_state = turn.get("state") if isinstance(turn, dict) else turn
        reward = rec.get("reward") if rec else None
        graded = isinstance(reward, dict) and "reward" in reward
        if rec and rec.get("resolved") is True:
            log(f"SKIP {tid}: already resolved")
            continue
        if rec and graded and turn_state == "completed":
            log(f"SKIP {tid}: already graded (reward={reward.get('reward')})")
            continue
        if (patch_file.exists() and patch_file.stat().st_size > 0
                and not graded and turn_state == "completed"):
            queue.append((tid, "eval_only"))
        elif rec is not None:
            queue.append((tid, "force"))
        else:
            queue.append((tid, "normal"))
    return queue


def _tail(path: Path, limit: int = 6000) -> str:
    try:
        data = path.read_bytes()
    except Exception:
        return f"(missing: {path})"
    text = data.decode("utf-8", errors="replace")
    return text[-limit:] if len(text) > limit else text


def _session_errors(session_jsonl: Path, limit: int = 12) -> list:
    errs = []
    try:
        lines = session_jsonl.read_text(encoding="utf-8", errors="replace").splitlines()
    except Exception:
        return [f"(unreadable: {session_jsonl})"]
    for line in lines:
        try:
            r = json.loads(line)
        except Exception:
            continue
        p = r.get("payload") or {}
        blob = json.dumps(p, ensure_ascii=True)
        if '"error"' in blob or "idle timeout" in blob or r.get("type") == "turn_completed":
            if "error" in blob:
                errs.append(f"{r.get('type')}: {blob[:600]}")
    return errs[-limit:]


def failure_stage(rec, exc):
    if exc is not None:
        return "driver_error", str(exc)
    agent = rec.get("agent", {}) if isinstance(rec, dict) else {}
    if agent.get("aborted_after_setup"):
        return "setup_failed", f"setup phase={agent.get('phases', {}).get('setup')}"
    turn = agent.get("turn")
    turn_state = turn.get("state") if isinstance(turn, dict) else turn
    if turn_state in ("failed", "timeout"):
        return "agent_turn_failed", f"turn={turn}"
    reward = rec.get("reward") if isinstance(rec, dict) else None
    if not (isinstance(reward, dict) and "reward" in reward):
        return "eval_failed", f"reward={reward} eval_phases={rec.get('eval_harness', {}).get('phases') if isinstance(rec, dict) else None}"
    return "graded_reward_0", f"reward={reward}"


def write_failure_record(tid, rec, exc, elapsed_s):
    stage, detail = failure_stage(rec, exc)
    run_dir = RUNS / tid
    agent_out = run_dir / "agent-out"
    eval_out = run_dir / "eval-out"
    lines = [
        f"# FAILURE {tid}",
        "",
        f"- stage: {stage}",
        f"- when: {time.strftime('%Y-%m-%d %H:%M:%S')}",
        f"- elapsed_s: {elapsed_s:.0f}",
        f"- detail: {detail}",
        "",
        "## result.json (phases)",
        "",
        "```json",
        json.dumps(rec, indent=1, ensure_ascii=True)[:12000] if rec else f"exception: {exc}",
        "```",
        "",
        "## session.jsonl errors (agent)",
        "",
        "```",
        "\n".join(_session_errors(agent_out / "session.jsonl")) or "(none)",
        "```",
        "",
        "## agent setup.out (tail)",
        "",
        "```",
        _tail(agent_out / "setup.out"),
        "```",
        "",
        "## eval setup.out (tail)",
        "",
        "```",
        _tail(eval_out / "setup.out"),
        "```",
        "",
        "## eval.out (tail)",
        "",
        "```",
        _tail(eval_out / "eval.out"),
        "```",
        "",
        "## agent harness log (tail)",
        "",
        "```",
        _tail(run_dir / "agent.stdout.log", 3000),
        "```",
        "",
        "## eval harness log (tail)",
        "",
        "```",
        _tail(run_dir / "eval.stdout.log", 3000),
        "```",
    ]
    try:
        (run_dir / "FAILURE.md").write_text("\n".join(lines), encoding="utf-8")
    except Exception as e:
        log(f"FAILURE record write failed for {tid}: {e}")
    entry = {
        "task_id": tid,
        "stage": stage,
        "when": time.strftime("%Y-%m-%d %H:%M:%S"),
        "elapsed_s": round(elapsed_s),
        "resolved": rec.get("resolved") if isinstance(rec, dict) else None,
        "reward": rec.get("reward") if isinstance(rec, dict) else None,
        "patch_bytes": rec.get("patch_bytes") if isinstance(rec, dict) else None,
        "turn_state": ((rec.get("agent", {}).get("turn") or {}).get("state")
                       if isinstance(rec, dict) and isinstance(rec.get("agent", {}).get("turn"), dict) else None),
        "detail": str(detail)[:600],
        "usage": rec.get("usage") if isinstance(rec, dict) else None,
    }
    try:
        RUNS.mkdir(parents=True, exist_ok=True)
        with open(RUNS / "failures.jsonl", "a", encoding="utf-8") as f:
            f.write(json.dumps(entry, ensure_ascii=False) + "\n")
    except Exception as e:
        log(f"failures.jsonl append failed for {tid}: {e}")
    log(f"FAILURE-RECORDED {tid} stage={stage} -> runs/{tid}/FAILURE.md")


def run_one(item):
    tid, mode = item
    log(f"START {tid} ({mode})")
    t0 = time.time()
    rec, exc = None, None
    try:
        rec = deepswe.run_task(
            tid, 3600, 1800, 1800, False, False,
            eval_only=(mode == "eval_only"),
        )
        log(f"DONE {tid} resolved={rec.get('resolved')} reward={rec.get('reward')} "
            f"elapsed={time.time()-t0:.0f}s")
    except Exception as e:
        exc = e
        log(f"ERROR {tid}: {e}")
        rec = {"error": str(e)}
    if exc is not None or not (isinstance(rec, dict) and rec.get("resolved") is True):
        write_failure_record(tid, rec, exc, time.time() - t0)
    return tid, rec


def main():
    queue = build_queue()
    log(f"queue starting with {WORKERS} workers, {len(queue)} items (first {FIRST_N}); "
        f"bench={os.environ.get('DEEP_BENCH_BIN')}")
    for item in queue:
        log(f"QUEUED {item[0]} ({item[1]})")
    with ThreadPoolExecutor(max_workers=WORKERS) as ex:
        futs = {ex.submit(run_one, item): item[0] for item in queue}
        for fut in as_completed(futs):
            tid, rec = fut.result()
            log(f"finished {tid}: resolved={rec.get('resolved')}")
    log("QUEUE_DONE")
    for tid in sorted(p.parent.name for p in RUNS.glob("*/result.json")):
        r = json.loads((RUNS / tid / "result.json").read_text(encoding="utf-8"))
        rew = r.get("reward")
        print(f"SUMMARY {tid} resolved={r.get('resolved')} reward={rew} patch={r.get('patch_bytes')}", flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
