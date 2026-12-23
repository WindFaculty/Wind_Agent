"""LiveCodeBench v6 and IFBench: bare-model arm, grading and paired report.

Usage (venv with the IFBench dependencies):
  python -I fw.py run    [--set lcb ifb] [--parallel 4] [--probe] [--limit N]
  python -I fw.py grade  [--branch bare] [--set lcb ifb]
  python -I fw.py report [--branch bare [windagent]]
  python -I fw.py quota

FW_HOME (default D:/data/fast-worker) holds data/, ifbench-src/, runs/, grades/ (IFBench) and grades-lcb-<grader id>/.
The OpenRouter key is read from Windows Credential Manager and is never printed or stored.
"""
from __future__ import annotations

import argparse
import concurrent.futures
import http.client
import json
import os
import random
import sys
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent)]

import ifb  # noqa: E402
import lcb  # noqa: E402
from direct_agent import key_for  # noqa: E402

API = "https://openrouter.ai/api/v1"
MODEL = "recursive/flint-v1.1:free"  # the only model this tool may call
MAX_TOKENS = 32768
IDLE_TIMEOUT = 900  # no bytes from the provider for 15 minutes
# The free route streams about 20 tokens/s, so MAX_TOKENS alone takes about 27 minutes.
CALL_DEADLINE = 2700
QUOTA_FLOOR = 20
ATTEMPTS = 4
SETS = ("lcb", "ifb")
SMALL_WINDOW = 131_072


def home() -> Path:
    return Path(os.environ.get("FW_HOME", "D:/data/fast-worker"))


def load_set(name: str) -> dict[str, dict]:
    if name == "lcb":
        return lcb.load(home() / "data")
    if name == "ifb":
        return ifb.load(home() / "ifbench-src")
    with open(home() / "data" / "dev" / f"{name}.jsonl", encoding="utf-8") as f:
        rows = [json.loads(line) for line in f if line.strip()]
    return {str(r["question_id" if name == "lcb-dev" else "key"]): r for r in rows}


def set_names(a) -> list[str]:
    """Development sets live beside the test sets under their own names."""
    return [n + ("-dev" if a.data == "dev" else "") for n in a.set]


