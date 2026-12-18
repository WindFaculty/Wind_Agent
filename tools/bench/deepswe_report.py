"""Summarise a DeepSWE runs directory as Markdown.

Usage:
  python -I tools/bench/deepswe_report.py --runs D:\\data\\deepswe\\runs --first 50 [--out report.md]

Per-task table plus summary: status counts (resolved / failure-stage
classes), resolved rates (raw over selected, and over valid-graded tasks
with a patch), breakdown by language, median times (wall/active/
provider-wait/setup/eval), token totals and list-price cost from the
final agent-out/session.jsonl and from all agent-out* attempts,
first-byte latency percentiles and tool-call counts. Read-only.
"""
from __future__ import annotations

import argparse
import collections
import importlib.util
import json
import math
import sys
import tomllib
from pathlib import Path

sys.stdout.reconfigure(encoding="utf-8", errors="replace")

# Reuse the queue module's classifier/stage logic so report statuses can
# never drift from the queue runner's. Loaded by path: under -I the script
# directory is not on sys.path.
def _load_queue():
    here = Path(__file__).resolve().with_name("deepswe_queue.py")
    spec = importlib.util.spec_from_file_location("_deepswe_queue_for_report", here)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


queue_mod = _load_queue()

STATUS_ORDER = ["resolved", "graded_reward_0", "eval_invalid", "provider_error",
                "harness_panic", "agent_timeout", "setup_failed",
                "driver_error", "no_result"]

PRICE_INPUT_PER_M = 0.07       # uncached input tokens
PRICE_CACHED_PER_M = 0.002     # cache_read_tokens, a subset of input_tokens
PRICE_OUTPUT_PER_M = 0.35      # output tokens (reasoning is a subset)


def percentile(values, pct):
    """Linear-interpolation percentile; None for no values."""
    vals = sorted(float(v) for v in values if isinstance(v, (int, float)) and not isinstance(v, bool))
    if not vals:
        return None
    if len(vals) == 1:
        return vals[0]
    rank = (pct / 100.0) * (len(vals) - 1)
    lo, hi = math.floor(rank), math.ceil(rank)
    if lo == hi:
        return vals[int(rank)]
    return vals[lo] + (vals[hi] - vals[lo]) * (rank - lo)


def median(values):
    return percentile(values, 50)


def cost_usd(input_tokens, cache_read_tokens, output_tokens):
    """List-price cost. cache_read_tokens ⊂ input_tokens, reasoning ⊂ output."""
    inp = max(0.0, float(input_tokens or 0))
    cached = min(inp, max(0.0, float(cache_read_tokens or 0)))
    out = max(0.0, float(output_tokens or 0))
    return ((inp - cached) * PRICE_INPUT_PER_M
            + cached * PRICE_CACHED_PER_M
            + out * PRICE_OUTPUT_PER_M) / 1_000_000


def _num(value):
    return float(value) if isinstance(value, (int, float)) and not isinstance(value, bool) else None


def workflow_of(rec):
    """The workflow metrics dict from result.json (P4.5), or None for old runs."""
    wf = rec.get("workflow") if isinstance(rec, dict) else None
    return wf if isinstance(wf, dict) else None


def company_of(rec):
    """Company-tier metrics dict from result.json (Phase 8), or None when the
    run was not company mode or produced no company metrics."""
    company = rec.get("company") if isinstance(rec, dict) else None
    return company if isinstance(company, dict) and company else None


def _company_cost(value):
    number = _num(value)
    if number is not None:
        return number
    if isinstance(value, str):
        try:
            return float(value.strip())
        except ValueError:
            return None
    return None


def company_costs(company):
    """`{employee_id: cost_usd}` from `per_employee_cost` (dict or row list)."""
    if not isinstance(company, dict):
        return {}
    raw = company.get("per_employee_cost")
    costs = {}
    if isinstance(raw, dict):
        for employee, cost in raw.items():
            parsed = _company_cost(cost)
            if parsed is not None:
                costs[str(employee)] = parsed
    elif isinstance(raw, list):
        for entry in raw:
            if not isinstance(entry, dict):
                continue
            employee = entry.get("employee_id") or entry.get("employee") or entry.get("id")
            parsed = _company_cost(entry.get("cost_usd", entry.get("cost")))
            if employee and parsed is not None:
                costs[str(employee)] = costs.get(str(employee), 0.0) + parsed
    return costs


