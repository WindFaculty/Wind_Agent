"""Code-understanding benchmark: does the agent answer better or cheaper with `code_graph`?

  python -I cg.py run    --binary <bench_fastworker-*.exe> --repo <clean checkout> [--runs 3] [--limit N]
                         [--groups A B C] [--split dev|held_out|all] [--semantic-cache semantic.json]
  python -I cg.py report [--split ...]
  python -I cg.py plan   # what is left to run

A: current tools. B: A + code_graph. C: B + decision model. Safe to stop and start again: a run is
one file under CG_HOME/runs and only `done` runs count. Infrastructure failures are run again.
"""
from __future__ import annotations

import argparse
import json
import os
import random
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE.parent / "fastworker"), str(HERE.parent)]

import agent as fwagent  # noqa: E402
import fw  # noqa: E402
from proxy import Proxy, is_infra  # noqa: E402

GROUPS = {"A": "off", "B": "tool", "C": "decide"}
BASE_COMMIT = "8f5d33b4"
RULE = """

Chỉ đọc mã, không sửa tệp, không chạy build hay test. Đường dẫn dùng dấu `/`, tính từ gốc repo.
Dòng cuối cùng của câu trả lời phải là đúng một dòng JSON, không bọc trong khối mã:
{"answer": ["..."]}"""


def home() -> Path:
    return Path(os.environ.get("CG_HOME", "D:/data/agent-research/code-intel/bench"))


def tasks(split: str) -> list[dict]:
    rows = json.loads((HERE / "tasks.json").read_text(encoding="utf-8"))
    return [t for t in rows if split == "all" or t["held_out"] == (split == "held_out")]


def normal(item: str) -> str:
    item = item.strip().strip("`").replace("\\", "/").replace("::", ".")
    item = re.sub(r"\(.*\)$", "", item)
    return item.removeprefix("./")


def parse_answer(text: str) -> list[str] | None:
    """The last `{"answer": [...]}` object of the reply."""
    for match in reversed(list(re.finditer(r'\{\s*"answer"\s*:', text or ""))):
        try:
            value, _ = json.JSONDecoder().raw_decode(text[match.start():])
        except ValueError:
            continue
        if isinstance(value.get("answer"), list):
            return [normal(str(x)) for x in value["answer"]]
    return None


def grade(task: dict, text: str) -> dict:
    """Exact set match. An answer without the owner still matches when that is unambiguous."""
    given = parse_answer(text)
    want = [normal(a) for a in task["answer"]]
    if given is None:
        return {"correct": False, "precision": 0.0, "recall": 0.0, "parsed": False}

    def bare(item: str) -> str:
        path, _, name = item.partition("#")
        return f"{path}#{name.rsplit('.', 1)[-1]}" if name else path

    counts = {b: [bare(w) for w in want].count(b) for b in map(bare, want)}
    hit = set()
    wrong = 0
    for item in dict.fromkeys(given):
        if item in want:
            hit.add(item)
        elif "." not in item.partition("#")[2] and counts.get(bare(item)) == 1:
            hit.add(next(w for w in want if bare(w) == bare(item)))
        else:
            wrong += 1
    precision = len(hit) / (len(hit) + wrong) if hit or wrong else 0.0
    recall = len(hit) / len(want)
    return {"correct": recall == 1 and wrong == 0, "precision": precision, "recall": recall, "parsed": True}


def result_path(group: str, task_id: str, run: int) -> Path:
    return home() / "runs" / group / f"{task_id}.{run}.json"


def schedule(a) -> list[tuple[str, dict, int]]:
    """Task by task, with the groups in a different order each time, so that a change of the free
    route over the days hits all groups alike."""
    rng = random.Random(20261223)
    out = []
    for run in range(1, a.runs + 1):
        rows = tasks(a.split)
        rng.shuffle(rows)
        for task in rows:
            groups = list(GROUPS)
            rng.shuffle(groups)
            out += [(g, task, run) for g in groups if g in a.groups]
    return [(g, t, r) for g, t, r in out if not fw.done(result_path(g, t["id"], r))]


