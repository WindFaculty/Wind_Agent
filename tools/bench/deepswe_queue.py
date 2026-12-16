"""Queue runner for the DeepSWE pilot, launched by a Windows Scheduled Task
(outside Claude Code's background-shell management, so idle reaping cannot
kill the workers). Runs the first N DeepSWE tasks (alphabetical) with up to
W concurrent workers via threads; each task goes through deepswe.run_task
(agent VM -> patch -> eval VM).

Modes per task, decided from any existing result.json:
  skip       resolved, or valid-graded with a completed turn
  eval_only  agent patch exists but grading never completed validly
  force      previous attempt failed (provider error / harness panic /
             driver error / empty patch after timeout)
  normal     never attempted

A thread-safe provider circuit breaker stops new tasks being launched into
a provider outage: it scans the live session.jsonl of running tasks and
opens when the recent model-call error ratio is high (see CircuitBreaker).

Every non-resolved outcome gets a full failure record:
runs/<task>/FAILURE.md (stage, phases, token usage, tails of setup.out,
session.jsonl errors, eval.out, harness logs) + one line in
runs/failures.jsonl, so infra failures can be told apart from model failures.
"""
import argparse
import importlib.util
import json
import os
import sys
import threading
import time
from concurrent.futures import FIRST_COMPLETED, ThreadPoolExecutor, wait
from pathlib import Path

sys.stdout.reconfigure(encoding="utf-8", errors="replace")
os.environ.setdefault(
    "DEEP_BENCH_BIN",
    r"D:\data\deepswe\target-alt\debug\deps\bench_deepswe-4f4dd050c8461493.exe",
)

WORKERS = 4
FIRST_N = 50
RUNS = Path(r"D:\data\deepswe\runs")
TASKS_ROOT = Path(r"D:\data\deepswe\deep-swe\tasks")

# Loaded lazily by _load_deepswe() so --dry-run (and unit tests) never
# import-execute the driver module that boots VMs.
deepswe = None


_deepswe_lock = threading.Lock()
_deepswe_mtime = None


def _load_deepswe():
    """The driver module, re-executed when deepswe.py changed on disk, so a
    driver fix reaches the next task without restarting the queue (tasks
    already running keep the module they started with)."""
    global deepswe, _deepswe_mtime
    here = Path(__file__).resolve().with_name("deepswe.py")
    candidates = [here, Path(r"D:\code_ca_nhan\Wind_Agent\tools\bench\deepswe.py")]
    with _deepswe_lock:
        for path in candidates:
            if not path.exists():
                continue
            mtime = path.stat().st_mtime
            if deepswe is not None and mtime == _deepswe_mtime:
                return deepswe
            spec = importlib.util.spec_from_file_location("deepswe", path)
            mod = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(mod)
            if deepswe is not None:
                log(f"driver reloaded from {path}")
            deepswe = mod
            _deepswe_mtime = mtime
            return mod
    if deepswe is not None:
        return deepswe
    raise RuntimeError(f"deepswe.py not found (tried {[str(c) for c in candidates]})")


def log(msg):
    print(f"[queue {time.strftime('%H:%M:%S')}] {msg}", flush=True)


# --- result.json helpers (shared with deepswe_report.py) ---

def _agent(rec):
    agent = rec.get("agent") if isinstance(rec, dict) else None
    return agent if isinstance(agent, dict) else {}


def _turn(rec):
    turn = _agent(rec).get("turn")
    return turn if isinstance(turn, dict) else {}


def turn_state(rec):
    if not isinstance(rec, dict):
        return None
    turn = _agent(rec).get("turn")
    if isinstance(turn, dict):
        return turn.get("state")
    if isinstance(turn, str):
        return turn
    return None


def graded_reward(rec):
    """Numeric reward if graded, else None. A reward carrying `raw` is not graded."""
    if not isinstance(rec, dict):
        return None
    reward = rec.get("reward")
    if not isinstance(reward, dict) or reward.get("raw"):
        return None
    value = reward.get("reward")
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return None
    return value


def has_raw_reward(rec):
    reward = rec.get("reward") if isinstance(rec, dict) else None
    return isinstance(reward, dict) and bool(reward.get("raw"))