def company_verdict(company):
    """Review verdict text from a company metrics dict, or None."""
    if not isinstance(company, dict):
        return None
    value = company.get("review_verdict")
    if isinstance(value, str) and value.strip():
        return value.strip()
    if isinstance(value, dict) and value:
        return ", ".join(f"{key}:{value[key]}" for key in sorted(value, key=str))
    return None


def company_gate_escape(company):
    """True/False when `gate_escape` was recorded, else None."""
    if not isinstance(company, dict) or "gate_escape" not in company:
        return None
    value = company.get("gate_escape")
    if isinstance(value, bool):
        return value
    if isinstance(value, (int, float)):
        return value != 0
    if isinstance(value, str):
        low = value.strip().lower()
        if low in ("true", "1", "yes", "y", "escaped"):
            return True
        if low in ("false", "0", "no", "n", ""):
            return False
    return bool(value)


def _wf_int(wf, key):
    value = _num(wf.get(key)) if isinstance(wf, dict) else None
    return int(value) if value is not None else None


def _wf_counts(wf, key):
    """`kinds`/`review_verdicts` dict rendered `k:v, …` (sorted, |-safe)."""
    counts = wf.get(key) if isinstance(wf, dict) else None
    if not isinstance(counts, dict) or not counts:
        return "-"
    parts = []
    for name in sorted(counts, key=str):
        n = _num(counts[name])
        if n is not None:
            parts.append(f"{str(name).replace('|', '/')}:{int(n)}")
    return ", ".join(parts) or "-"


def _wf_bounces(wf):
    total = _wf_int(wf, "gate_bounces")
    if total is None:
        return "-"
    split = [_wf_int(wf, f"gate_bounces_{part}") for part in ("hard", "soft", "review")]
    if all(v is None for v in split):
        return _fmt(total)
    return f"{total} (h{_fmt(split[0] or 0)}/s{_fmt(split[1] or 0)}/r{_fmt(split[2] or 0)})"


# Same needles as the agent's is_context_overflow (loop_.rs): a provider
# 400/413 whose body says the context is too long. Session errors carry the
# gateway Display text ("provider error 400: <body>").
OVERFLOW_NEEDLES = ("context length", "context_length", "context window",
                    "maximum context", "max context", "too long",
                    "too many tokens", "maximum tokens", "max_tokens",
                    "max tokens")


def is_overflow_error(payload: dict) -> bool:
    err = payload.get("error")
    if not isinstance(err, str):
        return False
    status = payload.get("status") or payload.get("status_code")
    if status not in (400, 413) and " 400" not in err and " 413" not in err and "400:" not in err and "413:" not in err:
        return False
    low = err.lower()
    return any(needle in low for needle in OVERFLOW_NEEDLES)


def cache_share(stats: dict):
    """cached / input tokens; None when no input was logged."""
    return stats["cached"] / stats["input"] if stats.get("input") else None


def ttfb_share(stats: dict):
    """Paired first-byte time / model-call duration; None without durations."""
    return stats["ttfb_ms"] / stats["model_time_ms"] if stats.get("model_time_ms") else None


def tool_result_share(stats: dict):
    """tool_result item bytes / all item bytes; None when no items logged."""
    total = sum(stats.get("item_bytes", {}).values())
    return stats["item_bytes"].get("tool_result", 0) / total if total else None


def _utf8_len(text) -> int:
    return len(text.encode("utf-8")) if isinstance(text, str) else 0


