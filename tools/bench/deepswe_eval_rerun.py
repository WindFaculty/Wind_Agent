"""Eval-only reruns for DeepSWE tasks that have a model.patch but no grade
(eval_failed / driver_error during cleanup / timeout with patch). Sequential,
one VM at a time, via deepswe.run_task(eval_only=True). Launched by the
WindAgent-DeepSWE-EvalRerun scheduled task."""
import importlib.util
import json
import os
import sys
import time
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

RUNS = Path(r"D:\data\deepswe\runs")
TASKS_ROOT = Path(r"D:\data\deepswe\deep-swe\tasks")


def log(msg):
    print(f"[eval-rerun {time.strftime('%H:%M:%S')}] {msg}", flush=True)


def candidates():
    ids = sorted(p.name for p in TASKS_ROOT.iterdir() if p.is_dir())[:50]
    out = []
    for tid in ids:
        patch = RUNS / tid / "model.patch"
        if not patch.exists() or patch.stat().st_size == 0:
            continue
        rp = RUNS / tid / "result.json"
        graded = False
        if rp.exists():
            try:
                r = json.loads(rp.read_text(encoding="utf-8"))
                graded = isinstance(r.get("reward"), dict) and "reward" in r["reward"]
            except Exception:
                graded = False
        if not graded:
            out.append(tid)
    return out


def main():
    todo = candidates()
    log(f"eval-only rerun starting, {len(todo)} candidates: {todo}")
    for tid in todo:
        log(f"START {tid} (eval_only)")
        t0 = time.time()
        try:
            rec = deepswe.run_task(tid, 3600, 1800, 1800, False, False, eval_only=True)
            log(f"DONE {tid} resolved={rec.get('resolved')} reward={rec.get('reward')} elapsed={time.time()-t0:.0f}s")
        except Exception as e:
            log(f"ERROR {tid}: {e}")
    log("EVAL_RERUN_DONE")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