def repo_state(repo: Path) -> str:
    git = lambda *args: subprocess.run(["git", *args], cwd=repo, capture_output=True, text=True,  # noqa: E731
                                       encoding="utf-8", check=True).stdout.strip()
    head, dirty = git("rev-parse", "--short=8", "HEAD"), git("status", "--porcelain")
    return head + ("+dirty" if dirty else "")


def tool_counts(out: Path) -> dict:
    counts: dict[str, int] = {}
    for path in (out / "sessions").glob("*.jsonl"):
        for name in re.findall(r'"tool":"([a-z_]+)"', path.read_text(encoding="utf-8", errors="replace")):
            counts[name] = counts.get(name, 0) + 1
    return counts


def one(a, key: str, binary: Path, group: str, task: dict, run: int) -> str:
    with tempfile.TemporaryDirectory(prefix="wa-cg-", ignore_cleanup_errors=True) as tmp:
        tmp = Path(tmp)
        out = tmp / "out"
        (tmp / "prompt.txt").write_text(task["question"] + RULE, encoding="utf-8")
        env = {"FWB_WS": str(a.repo), "FWB_PROMPT_FILE": str(tmp / "prompt.txt"), "FWB_OUT": str(out),
               "FWB_TIMEOUT_SECS": str(a.timeout), "WINDAGENT_CODE_GRAPH": GROUPS[group]}
        if a.semantic_cache:
            env["FWB_SEMANTIC_CACHE"] = str(a.semantic_cache.resolve(strict=True))
        with Proxy(key, fw.MODEL, quota=lambda: fw.quota_remaining(key)) as proxy:
            env["FWB_BASE"] = proxy.url
            process = subprocess.Popen([str(binary), fwagent.TEST, "--exact", "--ignored", "--nocapture"], cwd=tmp,
                                       env=fwagent.child_env(env), stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                       creationflags=0x08000000)
            try:
                log, _ = process.communicate(timeout=a.timeout + 300)
            except subprocess.TimeoutExpired:
                subprocess.run(["taskkill", "/T", "/F", "/PID", str(process.pid)], capture_output=True)
                log, _ = process.communicate(timeout=60)
            calls = list(proxy.calls)
        windagent = fw.read_json(out / "windagent.json")
        status = fwagent.classify(windagent, calls)
        usage, peak = fwagent.usage_of(calls)
        answer = (windagent or {}).get("answer") or ""
        result = {"id": task["id"], "kind": task["kind"], "group": group, "run": run, "status": status,
                  "calls": sum(bool(c.get("sent")) for c in calls), "usage": usage,
                  "tokens": usage["prompt_tokens"] + usage["completion_tokens"], "peak_context": peak,
                  "elapsed_secs": (windagent or {}).get("elapsed_secs"), "tools": tool_counts(out),
                  "turn_state": (windagent or {}).get("turn", {}).get("state"), "answer": answer,
                  "infra_errors": [c["error"] for c in calls if is_infra(c)][-3:]}
        keep = result_path(group, task["id"], run).with_suffix(".out")
        if out.is_dir():
            shutil.copytree(out, keep, dirs_exist_ok=True)
        keep.mkdir(parents=True, exist_ok=True)
        text = log.decode("utf-8", "replace")[-20000:].replace(key, "***")
        (keep / "runner.log").write_text(text, encoding="utf-8")
        fw.write_json(result_path(group, task["id"], run), result)
        verdict = grade(task, answer) if status == "done" else {}
        print(f"{group} {task['id']}.{run} {status} correct={verdict.get('correct')} calls={result['calls']} "
              f"tokens={result['tokens']} secs={result['elapsed_secs']}", flush=True)
        return status