def _item_kind_bytes(payload: dict):
    """(kind, context bytes) of one item_completed payload, mirroring
    Item::context_bytes; logs without the full item fall back to the
    text_preview length."""
    item = payload.get("item") if isinstance(payload.get("item"), dict) else None
    src = item if item is not None else payload
    kind = payload.get("kind") or src.get("kind") or "unknown"
    kind = str(kind)
    total = 0
    if item is not None:
        if kind == "user_message":
            for block in src.get("content") or []:
                if isinstance(block, dict):
                    total += _utf8_len(block.get("text")) or _utf8_len(block.get("path"))
        elif kind == "assistant_message":
            total += _utf8_len(src.get("text"))
            reasoning = src.get("reasoning")
            if isinstance(reasoning, dict):
                total += _utf8_len(reasoning.get("text"))
            elif isinstance(reasoning, str):
                total += _utf8_len(reasoning)
            for call in src.get("tool_calls") or []:
                if isinstance(call, dict):
                    total += _utf8_len(call.get("tool")) + _utf8_len(call.get("arguments"))
        elif kind in ("tool_result", "note"):
            total += _utf8_len(src.get("text"))
        elif kind == "error":
            total += _utf8_len(src.get("message"))
        elif kind == "compaction":
            total += _utf8_len(src.get("summary"))
        else:
            total += (_utf8_len(src.get("text")) + _utf8_len(src.get("message"))
                      + _utf8_len(src.get("summary")))
    if not total:
        total = (_utf8_len(src.get("text_preview")) or _utf8_len(src.get("text"))
                 or _utf8_len(src.get("message")) or _utf8_len(src.get("summary")))
    return kind, total


def parse_session(path: Path) -> dict:
    stats = {"input": 0, "cached": 0, "output": 0, "reasoning": 0, "calls": 0,
             "max_ctx": 0, "first_byte_ms": [], "model_time_ms": 0.0,
             "ttfb_ms": 0.0, "compactions": 0, "masked_results": 0,
             "masked_logged": False, "overflow_errors": 0,
             "slow_model_time_ms": 0.0, "tools": collections.Counter(),
             "item_bytes": collections.Counter()}
    try:
        lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
    except Exception:
        return stats
    for line in lines:
        try:
            rec = json.loads(line)
        except Exception:
            continue
        if not isinstance(rec, dict):
            continue
        payload = rec.get("payload") if isinstance(rec.get("payload"), dict) else {}
        if rec.get("type") == "model_call_finished":
            inp = int(payload.get("input_tokens") or 0)
            stats["input"] += inp
            stats["cached"] += int(payload.get("cache_read_tokens") or 0)
            stats["output"] += int(payload.get("output_tokens") or 0)
            stats["reasoning"] += int(payload.get("reasoning_tokens") or 0)
            stats["calls"] += 1
            stats["max_ctx"] = max(stats["max_ctx"], inp)
            fb = _num(payload.get("first_byte_ms"))
            if fb is not None:
                stats["first_byte_ms"].append(fb)
            started, ended = _num(payload.get("started")), _num(payload.get("ended"))
            if started is not None and ended is not None and ended >= started:
                dur = ended - started
                stats["model_time_ms"] += dur
                if fb is not None:
                    stats["ttfb_ms"] += fb
                if dur > 30_000:
                    stats["slow_model_time_ms"] += dur
            masked = _num(payload.get("masked_results"))
            if masked is not None:
                stats["masked_logged"] = True
                stats["masked_results"] = max(stats["masked_results"], int(masked))
            if is_overflow_error(payload):
                stats["overflow_errors"] += 1
        elif rec.get("type") == "compaction_started":
            stats["compactions"] += 1
        elif rec.get("type") == "item_completed":
            kind, nbytes = _item_kind_bytes(payload)
            stats["item_bytes"][kind] += nbytes
        elif rec.get("type") == "tool_call":
            tool = payload.get("tool") or payload.get("title") or "(unknown)"
            stats["tools"][str(tool)] += 1
    return stats


def _merge_into(dst, src):
    for key in ("input", "cached", "output", "reasoning", "calls",
                "model_time_ms", "ttfb_ms", "compactions", "overflow_errors",
                "slow_model_time_ms"):
        dst[key] += src.get(key, 0)
    # Peaks, not sums: max input per call, and masked_results is a per-call
    # snapshot of the projection state, so its peak is the session value.
    for key in ("max_ctx", "masked_results"):
        dst[key] = max(dst.get(key, 0), src.get(key, 0))
    dst["masked_logged"] = bool(dst.get("masked_logged") or src.get("masked_logged"))
    dst["first_byte_ms"].extend(src["first_byte_ms"])
    dst["tools"].update(src["tools"])
    dst["item_bytes"].update(src.get("item_bytes", {}))