def write_json(path: Path, data: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(path.name + f".{os.getpid()}.{threading.get_ident()}.tmp")
    tmp.write_text(json.dumps(data, ensure_ascii=False, indent=1), encoding="utf-8")
    os.replace(tmp, path)


def read_json(path: Path) -> dict | None:
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None


def done(path: Path) -> bool:
    d = read_json(path)
    return bool(d) and d.get("status") == "done"


class Infra(Exception):
    """A failure that says nothing about the model: retried, never graded."""

    def __init__(self, message: str, status: int | None = None, retry_after: float | None = None):
        super().__init__(message)
        self.status, self.retry_after = status, retry_after

    @property
    def daily(self) -> bool:
        return "free-models-per-day" in str(self)


def quota_remaining(key: str) -> int:
    req = urllib.request.Request(f"{API}/key", headers={"Authorization": "Bearer " + key})
    with urllib.request.urlopen(req, timeout=60) as r:
        return int(json.load(r)["data"]["free_model_daily_requests"]["remaining"])


def chat(key: str, messages: list[dict], temperature: float | None) -> dict:
    """One streamed completion."""
    body = {"model": MODEL, "messages": messages, "max_tokens": MAX_TOKENS, "stream": True,
            "usage": {"include": True}}
    if temperature is not None:
        body["temperature"] = temperature
    req = urllib.request.Request(f"{API}/chat/completions", data=json.dumps(body).encode(),
                                 headers={"Authorization": "Bearer " + key, "Content-Type": "application/json"})
    start = time.monotonic()
    content, reasoning_chars, finish, usage, meta = [], 0, None, {}, {}
    try:
        with urllib.request.urlopen(req, timeout=IDLE_TIMEOUT) as r:
            for raw in r:
                if time.monotonic() - start > CALL_DEADLINE:
                    raise Infra("call exceeded 45 minutes")
                line = raw.decode("utf-8", "replace").strip()
                if not line.startswith("data:"):
                    continue
                payload = line[5:].strip()
                if payload == "[DONE]":
                    break
                chunk = json.loads(payload)
                if err := chunk.get("error"):
                    raise Infra(f"stream error: {str(err)[:300]}", err.get("code") if isinstance(err, dict) else None)
                meta.update({k: chunk[k] for k in ("model", "provider") if chunk.get(k)})
                if chunk.get("usage"):
                    usage = chunk["usage"]
                for choice in chunk.get("choices") or []:
                    delta = choice.get("delta") or {}
                    content.append(delta.get("content") or "")
                    reasoning_chars += len(delta.get("reasoning") or "")
                    finish = choice.get("finish_reason") or finish
    except urllib.error.HTTPError as e:
        after = e.headers.get("Retry-After")
        raise Infra(f"HTTP {e.code}: {e.read()[:300].decode('utf-8', 'replace')}", e.code,
                    float(after) if after and after.isdigit() else None) from None
    except (OSError, ValueError, http.client.HTTPException) as e:
        raise Infra(f"connection: {type(e).__name__}: {str(e)[:200]}") from None
    if finish is None or finish == "error":
        raise Infra(f"stream ended with finish_reason={finish}")
    return {"answer": "".join(content), "finish_reason": finish, "usage": usage,
            "reasoning_chars": reasoning_chars, "model": meta.get("model"), "provider": meta.get("provider"),
            "elapsed_secs": round(time.monotonic() - start, 1)}


class Limiter:
    """Concurrency gate that shrinks on 429 and grows back slowly."""

    def __init__(self, limit: int):
        self.max = self.limit = limit
        self.active = self.streak = 0
        self.cond = threading.Condition()

    def __enter__(self):
        with self.cond:
            while self.active >= self.limit:
                self.cond.wait()
            self.active += 1

    def __exit__(self, *_):
        with self.cond:
            self.active -= 1
            self.cond.notify_all()

    def throttled(self):
        with self.cond:
            self.limit, self.streak = max(1, self.limit - 1), 0
            print(f"429: parallel -> {self.limit}", flush=True)

    def succeeded(self):
        with self.cond:
            self.streak += 1
            if self.streak >= 20 and self.limit < self.max:
                self.limit, self.streak = self.limit + 1, 0
                self.cond.notify_all()


class Runner:
    def __init__(self, key: str, parallel: int, temperature: float | None, branch: str):
        self.key, self.temperature, self.branch = key, temperature, branch
        self.limiter = Limiter(parallel)
        self.stop = threading.Event()

    def path(self, name: str, pid: str) -> Path:
        return home() / "runs" / self.branch / name / f"{pid}.json"

    def quota_ok(self) -> bool:
        try:
            left = quota_remaining(self.key)
        except Exception as e:  # the key endpoint being down must not be read as "quota left"
            print(f"quota check failed: {type(e).__name__}", flush=True)
            time.sleep(30)
            return False
        if left < QUOTA_FLOOR:
            print(f"STOP: {left} free requests left today", flush=True)
            self.stop.set()
            return False
        return True

    def one(self, name: str, pid: str, row: dict) -> dict | None:
        msgs = lcb.messages(row) if name.startswith("lcb") else ifb.messages(row)
        errors = []
        with self.limiter:
            for attempt in range(ATTEMPTS):
                if self.stop.is_set():
                    return None
                if not self.quota_ok():
                    continue
                try:
                    out = chat(self.key, msgs, self.temperature)
                except Infra as e:
                    message = str(e).replace(self.key, "***")
                    errors.append(message)
                    print(f"{name}/{pid} infra (attempt {attempt + 1}): {message[:200]}", flush=True)
                    if e.daily:
                        self.stop.set()
                        break
                    if e.status == 429:
                        self.limiter.throttled()
                    time.sleep(e.retry_after or min(120, 15 * 2 ** attempt))
                    continue
                self.limiter.succeeded()
                result = {"id": pid, "set": name, "branch": self.branch, "status": "done",
                          "temperature": self.temperature, "max_tokens": MAX_TOKENS, "calls": 1,
                          "attempts": attempt + 1, "infra_errors": errors, **out}
                write_json(self.path(name, pid), result)
                u = out["usage"]
                print(f"{name}/{pid} done finish={out['finish_reason']} out={u.get('completion_tokens')} "
                      f"secs={out['elapsed_secs']} provider={out['provider']}", flush=True)
                return result
        if errors:
            write_json(self.path(name, pid), {"id": pid, "set": name, "branch": self.branch, "status": "infra",
                                              "infra_errors": errors})
        return None


def pending(runner: Runner, sets, limit: int | None) -> list[tuple]:
    out = []
    for name in sets:
        rows = load_set(name)
        todo = [(name, pid, row) for pid, row in rows.items() if not done(runner.path(name, pid))]
        out += todo[:limit] if limit else todo
        print(f"{name}: {len(rows)} problems, {len(todo)} pending", flush=True)
    return out


def probe(runner: Runner, todo: list[tuple]) -> list[tuple]:
    """Measures throughput at 1, 2 and 4 on real tasks; their results are kept."""
    report = []
    for level in (1, 2, 4):
        batch, todo = todo[:level], todo[level:]
        if not batch:
            break
        start = time.monotonic()
        with concurrent.futures.ThreadPoolExecutor(level) as pool:
            results = [r for r in pool.map(lambda t: runner.one(*t), batch) if r]
        wall = time.monotonic() - start
        tokens = sum(r["usage"].get("completion_tokens") or 0 for r in results)
        row = {"parallel": level, "ok": len(results), "of": len(batch), "wall_secs": round(wall, 1),
               "output_tokens": tokens, "tokens_per_sec": round(tokens / wall, 1) if wall else 0,
               "tasks": [f"{n}/{p}" for n, p, _ in batch]}
        report.append(row)
        print("probe " + json.dumps(row), flush=True)
    write_json(home() / "runs" / runner.branch / "probe.json", {"levels": report})
    return todo


def cmd_run(a) -> int:
    runner = Runner(key_for("openrouter"), a.parallel, a.temperature, a.branch)
    print(f"pid={os.getpid()} model={MODEL} temperature={a.temperature} max_tokens={MAX_TOKENS}", flush=True)
    todo = pending(runner, set_names(a), a.limit)
    if a.probe:
        # Short IFBench answers first, so the probe finishes quickly.
        todo = probe(runner, sorted(todo, key=lambda t: not t[0].startswith("ifb")))
    with concurrent.futures.ThreadPoolExecutor(a.parallel) as pool:
        list(pool.map(lambda t: runner.one(*t), todo))
    missing = {n: sum(not done(runner.path(n, p)) for p in load_set(n)) for n in set_names(a)}
    print(f"finished; still missing {missing}; stopped_for_quota={runner.stop.is_set()}", flush=True)
    return 0 if not any(missing.values()) else 2


def grade_dir(branch: str, name: str) -> Path:
    """LiveCodeBench grades live under the grader's id; older ones stay where they were written."""
    root = f"grades-lcb-{lcb.grader()['id']}" if name.startswith("lcb") else "grades"
    return home() / root / branch / name


def grade_one(branch: str, name: str, pid: str, row: dict) -> dict | None:
    run = read_json(home() / "runs" / branch / name / f"{pid}.json")
    if not run or run.get("status") != "done":
        return None
    target = grade_dir(branch, name) / f"{pid}.json"
    if old := read_json(target):
        return old
    if name.startswith("lcb"):
        # The WindAgent arm supplies the file it wrote as "code"; the bare arm supplies a chat answer.
        code = run["code"] if "code" in run else lcb.extract_code(run.get("answer") or "")
        result = lcb.grade(row, code)
    else:
        result = ifb.grade(home() / "ifbench-src", row, run.get("answer") or "")
    write_json(target, {"id": pid, **result})
    return result


def cmd_grade(a) -> int:
    if "lcb" in a.set:
        info = lcb.grader()
        wrong = [f"{name} {version} (it has {info['packages'].get(name)})" for name, version in lcb.PACKAGES.items()
                 if info["packages"].get(name) != version]
        if wrong:
            raise SystemExit("the grading interpreter needs " + ", ".join(wrong))
        write_json(home() / f"grades-lcb-{info['id']}" / "grader.json", info)
        packages = ", ".join(f"{name} {version}" for name, version in info["packages"].items())
        print(f"LiveCodeBench grader {info['id']}: python {info['python']}, {packages}", flush=True)
    for branch in a.branch:
        for name in set_names(a):
            rows = load_set(name)
            # IFBench's verifiers share module state, so they run one at a time.
            workers = a.parallel if name.startswith("lcb") else 1
            with concurrent.futures.ThreadPoolExecutor(workers) as pool:
                futures = {pool.submit(grade_one, branch, name, p, r): p for p, r in rows.items()}
                graded = []
                for f in concurrent.futures.as_completed(futures):
                    if (g := f.result()) is not None:
                        graded.append(g)
                        print(f"{branch}/{name}/{futures[f]} passed={g['passed']} {g.get('reason', '')}", flush=True)
            print(f"{branch}/{name}: passed {sum(g['passed'] for g in graded)} of {len(graded)} graded "
                  f"({len(rows) - len(graded)} not run)", flush=True)
    return 0


def bootstrap_ci(diffs: list[int], seed: int = 20261222, rounds: int = 10000) -> tuple[float, float]:
    rng, n = random.Random(seed), len(diffs)
    means = sorted(sum(rng.choices(diffs, k=n)) / n for _ in range(rounds))
    return means[int(rounds * 0.025)], means[int(rounds * 0.975) - 1]


def collect(branch: str, name: str, ids) -> dict:
    out = {}
    for pid in ids:
        run = read_json(home() / "runs" / branch / name / f"{pid}.json")
        grade = read_json(grade_dir(branch, name) / f"{pid}.json")
        if run and run.get("status") == "done" and grade:
            out[pid] = (run, grade)
    return out


def unreviewed(data: dict, accepted: set[str]) -> list[str]:
    return [pid for pid, (run, _) in data.items() if run.get("tainted") and pid not in accepted]


def summary(branch: str, data: dict, total: int, name: str, accepted: set[str]) -> None:
    missing = total - len(data)
    n = len(data) or 1
    usage = [r.get("usage") or {} for r, _ in data.values()]
    print(f"  {branch}: {len(data)}/{total} graded, missing (infra or not run) {missing}")
    print(f"    per task: calls {sum(r.get('calls', 1) for r, _ in data.values()) / n:.2f}, "
          f"prompt tokens {sum(u.get('prompt_tokens') or 0 for u in usage) / n:.0f}, "
          f"output tokens {sum(u.get('completion_tokens') or 0 for u in usage) / n:.0f}, "
          f"finish=length {sum(r.get('finish_reason') == 'length' for r, _ in data.values())}")
    peaks = [r.get("peak_context") or (r.get("usage") or {}).get("prompt_tokens", 0)
             + (r.get("usage") or {}).get("completion_tokens", 0) for r, _ in data.values()]
    print(f"    context: highest {max(peaks, default=0)}, problems above {SMALL_WINDOW}: "
          f"{sum(p > SMALL_WINDOW for p in peaks)}, compactions "
          f"{sum(r.get('compactions', 0) for r, _ in data.values())}")
    pending_review = unreviewed(data, accepted)
    if reviewed := [p for p, (r, _) in data.items() if r.get("tainted") and p in accepted]:
        print(f"    tainted runs accepted after review: {' '.join(reviewed)}")
    if name.startswith("lcb"):
        reasons = {}
        for _, g in data.values():
            reasons[g["reason"]] = reasons.get(g["reason"], 0) + 1
        print(f"    verdicts: {reasons}")
    if missing:
        print("    score: withheld until every problem is graded")
    elif pending_review:
        print(f"    score: withheld, {len(pending_review)} runs mention benchmark files; read their logs, then "
              f"--accept-tainted {' '.join(pending_review)}")
    elif name.startswith("ifb"):
        print(f"    score: loose (main) {sum(g['passed'] for _, g in data.values()) / total:.4f}, "
              f"strict {sum(g['strict'] for _, g in data.values()) / total:.4f}")
    else:
        print(f"    score: {sum(g['passed'] for _, g in data.values()) / total:.4f}")


def cmd_report(a) -> int:
    for name in set_names(a):
        rows = load_set(name)
        print(f"== {name} ({len(rows)})")
        data = {b: collect(b, name, rows) for b in a.branch}
        for b in a.branch:
            summary(b, data[b], len(rows), name, set(a.accept_tainted))
        if len(a.branch) != 2:
            continue
        base, other = a.branch
        both = [p for p in rows if p in data[base] and p in data[other]]
        if len(both) < len(rows):
            print(f"  paired: withheld, only {len(both)}/{len(rows)} problems have both arms")
            continue
        if any(unreviewed(data[b], set(a.accept_tainted)) for b in a.branch):
            print("  paired: withheld until the tainted runs are reviewed")
            continue
        for key in ("passed", "strict") if name.startswith("ifb") else ("passed",):
            diffs = [int(data[other][p][1][key]) - int(data[base][p][1][key]) for p in both]
            low, high = bootstrap_ci(diffs)
            label = {"passed": "loose" if name.startswith("ifb") else "pass", "strict": "strict"}[key]
            print(f"  paired {label}: {other} - {base} = {sum(diffs) / len(diffs):+.4f} "
                  f"(95% CI {low:+.4f} .. {high:+.4f}); only {other} right {diffs.count(1)}, "
                  f"only {base} right {diffs.count(-1)}")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("command", choices=["run", "build", "agent", "grade", "report", "quota"])
    ap.add_argument("--set", nargs="+", choices=SETS, default=list(SETS))
    ap.add_argument("--branch", nargs="+", default=["bare"])
    ap.add_argument("--parallel", type=int, help="default 4 for run and grade, 2 for agent")
    # Default: test for the bare arm, the development set for the WindAgent arm.
    ap.add_argument("--data", choices=["dev", "test"])
    ap.add_argument("--binary", help="bench_fastworker test executable (agent)")
    ap.add_argument("--timeout", type=int, default=3600, help="seconds per task (agent)")
    ap.add_argument("--worker", action="store_true", help="agent: run through a real orchestration worker")
    # Default: not sent, like a WindAgent session without WINDAGENT_TEMPERATURE.
    ap.add_argument("--temperature", type=float, default=None)
    ap.add_argument("--probe", action="store_true")
    ap.add_argument("--accept-tainted", nargs="+", default=[], metavar="ID", help="report: reviewed runs")
    ap.add_argument("--limit", type=int)
    a = ap.parse_args()
    a.data = a.data or ("dev" if a.command == "agent" else "test")
    a.parallel = a.parallel or (2 if a.command == "agent" else 4)
    if a.command == "quota":
        print(quota_remaining(key_for("openrouter")))
        return 0
    if a.command == "run":
        if a.branch != ["bare"]:
            ap.error("run only produces the bare arm")
        a.branch = "bare"
        return cmd_run(a)
    if a.command == "build":
        sys.modules.setdefault("fw", sys.modules[__name__])
        import agent
        print(agent.build())
        return 0
    if a.command == "agent":
        if len(a.branch) != 1 or a.branch[0] == "bare":
            ap.error("agent needs one --branch name per configuration, such as windagent-v1")
        a.branch = a.branch[0]
        sys.modules.setdefault("fw", sys.modules[__name__])
        import agent
        return agent.run(a)
    return cmd_grade(a) if a.command == "grade" else cmd_report(a)


if __name__ == "__main__":
    raise SystemExit(main())