def legacy_eval_invalid(rec):
    """Records written before eval_status existed: infer an invalid eval the
    same way the driver's classify_eval does (0 tests passed in an eval
    phase shorter than 5 s means the tests never ran, e.g. adaptix 0.3 s)."""
    if not isinstance(rec, dict) or rec.get("eval_status") is not None:
        return False
    reward = rec.get("reward")
    if not isinstance(reward, dict) or graded_reward(rec) is None:
        return False
    try:
        passed = int(reward.get("f2p_passed") or 0) + int(reward.get("p2p_passed") or 0)
    except (TypeError, ValueError):
        passed = 0
    phases = (rec.get("eval_harness") or {}).get("phases") or {}
    elapsed = (phases.get("eval") or {}).get("elapsed_secs")
    return passed == 0 and isinstance(elapsed, (int, float)) and elapsed < 5


def is_valid_graded(rec):
    """Valid grading: explicit eval_status=valid with a graded reward, or a
    legacy record (no eval_status field) that has a graded reward and does
    not look like a never-ran eval."""
    if not isinstance(rec, dict) or rec.get("eval_status") == "invalid":
        return False
    if rec.get("eval_status") == "valid":
        return graded_reward(rec) is not None
    return graded_reward(rec) is not None and not legacy_eval_invalid(rec)


def _error_texts(rec):
    texts = []
    if isinstance(rec, dict):
        for value in (rec.get("error"), rec.get("timeout_reason"), rec.get("eval_invalid_reason")):
            if value:
                texts.append(str(value))
    agent = _agent(rec)
    if agent.get("error"):
        texts.append(str(agent["error"]))
    turn = _turn(rec)
    if turn.get("error"):
        texts.append(str(turn["error"]))
    return texts


_PROVIDER_MARKERS = ("provider", "idle timeout", "overloaded", "rate limit",
                     "too many requests", "service unavailable",
                     "temporarily unavailable")


def is_provider_failure(rec):
    blob = " ".join(_error_texts(rec)).lower()
    return any(m in blob for m in _PROVIDER_MARKERS)


def classify_mode(rec, patch_bytes=None):
    """Queue mode for one task from its existing result.json (or None).

    patch_bytes is the on-disk model.patch size when known; tests may pass
    it explicitly, otherwise rec["patch_bytes"] is used.
    """
    if rec is None or (isinstance(rec, dict) and not rec):
        return "normal"
    if not isinstance(rec, dict):
        return "force"
    if patch_bytes is None:
        patch_bytes = rec.get("patch_bytes") or 0
    patch_nonempty = isinstance(patch_bytes, (int, float)) and patch_bytes > 0
    state = turn_state(rec)
    completed = state == "completed"
    timed_out = state == "timeout" or bool(rec.get("timeout_reason"))
    if rec.get("resolved") is True:
        return "skip"
    eval_missing = rec.get("eval_status") is None and graded_reward(rec) is None
    if patch_nonempty and (completed or timed_out) and (
            eval_missing or rec.get("eval_status") == "invalid" or has_raw_reward(rec)
            or legacy_eval_invalid(rec)):
        return "eval_only"
    # An empty patch is never a definitive result: the agent's work may have
    # been lost on the VM->host sync (dasel), so rerun the agent.
    if patch_nonempty and completed and is_valid_graded(rec):
        return "skip"
    # A timeout patch that was validly graded is a definitive result too.
    if patch_nonempty and timed_out and is_valid_graded(rec):
        return "skip"
    # Everything else that was attempted: provider failures, harness
    # panics, driver errors, setup failures, empty patch after timeout.
    return "force"


def _mode_set(modes):
    if not modes:
        return None
    if isinstance(modes, str):
        modes = [modes]
    out = set()
    for value in modes:
        out.update(p.strip() for p in str(value).split(",") if p.strip())
    return out or None


def _load_rec(runs_dir: Path, tid: str):
    rp = runs_dir / tid / "result.json"
    if not rp.exists():
        return None
    try:
        rec = json.loads(rp.read_text(encoding="utf-8"))
    except Exception:
        return None
    return rec if isinstance(rec, dict) else None