def cmd_run(a) -> int:
    binary = Path(a.binary).resolve(strict=True)
    a.repo = Path(a.repo).resolve(strict=True)
    pins = {"binary": fwagent.file_hash(binary), "host": fwagent.file_hash(fwagent.host_exe(binary)),
            "model": fw.MODEL, "timeout": a.timeout, "repo": BASE_COMMIT,
            "tasks": fwagent.sha256((HERE / "tasks.json").read_bytes()),
            "semantic_cache": fwagent.file_hash(a.semantic_cache) if a.semantic_cache else None}
    config = home() / "config.json"
    if (old := fw.read_json(config)) and old != pins:
        raise SystemExit(f"{config} pins another configuration; use another CG_HOME")
    fw.write_json(config, pins)
    key = fw.key_for("openrouter")
    todo = schedule(a)[: a.limit]
    print(f"pid={os.getpid()} todo={len(todo)}", flush=True)
    failures = 0
    for group, task, run in todo:
        if (left := fw.quota_remaining(key)) < fw.QUOTA_FLOOR + a.headroom:
            print(f"STOP: {left} free requests left today", flush=True)
            return 3
        if (state := repo_state(a.repo)) != BASE_COMMIT:
            raise SystemExit(f"STOP: {a.repo} is {state}, expected clean {BASE_COMMIT}")
        failures = failures + 1 if one(a, key, binary, group, task, run) == "infra" else 0
        if failures >= 5:
            print("STOP: five infrastructure failures in a row", flush=True)
            return 4
    return 0


def cmd_plan(a) -> int:
    todo = schedule(a)
    print({g: sum(x[0] == g for x in todo) for g in a.groups}, "runs left")
    return 0


def cmd_report(a) -> int:
    rows = {t["id"]: t for t in tasks(a.split)}
    data: dict[str, dict[str, list[dict]]] = {g: {} for g in a.groups}
    for group in a.groups:
        for task_id, task in rows.items():
            for run in range(1, a.runs + 1):
                result = fw.read_json(result_path(group, task_id, run))
                if result and result["status"] == "done":
                    data[group].setdefault(task_id, []).append({**result, **grade(task, result["answer"])})
    shared = [t for t in rows if all(t in data[g] for g in a.groups)]
    print(f"split={a.split}: {len(shared)}/{len(rows)} tasks with results in every group")
    for group in a.groups:
        runs = [r for t in shared for r in data[group][t]]
        if not runs:
            continue
        med = lambda key: statistics.median(r[key] or 0 for r in runs)  # noqa: E731
        print(f"{group}: runs={len(runs)} correct={sum(r['correct'] for r in runs) / len(runs):.1%} "
              f"recall={statistics.mean(r['recall'] for r in runs):.2f} "
              f"precision={statistics.mean(r['precision'] for r in runs):.2f} "
              f"tokens~{med('tokens'):.0f} calls~{med('calls')} secs~{med('elapsed_secs'):.0f} "
              f"used_tool={sum('code_graph' in r['tools'] for r in runs)}")
    if "A" in a.groups:
        rate = lambda g, t: statistics.mean(r["correct"] for r in data[g][t])  # noqa: E731
        cost = lambda g, t: statistics.median(r["tokens"] for r in data[g][t])  # noqa: E731
        for group in a.groups[1:]:
            if not shared:
                continue
            delta = [rate(group, t) - rate("A", t) for t in shared]
            low, high = fw.bootstrap_ci(delta)
            saved = statistics.median(1 - cost(group, t) / max(1, cost("A", t)) for t in shared)
            print(f"{group} vs A: correct {statistics.mean(delta):+.1%} (95% CI {low:+.1%}..{high:+.1%}), "
                  f"median token saving per task {saved:+.1%}")
            for t, d in zip(shared, delta):
                if d < 0:
                    print(f"  LOST {t} {rows[t]['kind']}: {rate('A', t):.2f} -> {rate(group, t):.2f}")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("command", choices=("run", "report", "plan"))
    parser.add_argument("--binary")
    parser.add_argument("--repo")
    parser.add_argument("--semantic-cache", type=Path)
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--limit", type=int)
    parser.add_argument("--timeout", type=int, default=900)
    parser.add_argument("--headroom", type=int, default=30)
    parser.add_argument("--groups", nargs="+", choices=list(GROUPS), default=list(GROUPS))
    parser.add_argument("--split", choices=("dev", "held_out", "all"), default="all")
    a = parser.parse_args()
    return {"run": cmd_run, "report": cmd_report, "plan": cmd_plan}[a.command](a)


if __name__ == "__main__":
    sys.exit(main())
