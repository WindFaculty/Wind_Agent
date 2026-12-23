"""Code-understanding benchmark: does the agent answer better or cheaper with `code_graph`?

  python -I cg.py run    --binary <bench_fastworker-*.exe> --repo <clean checkout> [--limit N]
                         [--groups A B] [--split dev|held_out|all] [--semantic-cache semantic.json]
                         [--model gemini-3.5-flash-lite|gemini-3.1-flash-lite|hy4-flash] [--daily N]
                         [--shard I/N] [--budget USD]
  python -I cg.py report [--split ...]
  python -I cg.py plan   # what is left to run

A: current tools. B: A + code_graph. C: B + decision model, optional with --groups C; it needs a
browser decision model configured (browser.driver_decision or Ollama nimble), which the benchmark
profile does not provide, so C is not run by default. Safe to stop and start again: a run is one
file under CG_HOME/runs and only `done` runs count. Infrastructure failures are run again.

Two free models share the three runs of every task (`model_of`). All groups of one run use the same
model, so a model difference never looks like a group difference. One process per model may run at
the same time. The paid HY4 takes every run by itself in a CG_HOME of its own; --shard splits its
tasks over processes.

Limitation: this task set only measures code Q&A (listing symbols/paths); it does not measure editing
code.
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
from datetime import datetime, timedelta, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent / "fastworker"), str(HERE.parent)]

import agent as fwagent  # noqa: E402
import fw  # noqa: E402
from bridge import DAY_LIMIT, GEMINI, MAX_CALLS, OPENCODE_GO, Bridge, Pacer  # noqa: E402
from proxy import Proxy, is_infra  # noqa: E402

GROUPS = {"A": "off", "B": "tool", "C": "decide"}
BASE_COMMIT = "8f5d33b4"
MODELS = ("gemini-3.5-flash-lite", "gemini-3.1-flash-lite")
HY4 = "hy4-flash"
RUNS = 3
DAILY = 500  # free requests per model
DAY_STARTS = timedelta(hours=8)  # the quota day starts at 08:00 UTC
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
    item = item.strip().strip("`").strip().replace("\\", "/").replace("::", ".")
    item = re.sub(r"\s*#[ \t]*", "#", item)
    item = re.sub(r"\s*\([^)]*\)\s*$", "", item).strip()
    path, sep, name = item.partition("#")
    path = re.sub(r":\d+(?:-\d+)?$", "", path).strip()
    name = re.sub(r":\d+(?:-\d+)?$", "", name).strip()
    item = f"{path}#{name}" if sep else path
    return item.removeprefix("./").lstrip("/").strip()


def parse_answer(text: str) -> list[str] | None:
    """The last `{"answer": [...]}` object of the reply; a malformed last object is unreadable."""
    matches = list(re.finditer(r'\{\s*"answer"\s*:', text or ""))
    if not matches:
        return None
    try:
        value, _ = json.JSONDecoder().raw_decode(text[matches[-1].start():])
    except ValueError:
        return None
    if not isinstance(value, dict) or not isinstance(value.get("answer"), list):
        return None
    return [normal(str(x)) for x in value["answer"]]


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


def models(a) -> tuple[str, ...]:
    return (HY4,) if a.model == HY4 else MODELS


def model_of(task_id: str, run: int) -> str:
    """Runs 1 and 2 have a model each; run 3 alternates over the tasks, so both get the same work."""
    if run < 3:
        return MODELS[run - 1]
    return MODELS[[t["id"] for t in tasks("all")].index(task_id) % 2]


def quota_day(at: datetime) -> str:
    return (at - DAY_STARTS).date().isoformat()


def used_today(model: str) -> int:
    """Calls this benchmark sent to the model in its quota day, failed runs included."""
    path = home() / "calls.jsonl"
    rows = [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()] if path.exists() else []
    today = quota_day(datetime.now(timezone.utc))
    return sum(r["calls"] for r in rows
               if r["model"] == model and quota_day(datetime.fromisoformat(r["at"])) == today)


def spent() -> float:
    path = home() / "calls.jsonl"
    rows = path.read_text(encoding="utf-8").splitlines() if path.exists() else []
    return sum(json.loads(line).get("cost") or 0 for line in rows)


def count_calls(model: str, calls: int, cost: float = 0) -> None:
    row = {"at": datetime.now(timezone.utc).isoformat(timespec="seconds"), "model": model, "calls": calls,
           "cost": round(cost, 6)}
    with open(home() / "calls.jsonl", "a", encoding="utf-8") as f:
        f.write(json.dumps(row) + "\n")


def schedule(a) -> list[tuple[str, dict, int]]:
    """Task by task, with the groups in a different order each time, so that a change of the free
    route over the days hits all groups alike."""
    rng = random.Random(20261223)
    out = []
    for run in range(1, RUNS + 1):
        rows = tasks(a.split)
        rng.shuffle(rows)
        for task in rows:
            groups = list(GROUPS)
            rng.shuffle(groups)
            if a.model == HY4 or a.model == model_of(task["id"], run):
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
        for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
            # The same call is also named by its message and by its result.
            if '"type":"tool_call"' in line and (name := re.search(r'"tool":"([a-z_]+)"', line)):
                counts[name[1]] = counts.get(name[1], 0) + 1
    return counts


CODEGRAPH_ACTIONS = ("search", "inspect", "neighbors", "flow", "impact")
# `render()` in crates/agent/src/tools/code_graph.rs starts a search result with this line.
SEARCH_HEADER = re.compile(r"(\d+) matches, showing (\d+), index ([^\n<]*)")


def _tool_args(raw) -> dict | None:
    if isinstance(raw, dict):
        return raw
    if not isinstance(raw, str):
        return None
    try:
        value = json.loads(raw)
    except ValueError:
        return None
    return value if isinstance(value, dict) else None


def code_graph_metrics(out: Path, group: str) -> dict:
    """Per-run code_graph action counts and how often a search result is long enough for C's rank step.

    The session JSONL stores full items in `item_completed` (assistant tool_calls + tool_result text).
    C's `rank()` runs only for action `search`, cursor 0, a non-empty `intent` argument from the model,
    and more than DECIDE_ABOVE (= 5) visible hits (crates/agent/src/tools/code_graph.rs).
    `search_long` counts definite long results (rendered header says `showing >= 6`);
    `search_rank_eligible` additionally requires a non-empty intent in group C. `search_unclear` counts
    cases the log cannot decide (missing/unparseable result, or `showing <= 5` while total > 5), so
    nothing is guessed. If the log lacks full item data, metrics are None and `note` says why.
    """
    unavailable = {
        "actions": None, "search_long": None, "search_rank_eligible": None,
        "search_unclear": None, "search_with_cursor": None, "search_errors": None,
    }
    files = sorted((out / "sessions").glob("*.jsonl"))
    if not files:
        return {**unavailable, "note": "session log unavailable: no sessions/*.jsonl"}
    actions = {name: 0 for name in (*CODEGRAPH_ACTIONS, "other")}
    search_long = search_rank = search_cursor = search_unclear = search_errors = 0
    saw_events = False
    saw_full_items = False
    saw_previews = False
    preview_only = False
    for path in files:
        try:
            lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError:
            continue
        primary_items = False
        calls: list[dict] = []
        preview_calls: list[dict] = []
        pending: dict[str, list[dict]] = {}
        for line in lines:
            try:
                event = json.loads(line)
            except ValueError:
                continue
            if not isinstance(event, dict):
                continue
            kind = event.get("type")
            payload = event.get("payload")
            if not isinstance(payload, dict):
                continue
            if kind in ("item_completed", "tool_call", "tool_call_update"):
                saw_events = True
            if kind == "item_completed":
                item = payload.get("item")
                if not isinstance(item, dict):
                    continue
                primary_items = True
                item_kind = item.get("kind")
                if item_kind == "assistant_message":
                    for raw in item.get("tool_calls") or []:
                        if not isinstance(raw, dict):
                            continue
                        call = {"id": raw.get("tool_call_id"), "tool": raw.get("tool"),
                                "arguments": raw.get("arguments"), "result": None}
                        calls.append(call)
                        if call["id"] is not None:
                            pending.setdefault(str(call["id"]), []).append(call)
                elif item_kind == "tool_result":
                    cid = item.get("tool_call_id")
                    queue = pending.get(str(cid)) if cid is not None else None
                    if queue:
                        call = queue.pop(0)
                        call["result"] = {"text": item.get("text"), "is_error": bool(item.get("is_error"))}
            elif kind == "tool_call":
                saw_previews = True
                preview_calls.append({"id": payload.get("tool_call_id"), "tool": payload.get("tool"),
                                      "arguments": payload.get("args_preview"), "result": None})
            elif kind == "tool_call_update":
                cid = payload.get("tool_call_id")
                for call in reversed(preview_calls):
                    if call["id"] == cid and call["result"] is None:
                        call["result"] = {"text": payload.get("output_preview"), "is_error": False}
                        break
        saw_full_items |= primary_items
        file_calls = calls if calls else preview_calls
        if file_calls:
            preview_only |= not calls
        for call in file_calls:
            if call.get("tool") != "code_graph":
                continue
            args = _tool_args(call.get("arguments"))
            action = args.get("action") if isinstance(args, dict) else None
            if action not in CODEGRAPH_ACTIONS:
                actions["other"] += 1
                continue
            actions[action] += 1
            if action != "search":
                continue
            cursor = args.get("cursor") if isinstance(args, dict) else None
            start = cursor if isinstance(cursor, int) and not isinstance(cursor, bool) else 0
            if start != 0:
                search_cursor += 1
                continue
            result = call.get("result")
            if result is None:
                search_unclear += 1
                continue
            if result.get("is_error"):
                search_errors += 1
                continue
            match = SEARCH_HEADER.search(result.get("text") or "")
            if not match:
                search_unclear += 1
                continue
            total, shown = int(match.group(1)), int(match.group(2))
            intent = args.get("intent") if isinstance(args, dict) else None
            has_intent = isinstance(intent, str) and bool(intent.strip())
            if shown >= 6:
                search_long += 1
                if has_intent and GROUPS.get(group) == "decide":
                    search_rank += 1
            elif total > 5:
                search_unclear += 1
    if not saw_events:
        return {**unavailable, "note": "session log unavailable: no item/tool events in session JSONL"}
    if not saw_full_items and not saw_previews:
        return {**unavailable, "note": "session log unavailable: no full item data (older log format)"}
    notes = []
    if preview_only:
        notes.append("session log has only tool_call previews; search result lengths may be incomplete")
    if search_unclear:
        notes.append(f"{search_unclear} search result(s) could not be classified from the log")
    return {
        "actions": actions, "search_long": search_long, "search_rank_eligible": search_rank,
        "search_unclear": search_unclear, "search_with_cursor": search_cursor,
        "search_errors": search_errors, "note": "; ".join(notes) if notes else None,
    }


def one(a, key: str, binary: Path, group: str, task: dict, run: int) -> str:
    with tempfile.TemporaryDirectory(prefix="wa-cg-", ignore_cleanup_errors=True) as tmp:
        tmp = Path(tmp)
        out = tmp / "out"
        (tmp / "prompt.txt").write_text(task["question"] + RULE, encoding="utf-8")
        env = {"FWB_WS": str(a.repo), "FWB_PROMPT_FILE": str(tmp / "prompt.txt"), "FWB_OUT": str(out),
               "FWB_TIMEOUT_SECS": str(a.timeout), "WINDAGENT_CODE_GRAPH": GROUPS[group]}
        if a.semantic_cache:
            env["FWB_SEMANTIC_CACHE"] = str(a.semantic_cache.resolve(strict=True))
        # The host asks for its built-in model name; the bridge replaces it.
        upstream = OPENCODE_GO if a.model == HY4 else GEMINI
        with Bridge(a.model, a.pacer, upstream) as bridge, Proxy(key, fw.MODEL, bridge.url) as proxy:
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
        cg_metrics = code_graph_metrics(out, group)
        result = {"id": task["id"], "kind": task["kind"], "group": group, "run": run, "model": a.model,
                  "cost": bridge.cost, "status": status,
                  "calls": sum(bool(c.get("sent")) for c in calls), "usage": usage,
                  "tokens": usage["prompt_tokens"] + usage["completion_tokens"], "peak_context": peak,
                  "elapsed_secs": (windagent or {}).get("elapsed_secs"), "tools": tool_counts(out),
                  "code_graph_actions": cg_metrics["actions"],
                  "code_graph_search_long": cg_metrics["search_long"],
                  "code_graph_search_rank_eligible": cg_metrics["search_rank_eligible"],
                  "code_graph_search_unclear": cg_metrics["search_unclear"],
                  "code_graph_search_with_cursor": cg_metrics["search_with_cursor"],
                  "code_graph_search_errors": cg_metrics["search_errors"],
                  "code_graph_metrics_note": cg_metrics["note"],
                  "turn_state": (windagent or {}).get("turn", {}).get("state"), "answer": answer,
                  "infra_errors": [c["error"] for c in calls if is_infra(c)][-3:]}
        keep = result_path(group, task["id"], run).with_suffix(".out")
        if out.is_dir():
            shutil.copytree(out, keep, dirs_exist_ok=True)
        keep.mkdir(parents=True, exist_ok=True)
        text = log.decode("utf-8", "replace")[-20000:].replace(key, "***")
        (keep / "runner.log").write_text(text, encoding="utf-8")
        fw.write_json(result_path(group, task["id"], run), result)
        count_calls(a.model, result["calls"], bridge.cost)
        verdict = grade(task, answer) if status == "done" else {}
        print(f"{a.model} {group} {task['id']} {status} correct={verdict.get('correct')} calls={result['calls']} "
              f"tokens={result['tokens']} secs={result['elapsed_secs']}", flush=True)
        refused = status == "infra" and any(DAY_LIMIT in error for error in result["infra_errors"])
        return "no quota" if refused else status


def cmd_run(a) -> int:
    binary = Path(a.binary).resolve(strict=True)
    a.repo = Path(a.repo).resolve(strict=True)
    pins = {"binary": fwagent.file_hash(binary), "host": fwagent.file_hash(fwagent.host_exe(binary)),
            "models": list(models(a)), "max_calls": MAX_CALLS, "timeout": a.timeout, "repo": BASE_COMMIT,
            "tasks": fwagent.sha256((HERE / "tasks.json").read_bytes()),
            "semantic_cache": fwagent.file_hash(a.semantic_cache) if a.semantic_cache else None}
    config = home() / "config.json"
    old = fw.read_json(config)
    if old and old != pins:
        raise SystemExit(f"{config} pins another configuration; use another CG_HOME")
    if not old:  # another model's process may be reading it
        fw.write_json(config, pins)
    key = fw.key_for("opencode" if a.model == HY4 else "gemini")
    a.pacer = None if a.model == HY4 else Pacer()
    shard, shards = map(int, a.shard.split("/"))
    order = [t["id"] for t in tasks("all")]
    todo = [x for x in schedule(a) if order.index(x[1]["id"]) % shards == shard][: a.limit]
    print(f"pid={os.getpid()} model={a.model} todo={len(todo)}", flush=True)
    failures = 0
    for group, task, run in todo:
        if (cost := spent()) > a.budget:
            print(f"STOP: spent {cost:.2f} USD of {a.budget}", flush=True)
            return 3
        if a.model != HY4 and (used := used_today(a.model)) + a.headroom > a.daily:
            print(f"STOP: {used} of {a.daily} requests used today", flush=True)
            return 3
        if (state := repo_state(a.repo)) != BASE_COMMIT:
            raise SystemExit(f"STOP: {a.repo} is {state}, expected clean {BASE_COMMIT}")
        status = one(a, key, binary, group, task, run)
        if status == "no quota":
            print(f"STOP: no free quota left for {a.model}", flush=True)
            return 3
        failures = failures + 1 if status == "infra" else 0
        if failures >= 5:
            print("STOP: five infrastructure failures in a row", flush=True)
            return 4
    return 0


def cmd_plan(a) -> int:
    for a.model in models(a):
        todo = schedule(a)[: a.limit]
        print(a.model, {g: sum(x[0] == g for x in todo) for g in a.groups}, "runs left,",
              used_today(a.model), "calls today,", round(spent(), 3), "USD")
    return 0


def cmd_report(a) -> int:
    rows = {t["id"]: t for t in tasks(a.split)}
    data: dict[str, dict[str, list[dict]]] = {g: {} for g in a.groups}
    for group in a.groups:
        for task_id, task in rows.items():
            for run in range(1, RUNS + 1):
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
    for name in models(a):
        ran = [{(t, r["run"]) for t in data[g] for r in data[g][t] if r["model"] == name} for g in a.groups]
        both = set.intersection(*ran)
        for group in a.groups if both else []:
            runs = [r for t in data[group] for r in data[group][t] if (t, r["run"]) in both]
            print(f"  {name:22} {group} n={len(runs):2d} correct={sum(r['correct'] for r in runs) / len(runs):6.1%} "
                  f"tokens~{statistics.median(r['tokens'] or 0 for r in runs):.0f} "
                  f"calls~{statistics.median(r['calls'] or 0 for r in runs)} "
                  f"used_tool={sum('code_graph' in r['tools'] for r in runs)}")
    kinds = sorted({rows[t]["kind"] for t in shared})
    if kinds:
        print("By kind:")
        print(f"  {'kind':13} {'group':5} {'n':>3} {'correct':>8} {'recall':>6} {'precision':>9} "
              f"{'tokens~':>8} {'used_tool':>9}")
        for kind in kinds:
            for group in a.groups:
                runs = [r for t in shared if rows[t]["kind"] == kind for r in data[group][t]]
                if not runs:
                    continue
                print(f"  {kind:13} {group:5} {len(runs):3d} {sum(r['correct'] for r in runs) / len(runs):8.1%} "
                      f"{statistics.mean(r['recall'] for r in runs):6.2f} "
                      f"{statistics.mean(r['precision'] for r in runs):9.2f} "
                      f"{statistics.median(r['tokens'] or 0 for r in runs):8.0f} "
                      f"{sum('code_graph' in r['tools'] for r in runs):9d}")
    print("Limitation: this task set only measures code Q&A (listing symbols/paths); "
          "it does not measure editing code.")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("command", choices=("run", "report", "plan"))
    parser.add_argument("--binary")
    parser.add_argument("--repo")
    parser.add_argument("--semantic-cache", type=Path)
    parser.add_argument("--model", choices=(*MODELS, HY4), default=MODELS[0])
    parser.add_argument("--shard", default="0/1")
    parser.add_argument("--budget", type=float, default=5.0, help="USD at list price for this CG_HOME")
    parser.add_argument("--limit", type=int)
    parser.add_argument("--timeout", type=int, default=1800)
    parser.add_argument("--headroom", type=int, default=15, help="calls to keep for a run that has started")
    parser.add_argument("--daily", type=int, default=DAILY, help="most requests to send per quota day")
    parser.add_argument("--groups", nargs="+", choices=list(GROUPS), default=["A", "B"])
    parser.add_argument("--split", choices=("dev", "held_out", "all"), default="all")
    a = parser.parse_args()
    return {"run": cmd_run, "report": cmd_report, "plan": cmd_plan}[a.command](a)


if __name__ == "__main__":
    sys.exit(main())