def plan_queue(first_n=FIRST_N, only=None, runs_dir=None, tasks_root=None):
    """All (task_id, mode) pairs including skip, without logging."""
    runs_dir = Path(runs_dir) if runs_dir is not None else RUNS
    tasks_root = Path(tasks_root) if tasks_root is not None else TASKS_ROOT
    if only:
        ids = [p.strip() for p in str(only).split(",") if p.strip()] if isinstance(only, str) else list(only)
    elif tasks_root.is_dir():
        ids = sorted(p.name for p in tasks_root.iterdir() if p.is_dir())
        ids = ids[:first_n] if first_n is not None else ids
    elif runs_dir.is_dir():
        ids = sorted(p.name for p in runs_dir.iterdir()
                     if p.is_dir() and not p.name.startswith("_"))
        ids = ids[:first_n] if first_n is not None else ids
    else:
        ids = []
    plan = []
    for tid in ids:
        rec = _load_rec(runs_dir, tid)
        patch = runs_dir / tid / "model.patch"
        # A missing model.patch is authoritative (0), never the stale
        # result.json patch_bytes: eval_only would crash reading it.
        patch_bytes = patch.stat().st_size if patch.exists() else 0
        plan.append((tid, classify_mode(rec, patch_bytes)))
    return plan


def build_queue(first_n=FIRST_N, only=None, modes=None, runs_dir=None, tasks_root=None,
                force=False):
    """force: rerun the agent on every task that is not resolved (to measure
    a fix), instead of skipping graded tasks or only re-grading patches."""
    wanted = _mode_set(modes)
    queue = []
    for tid, mode in plan_queue(first_n, only, runs_dir, tasks_root):
        if force:
            rec = _load_rec(Path(runs_dir) if runs_dir is not None else RUNS, tid)
            if not (isinstance(rec, dict) and rec.get("resolved") is True):
                mode = "force"
        if mode == "skip":
            log(f"SKIP {tid}: already resolved/graded")
            continue
        if wanted and mode not in wanted:
            log(f"FILTER {tid}: mode={mode} not in --modes {sorted(wanted)}")
            continue
        queue.append((tid, mode))
    return queue


# --- provider circuit breaker ---

WINDOW_MS = 5 * 60 * 1000


def _entry_ts_ms(entry, payload):
    raw = entry.get("ts") or payload.get("ended") or payload.get("started")
    if isinstance(raw, bool) or not isinstance(raw, (int, float)):
        return None
    raw = float(raw)
    return raw * 1000 if raw < 100_000_000_000 else raw  # seconds -> ms


def _is_error_entry(entry, payload):
    if isinstance(entry.get("is_error"), bool):
        return entry["is_error"]
    if payload.get("stop_reason") == "error" or payload.get("error"):
        return True
    return bool(entry.get("error")) and "payload" not in entry


def compute_window_stats(entries, now_ms, window_ms=WINDOW_MS):
    """Pure: (total, errors, error_ratio) over model_call_finished entries
    with ts in (now_ms - window_ms, now_ms]. ratio is 0.0 when total is 0."""
    total = errors = 0
    for entry in entries or []:
        if not isinstance(entry, dict):
            continue
        if entry.get("type") not in (None, "model_call_finished"):
            continue
        payload = entry.get("payload") if isinstance(entry.get("payload"), dict) else entry
        ts = _entry_ts_ms(entry, payload)
        if ts is None or not (now_ms - window_ms < ts <= now_ms):
            continue
        total += 1
        if _is_error_entry(entry, payload):
            errors += 1
    return total, errors, (errors / total if total else 0.0)


def error_ratio(entries, now_ms, window_ms=WINDOW_MS):
    return compute_window_stats(entries, now_ms, window_ms)[2]


def _scan_running(runs_dir: Path, tids, now_ms, window_ms=WINDOW_MS):
    entries = []
    for tid in tids:
        path = runs_dir / tid / "agent-out" / "session.jsonl"
        try:
            lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
        except Exception:
            continue
        for line in lines:
            try:
                rec = json.loads(line)
            except Exception:
                continue
            if isinstance(rec, dict) and rec.get("type") == "model_call_finished":
                entries.append(rec)
    return compute_window_stats(entries, now_ms, window_ms)