def empty_stats():
    return parse_session(Path("__missing__"))


def load_result(run_dir: Path):
    rp = run_dir / "result.json"
    if not rp.exists():
        return None
    try:
        rec = json.loads(rp.read_text(encoding="utf-8"))
    except Exception:
        return None
    return rec if isinstance(rec, dict) else None


def task_language(rec, tasks_root, tid):
    if rec and rec.get("language"):
        return str(rec["language"])
    if tasks_root is not None:
        try:
            meta = tomllib.loads((tasks_root / tid / "task.toml").read_text(encoding="utf-8"))
            lang = meta.get("metadata", {}).get("language")
            if lang:
                return str(lang)
        except Exception:
            pass
    return "unknown"


def select_task_ids(runs_dir: Path, first=50):
    tasks_root = runs_dir.parent / "deep-swe" / "tasks"
    if tasks_root.is_dir():
        ids = sorted(p.name for p in tasks_root.iterdir() if p.is_dir())
        return ids[:first] if first is not None else ids
    if runs_dir.is_dir():
        ids = sorted(p.name for p in runs_dir.iterdir()
                     if p.is_dir() and not p.name.startswith("_"))
        return ids[:first] if first is not None else ids
    return []


def _phase_secs(holder, phase):
    if not isinstance(holder, dict):
        return None
    phases = holder.get("phases") if isinstance(holder.get("phases"), dict) else {}
    return _num((phases.get(phase) or {}).get("elapsed_secs")) if isinstance(phases.get(phase), dict) else None


def task_times(rec):
    agent = queue_mod._agent(rec) if rec else {}
    eval_harness = rec.get("eval_harness") if rec and isinstance(rec.get("eval_harness"), dict) else {}
    wall = _num(rec.get("wall_secs")) if rec else None
    if wall is None:
        parts = [v for v in (_num(agent.get("total_elapsed_secs")),
                             _num(eval_harness.get("total_elapsed_secs"))) if v is not None]
        wall = sum(parts) if parts else None
    active = _num(rec.get("active_secs")) if rec else None
    if active is None:
        active = _num(agent.get("agent_elapsed_secs"))
    return {
        "wall": wall,
        "active": active,
        "provider_wait": _num(rec.get("provider_wait_secs")) if rec else None,
        "setup": _phase_secs(agent, "setup"),
        "eval_total": _num(eval_harness.get("total_elapsed_secs")),
        "eval_phase": _phase_secs(eval_harness, "eval"),
    }


def task_status(rec):
    if rec is None:
        return "no_result"
    if rec.get("resolved") is True:
        return "resolved"
    return queue_mod.failure_stage(rec, None)[0]


def _patch_bytes(run_dir: Path, rec):
    patch = run_dir / "model.patch"
    if patch.exists():
        return patch.stat().st_size
    value = rec.get("patch_bytes") if rec else None
    return int(value) if isinstance(value, (int, float)) else None


def _fmt(value, digits=0):
    if value is None:
        return "-"
    return f"{value:,.{digits}f}"


def _pct(part, whole):
    return f"{100.0 * part / whole:.1f}%" if whole else "-"