class CircuitBreaker:
    """closed -> open when >=10 model calls in 5 min and error ratio >30%;
    open -> closed when ratio <10% over the same window, or after 10 min
    with no running task: half-open allowing exactly 1 probe task.
    Worker cap halves (min 1) on open and regrows +1 per 10 healthy minutes."""

    def __init__(self, runs_dir=None, max_workers=WORKERS, window_ms=WINDOW_MS,
                 min_calls=10, open_ratio=0.30, close_ratio=0.10,
                 probe_after_s=600, grow_after_s=600):
        self.runs_dir = Path(runs_dir) if runs_dir is not None else RUNS
        self.max_workers = max(1, int(max_workers))
        self.window_ms = window_ms
        self.min_calls = min_calls
        self.open_ratio = open_ratio
        self.close_ratio = close_ratio
        self.probe_after_s = probe_after_s
        self.grow_after_s = grow_after_s
        self._lock = threading.Lock()
        self._running = set()
        self.state = "closed"
        self._cap = self.max_workers
        self._opened_at = None
        self._healthy_since = time.time()
        self._probe_tid = None
        self._last_ratio = 0.0

    @property
    def effective_workers(self):
        with self._lock:
            return 1 if self.state == "half_open" else self._cap

    @property
    def running_count(self):
        with self._lock:
            return len(self._running)

    def _open_locked(self, now_s, ratio, why=""):
        self.state = "open"
        self._opened_at = now_s
        self._probe_tid = None
        self._cap = max(1, self._cap // 2)
        log(f"BREAKER OPEN ratio={ratio:.2f}{why} cap={self._cap}")

    def _close_locked(self, now_s, ratio):
        self.state = "closed"
        self._opened_at = None
        self._probe_tid = None
        self._healthy_since = now_s
        log(f"BREAKER CLOSED ratio={ratio:.2f} cap={self._cap}")

    def _update_locked(self, now_s):
        total, _errors, ratio = _scan_running(
            self.runs_dir, list(self._running), now_s * 1000, self.window_ms)
        self._last_ratio = ratio
        if self.state == "closed":
            if total >= self.min_calls and ratio > self.open_ratio:
                self._open_locked(now_s, ratio)
            elif (self._cap < self.max_workers
                    and now_s - self._healthy_since >= self.grow_after_s):
                self._cap += 1
                self._healthy_since = now_s
                log(f"BREAKER CAP workers={self._cap}")
        elif self.state == "open":
            if total > 0 and ratio < self.close_ratio:
                self._close_locked(now_s, ratio)
            elif (not self._running and self._opened_at is not None
                    and now_s - self._opened_at >= self.probe_after_s):
                self.state = "half_open"
                self._probe_tid = None
                log("BREAKER PROBE allow exactly 1 task")
        elif self.state == "half_open":
            if total >= self.min_calls and ratio > self.open_ratio:
                self._open_locked(now_s, ratio, " (probe failed)")
            elif total > 0 and ratio < self.close_ratio:
                self._close_locked(now_s, ratio)

    def update(self, now_s=None):
        with self._lock:
            self._update_locked(time.time() if now_s is None else now_s)

    def try_acquire(self, tid, now_s=None):
        """Check breaker (refreshing scan) and register tid as running."""
        now_s = time.time() if now_s is None else now_s
        with self._lock:
            self._update_locked(now_s)
            if self.state == "open":
                return False
            if self.state == "half_open" and (self._running or self._probe_tid):
                return False
            if self.state == "closed" and len(self._running) >= self._cap:
                return False
            self._running.add(tid)
            if self.state == "half_open":
                self._probe_tid = tid
            return True

    def release(self, tid, now_s=None):
        now_s = time.time() if now_s is None else now_s
        with self._lock:
            self._running.discard(tid)
            # Probe finished without enough live calls to close/reopen:
            # inconclusive, wait a full probe interval before trying again.
            if self.state == "half_open" and self._probe_tid == tid:
                self._open_locked(now_s, self._last_ratio, " (probe inconclusive)")


def _monitor_loop(breaker, stop_event, interval_s=30):
    while not stop_event.wait(interval_s):
        try:
            breaker.update()
        except Exception as e:
            log(f"BREAKER monitor error: {e}")


# --- failure records ---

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
        if p.get("error") or "idle timeout" in blob:
            errs.append(f"{r.get('type')}: {blob[:600]}")
    return errs[-limit:]


FAILURE_STAGES = ("eval_invalid", "provider_error", "harness_panic",
                  "agent_timeout", "graded_reward_0", "setup_failed",
                  "driver_error")


def failure_stage(rec, exc):
    if exc is not None:
        return "driver_error", str(exc)
    if not isinstance(rec, dict) or not rec:
        return "driver_error", f"no result record: {rec!r}"
    agent = _agent(rec)
    setup = (agent.get("phases") or {}).get("setup") if isinstance(agent.get("phases"), dict) else None
    if agent.get("aborted_after_setup") or (
            isinstance(setup, dict) and (setup.get("timed_out") or setup.get("rejected")
                                         or setup.get("exit") not in (None, 0))):
        return "setup_failed", f"setup phase={setup}"
    if is_provider_failure(rec):
        return "provider_error", " ".join(_error_texts(rec))
    texts = " ".join(_error_texts(rec)).lower()
    if agent.get("error") or turn_state(rec) == "failed" or "panic" in texts:
        return "harness_panic", f"agent={agent.get('error')} turn={_agent(rec).get('turn')} rec_error={rec.get('error')}"
    if turn_state(rec) == "timeout" or rec.get("timeout_reason"):
        return "agent_timeout", f"turn={agent.get('turn')} timeout_reason={rec.get('timeout_reason')}"
    if rec.get("eval_status") == "invalid" or has_raw_reward(rec) or graded_reward(rec) is None:
        return "eval_invalid", (f"eval_status={rec.get('eval_status')} "
                                 f"eval_invalid_reason={rec.get('eval_invalid_reason')} reward={rec.get('reward')}")
    return "graded_reward_0", f"reward={rec.get('reward')}"


def write_failure_record(tid, rec, exc, elapsed_s, runs_dir=None):
    runs_dir = Path(runs_dir) if runs_dir is not None else RUNS
    stage, detail = failure_stage(rec, exc)
    rec = rec if isinstance(rec, dict) else {}
    run_dir = runs_dir / tid
    agent_out = run_dir / "agent-out"
    eval_out = run_dir / "eval-out"
    extra = {k: rec.get(k) for k in
             ("eval_status", "timeout_reason", "provider_wait_secs", "patch_source")}
    lines = [
        f"# FAILURE {tid}",
        "",
        f"- stage: {stage}",
        f"- when: {time.strftime('%Y-%m-%d %H:%M:%S')}",
        f"- elapsed_s: {elapsed_s:.0f}",
        f"- detail: {detail}",
        f"- eval_status: {extra['eval_status']}",
        f"- timeout_reason: {extra['timeout_reason']}",
        f"- provider_wait_secs: {extra['provider_wait_secs']}",
        f"- patch_source: {extra['patch_source']}",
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
        "resolved": rec.get("resolved") if rec else None,
        "reward": rec.get("reward") if rec else None,
        "patch_bytes": rec.get("patch_bytes") if rec else None,
        "turn_state": turn_state(rec) if rec else None,
        "detail": str(detail)[:600],
        "usage": rec.get("usage") if rec else None,
        **extra,
    }
    try:
        runs_dir.mkdir(parents=True, exist_ok=True)
        with open(runs_dir / "failures.jsonl", "a", encoding="utf-8") as f:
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
        rec = _load_deepswe().run_task(
            tid, 7200, 1800, 1800, False, False,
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


# A VM boot fails ("the recorded VM process exited") when the Windows commit
# charge cannot cover the guest RAM, so a task starts only while the free
# commit covers every recently started task's VM plus a margin.
VM_COMMIT_MB = int(os.environ.get("DEEP_VM_COMMIT_MB", "5120"))
MIN_FREE_COMMIT_MB = int(os.environ.get("DEEP_MIN_FREE_COMMIT_MB", "2048"))
RECENT_START_SECS = 300


def free_commit_mb():
    """Available commit (MiB) from GlobalMemoryStatusEx, or None off Windows."""
    if os.name != "nt":
        return None
    import ctypes

    class _MemoryStatus(ctypes.Structure):
        _fields_ = [("dwLength", ctypes.c_ulong), ("dwMemoryLoad", ctypes.c_ulong),
                    ("ullTotalPhys", ctypes.c_ulonglong), ("ullAvailPhys", ctypes.c_ulonglong),
                    ("ullTotalPageFile", ctypes.c_ulonglong), ("ullAvailPageFile", ctypes.c_ulonglong),
                    ("ullTotalVirtual", ctypes.c_ulonglong), ("ullAvailVirtual", ctypes.c_ulonglong),
                    ("ullAvailExtendedVirtual", ctypes.c_ulonglong)]

    status = _MemoryStatus()
    status.dwLength = ctypes.sizeof(_MemoryStatus)
    if not ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(status)):
        return None
    return status.ullAvailPageFile // (1024 * 1024)


def commit_allows_start(recent_starts, free_mb):
    """True when free commit covers recent starts + this one + the margin."""
    if free_mb is None:
        return True
    return free_mb >= MIN_FREE_COMMIT_MB + (recent_starts + 1) * VM_COMMIT_MB


def run_queue(queue, workers, breaker=None, free_commit=free_commit_mb):
    """Dispatch tasks honoring the breaker and its adaptive worker cap.
    The breaker owns running-task registration (checked before each start)."""
    breaker = breaker or CircuitBreaker(RUNS, workers)
    stop = threading.Event()
    monitor = threading.Thread(target=_monitor_loop, args=(breaker, stop),
                               name="breaker-monitor", daemon=True)
    monitor.start()
    try:
        with ThreadPoolExecutor(max_workers=workers) as ex:
            pending = list(queue)
            running = {}
            starts = []
            last_wait_log = 0.0
            while pending or running:
                while pending and len(running) < breaker.effective_workers:
                    tid, mode = pending[0]
                    now = time.time()
                    starts = [t for t in starts if now - t < RECENT_START_SECS]
                    free_mb = free_commit()
                    if not commit_allows_start(len(starts), free_mb):
                        if now - last_wait_log > 60:
                            log(f"WAIT commit free={free_mb} MiB < needed for {tid} "
                                f"(recent starts={len(starts)})")
                            last_wait_log = now
                        break
                    if not breaker.try_acquire(tid):
                        break
                    pending.pop(0)
                    starts.append(now)
                    running[ex.submit(run_one, (tid, mode))] = tid
                if not running and pending:
                    time.sleep(10)  # breaker open or commit low: poll again
                    continue
                done, _ = wait(running, timeout=5, return_when=FIRST_COMPLETED)
                for fut in done:
                    tid = running.pop(fut)
                    breaker.release(tid)
                    tid2, rec = fut.result()
                    log(f"finished {tid2}: resolved={rec.get('resolved') if isinstance(rec, dict) else None}")
    finally:
        stop.set()
        monitor.join(timeout=5)


def parse_args(argv=None):
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--first", type=int, default=FIRST_N,
                    help="first N tasks alphabetically (default %(default)s)")
    ap.add_argument("--only", default=None, help="comma-separated task ids (overrides --first)")
    ap.add_argument("--workers", type=int, default=WORKERS,
                    help="max concurrent workers (default %(default)s)")
    ap.add_argument("--dry-run", action="store_true", help="print the plan, run nothing")
    ap.add_argument("--modes", action="append", default=None,
                    help="queue modes to run, comma-separated or repeated (default: all non-skip)")
    ap.add_argument("--force", action="store_true",
                    help="rerun the agent on every unresolved task (graded or not)")
    args = ap.parse_args(argv)
    if args.workers < 1:
        ap.error("--workers must be >= 1")
    if args.first < 0:
        ap.error("--first must be >= 0")
    args.modes = _mode_set(args.modes)
    return args


def main(argv=None):
    args = parse_args(argv)
    if args.dry_run:
        plan = plan_queue(args.first, args.only)
        wanted = args.modes
        run_count = 0
        by_mode = {}
        for tid, mode in plan:
            by_mode[mode] = by_mode.get(mode, 0) + 1
            will_run = mode != "skip" and (not wanted or mode in wanted)
            run_count += 1 if will_run else 0
            log(f"PLAN {tid} {mode} {'RUN' if will_run else 'skip-run'}")
        log(f"DRY-RUN plan={len(plan)} run={run_count} by_mode={by_mode} "
            f"workers={args.workers} bench={os.environ.get('DEEP_BENCH_BIN')}")
        return 0
    queue = build_queue(args.first, args.only, args.modes, force=args.force)
    breaker = CircuitBreaker(RUNS, args.workers)
    log(f"queue starting with {args.workers} workers, {len(queue)} items (first {args.first}); "
        f"bench={os.environ.get('DEEP_BENCH_BIN')}")
    for item in queue:
        log(f"QUEUED {item[0]} ({item[1]})")
    run_queue(queue, args.workers, breaker)
    log("QUEUE_DONE")
    for rp in sorted(RUNS.glob("*/result.json")):
        try:
            r = json.loads(rp.read_text(encoding="utf-8"))
        except Exception:
            continue
        print(f"SUMMARY {rp.parent.name} resolved={r.get('resolved')} "
              f"reward={r.get('reward')} patch={r.get('patch_bytes')}", flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