def build_report(runs_dir, first=50) -> str:
    runs_dir = Path(runs_dir)
    tasks_root = runs_dir.parent / "deep-swe" / "tasks"
    if not tasks_root.is_dir():
        tasks_root = None
    ids = select_task_ids(runs_dir, first)
    rows = []
    final_totals, all_totals = empty_stats(), empty_stats()
    for tid in ids:
        run_dir = runs_dir / tid
        rec = load_result(run_dir)
        status = task_status(rec)
        patch_bytes = _patch_bytes(run_dir, rec)
        final = parse_session(run_dir / "agent-out" / "session.jsonl")
        if final["calls"] == 0 and rec and isinstance(rec.get("usage"), dict):
            usage = rec["usage"]
            final.update(input=int(usage.get("input") or 0),
                         output=int(usage.get("output") or 0),
                         reasoning=int(usage.get("reasoning") or 0),
                         calls=int(usage.get("calls") or 0),
                         cached=int(usage.get("cached") or 0),
                         max_ctx=int(usage.get("max_ctx") or 0))
        attempts = empty_stats()
        for session in sorted(run_dir.glob("agent-out*/session.jsonl")):
            _merge_into(attempts, parse_session(session))
        _merge_into(final_totals, final)
        _merge_into(all_totals, attempts)
        rows.append({
            "id": tid,
            "language": task_language(rec, tasks_root, tid),
            "status": status,
            "reward": queue_mod.graded_reward(rec),
            "raw": queue_mod.has_raw_reward(rec),
            "patch_bytes": patch_bytes,
            "times": task_times(rec),
            "workflow": workflow_of(rec),
            "company": company_of(rec),
            "final": final,
            "valid_with_patch": bool(rec) and queue_mod.is_valid_graded(rec)
                                and bool(patch_bytes),
        })

    resolved = sum(r["status"] == "resolved" for r in rows)
    valid_patch = [r for r in rows if r["valid_with_patch"]]
    valid_resolved = sum(r["status"] == "resolved" for r in valid_patch)
    counts = collections.Counter(r["status"] for r in rows)

    lines = [
        "# DeepSWE report",
        "",
        f"- runs: `{runs_dir}`",
        f"- selected: {len(rows)} tasks (first {first})",
        f"- resolved (raw): {resolved}/{len(rows)} = {_pct(resolved, len(rows))}",
        f"- resolved over valid-graded-with-patch: {valid_resolved}/{len(valid_patch)}"
        f" = {_pct(valid_resolved, len(valid_patch))}",
        "",
        "## Status counts",
        "",
        "| status | count | share |",
        "|---|---|---|",
    ]
    for status in STATUS_ORDER:
        lines.append(f"| {status} | {counts.get(status, 0)} | {_pct(counts.get(status, 0), len(rows))} |")

    lines += ["", "## By language", "",
              "| language | n | resolved | raw rate | valid+patch | rate over valid+patch |",
              "|---|---|---|---|---|---|"]
    by_lang = collections.defaultdict(list)
    for row in rows:
        by_lang[row["language"]].append(row)
    for lang in sorted(by_lang):
        group = by_lang[lang]
        n_res = sum(r["status"] == "resolved" for r in group)
        vgroup = [r for r in group if r["valid_with_patch"]]
        vres = sum(r["status"] == "resolved" for r in vgroup)
        lines.append(f"| {lang} | {len(group)} | {n_res} | {_pct(n_res, len(group))}"
                     f" | {len(vgroup)} | {_pct(vres, len(vgroup))} |")

    lines += ["", "## Time (medians, seconds)", "",
              "| metric | median | n |", "|---|---|---|"]
    for key, label in (("wall", "wall"), ("active", "active (agent turn)"),
                        ("provider_wait", "provider_wait"),
                        ("setup", "setup (agent)"), ("eval_total", "eval harness total"),
                        ("eval_phase", "eval phase")):
        values = [r["times"][key] for r in rows if r["times"][key] is not None]
        lines.append(f"| {label} | {_fmt(median(values), 1)} | {len(values)} |")

    def token_table(title, totals):
        cost = cost_usd(totals["input"], totals["cached"], totals["output"])
        return [title, "",
                "| input | cached | output | reasoning | calls | max ctx/call | cost (list) |",
                "|---|---|---|---|---|---|---|",
                f"| {_fmt(totals['input'])} | {_fmt(totals['cached'])} | {_fmt(totals['output'])}"
                f" | {_fmt(totals['reasoning'])} | {_fmt(totals['calls'])}"
                f" | {_fmt(totals['max_ctx'] or None)} | ${_fmt(cost, 2)} |"]

    lines += ["", "## Tokens and cost", ""]
    lines += token_table("Final attempt (`agent-out/session.jsonl`):", final_totals)
    lines += [""] + token_table("All attempts (`agent-out*/session.jsonl`):", all_totals)

    def _share_text(value):
        return f"{100.0 * value:.1f}%" if value is not None else "-"

    avg_input = (final_totals["input"] / final_totals["calls"]
                 if final_totals["calls"] else None)
    lines += ["", "## Context metrics (A1 §3.12, final attempt)", "",
              "| metric | value | target |", "|---|---|---|",
              f"| avg input tokens/call | {_fmt(avg_input)} | ≤ 55,000 |",
              f"| prompt-cache share (cached/input) | {_share_text(cache_share(final_totals))} | ≥ 95% |",
              f"| TTFB share of model time | {_share_text(ttfb_share(final_totals))} | ≤ 20% |",
              f"| peak context (max input/call) | {_fmt(final_totals['max_ctx'] or None)} | ≤ 160,000 |",
              f"| tool-result share of item bytes | {_share_text(tool_result_share(final_totals))} | ≤ 55% |",
              f"| compaction events (compaction_started) | {_fmt(final_totals['compactions'])} | ≥ 1 on tasks > 120k |",
              f"| masked results (peak, if logged) | {_fmt(final_totals['masked_results'] if final_totals['masked_logged'] else None)} | — |",
              f"| context-overflow model errors | {_fmt(final_totals['overflow_errors'])} | 0 |"]

    fb = final_totals["first_byte_ms"]
    share = (_pct(final_totals["slow_model_time_ms"], final_totals["model_time_ms"])
             if final_totals["model_time_ms"] else "-")
    lines += ["", "## Model-call latency (final attempt)", "",
              f"- first_byte_ms p50/p90: {_fmt(percentile(fb, 50), 0)} / {_fmt(percentile(fb, 90), 0)}"
              f" (n={len(fb)})",
              f"- TTFB share of model time: {_share_text(ttfb_share(final_totals))}",
              f"- share of model time in calls >30s: {share}", ""]

    lines += ["## Tool calls (final attempt)", "",
              "| tool | count |", "|---|---|"]
    for tool, count in final_totals["tools"].most_common():
        lines.append(f"| {str(tool).replace('|', '/')} | {count} |")
    if not final_totals["tools"]:
        lines.append("| - | 0 |")

    # P4.5 workflow metrics: summed from result.json["workflow"] (final
    # attempt per task); runs recorded before P4.5 have none and are skipped.
    wf_rows = [r["workflow"] for r in rows if r["workflow"]]

    def _wf_total(key):
        return sum(_wf_int(wf, key) or 0 for wf in wf_rows)

    def _wf_counter(key):
        counter = collections.Counter()
        for wf in wf_rows:
            counts = wf.get(key)
            if isinstance(counts, dict):
                for name, n in counts.items():
                    if _num(n) is not None:
                        counter[str(name)] += int(n)
        return counter

    bounce_split = ", ".join(
        f"{part} {_wf_total(f'gate_bounces_{part}')}" for part in ("hard", "soft", "review"))
    lines += ["", "## Workflow metrics (autonomous, final attempt)", "",
              "| metric | value |", "|---|---|",
              f"| tasks with workflow metrics | {len(wf_rows)} |",
              f"| rows (latest todo_write) | {_fmt(_wf_total('rows'))} |",
              f"| completed rows covered | {_fmt(_wf_total('completed_covered'))} |",
              f"| uncovered at end | {_fmt(_wf_total('uncovered_at_end'))} |",
              f"| never-red completed rows | {_fmt(_wf_total('never_red'))} |",
              f"| gate bounces | {_fmt(_wf_total('gate_bounces'))} ({bounce_split}) |",
              f"| review runs | {_fmt(_wf_total('review_runs'))} |",
              f"| review verdicts | {_wf_counts({'review_verdicts': _wf_counter('review_verdicts')}, 'review_verdicts')} |",
              f"| row kinds | {_wf_counts({'kinds': _wf_counter('kinds')}, 'kinds')} |",
              f"| phase at end | {_wf_counts({'phase_at_end': collections.Counter(str(wf.get('phase_at_end')) for wf in wf_rows if wf.get('phase_at_end'))}, 'phase_at_end')} |"]

    company_rows = [r for r in rows if r["company"]]
    company_header = ""
    company_divider = ""
    if company_rows:
        cost_by_employee = collections.defaultdict(float)
        verdict_counts = collections.Counter()
        escapes = 0
        for row in company_rows:
            for employee, amount in company_costs(row["company"]).items():
                cost_by_employee[employee] += amount
            verdict = company_verdict(row["company"])
            if verdict:
                verdict_counts[verdict] += 1
            if company_gate_escape(row["company"]):
                escapes += 1
        cost_text = ", ".join(
            f"{employee} ${cost:,.4f}" for employee, cost in sorted(cost_by_employee.items())
        ) or "-"
        verdict_text = ", ".join(
            f"{name.replace('|', '/')}:{count}"
            for name, count in sorted(verdict_counts.items())
        ) or "-"
        company_header = " per-employee cost $ | review verdict | gate escape |"
        company_divider = "---|---|"
        lines += ["", "## Company metrics", "", "| metric | value |", "|---|---|",
                  f"| tasks with company metrics | {len(company_rows)} |",
                  f"| per-employee cost | {cost_text.replace('|', '/')} |",
                  f"| review verdicts | {verdict_text} |",
                  f"| gate escapes | {escapes} |"]

    lines += ["", "## Per task", "",
              "| task | lang | status | reward | patch B | wall s | active s | provider_wait s"
              " | input | cached | output | reasoning | calls | max ctx | cost $"
              " | wf rows | covered | uncovered | never-red | kinds | gate bounces | reviews | phase |"
              + company_header,
              "|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|"
              + company_divider]
    for row in rows:
        reward = _fmt(row["reward"]) if row["reward"] is not None else ("raw" if row["raw"] else "-")
        final = row["final"]
        cost = cost_usd(final["input"], final["cached"], final["output"])
        wf = row["workflow"]
        reviews = _fmt(_wf_int(wf, "review_runs"))
        if reviews != "-":
            reviews = f"{reviews} ({_wf_counts(wf, 'review_verdicts')})"
        phase = str(wf.get("phase_at_end")).replace("|", "/") if wf and wf.get("phase_at_end") else "-"
        row_line = (
            f"| {row['id']} | {row['language']} | {row['status']} | {reward}"
            f" | {_fmt(row['patch_bytes'])} | {_fmt(row['times']['wall'])}"
            f" | {_fmt(row['times']['active'])} | {_fmt(_num(row['times']['provider_wait']))}"
            f" | {_fmt(final['input'])} | {_fmt(final['cached'])} | {_fmt(final['output'])}"
            f" | {_fmt(final['reasoning'])} | {_fmt(final['calls'])}"
            f" | {_fmt(final['max_ctx'] or None)} | {_fmt(cost, 2)}"
            f" | {_fmt(_wf_int(wf, 'rows'))} | {_fmt(_wf_int(wf, 'completed_covered'))}"
            f" | {_fmt(_wf_int(wf, 'uncovered_at_end'))} | {_fmt(_wf_int(wf, 'never_red'))}"
            f" | {_wf_counts(wf, 'kinds')} | {_wf_bounces(wf)} | {reviews} | {phase} |")
        if company_rows:
            company = row["company"] or {}
            costs = company_costs(company)
            cost_cell = ", ".join(
                f"{employee} ${amount:,.4f}" for employee, amount in sorted(costs.items())
            ) or "-"
            verdict_cell = company_verdict(company) or "-"
            escape = company_gate_escape(company)
            escape_cell = "-" if escape is None else ("yes" if escape else "no")
            row_line += (
                f" {cost_cell.replace('|', '/')} | {verdict_cell.replace('|', '/')}"
                f" | {escape_cell} |"
            )
        lines.append(row_line)
    lines.append("")
    return "\n".join(lines)


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--runs", default=r"D:\data\deepswe\runs")
    ap.add_argument("--first", type=int, default=50)
    ap.add_argument("--out", default=None, help="write Markdown here instead of stdout")
    args = ap.parse_args(argv)
    text = build_report(args.runs, args.first)
    if args.out:
        out = Path(args.out)
        if out.parent != Path(""):
            out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(text, encoding="utf-8")
    else:
        print(text, end="" if text.endswith("\n") else "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
