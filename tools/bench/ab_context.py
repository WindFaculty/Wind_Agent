"""Offline A/B comparison for the context profile (A1 Phase 7, §3.12).

Usage:
  python -I tools/bench/ab_context.py --off RUNS_OFF --on RUNS_ON

Each side is a runs root (per-task subdirs with result.json and
agent-out/session.jsonl) or a single task run dir. Prints the §3.12
context table for both sides with the on-minus-off delta. Refuses
(exit 2) when the task sets differ, when a side has no tasks, or when
the primary model cannot be determined or differs between sides:
comparing different models or task sets would measure the wrong thing.
Read-only; never starts a bench run.
"""
from __future__ import annotations

import argparse
import collections
import importlib.util
import json
import sys
from pathlib import Path

sys.stdout.reconfigure(encoding="utf-8", errors="replace")


def _load_report():
    here = Path(__file__).resolve().with_name("deepswe_report.py")
    spec = importlib.util.spec_from_file_location("_deepswe_report_for_ab", here)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


report = _load_report()


class MismatchError(ValueError):
    """The two sides cannot be compared honestly (model/task mismatch)."""


def _load_json(path: Path):
    try:
        rec = json.loads(path.read_text(encoding="utf-8"))
    except Exception:
        return None
    return rec if isinstance(rec, dict) else None


def run_dirs(root) -> dict:
    """{task_id: run_dir} for a runs root or a single task run dir."""
    root = Path(root)
    if (root / "agent-out").is_dir():
        return {root.name: root}
    tasks = {}
    if root.is_dir():
        for p in sorted(root.iterdir()):
            if p.is_dir() and not p.name.startswith("_") and (
                    (p / "result.json").exists() or (p / "agent-out").is_dir()):
                tasks[p.name] = p
    return tasks


def _model_ref_text(ref) -> str | None:
    if isinstance(ref, dict):
        provider, model = ref.get("provider_id"), ref.get("model_id")
        if model:
            return f"{provider}/{model}" if provider else str(model)
    return None


def _task_model(run_dir: Path) -> str | None:
    """Primary model of one task: result.json / windagent.json first, then
    the majority model over its finished model calls."""
    rec = report.load_result(run_dir)
    if rec:
        for holder in (rec, rec.get("agent") if isinstance(rec.get("agent"), dict) else {}):
            model = holder.get("model")
            if isinstance(model, str) and model:
                return model
            text = _model_ref_text(holder.get("model_ref"))
            if text:
                return text
    wa = _load_json(run_dir / "agent-out" / "windagent.json")
    if wa and isinstance(wa.get("model"), str) and wa["model"]:
        return wa["model"]
    votes = collections.Counter()
    session = run_dir / "agent-out" / "session.jsonl"
    if session.exists():
        for line in session.read_text(encoding="utf-8", errors="replace").splitlines():
            try:
                entry = json.loads(line)
            except Exception:
                continue
            if not isinstance(entry, dict):
                continue
            payload = entry.get("payload") if isinstance(entry.get("payload"), dict) else {}
            text = None
            if payload.get("model_id"):
                provider = payload.get("provider_id")
                text = f"{provider}/{payload['model_id']}" if provider else str(payload["model_id"])
            else:
                text = _model_ref_text(payload.get("model_ref"))
            if text:
                votes[text] += 1
    if votes:
        return sorted(votes.items(), key=lambda kv: (-kv[1], kv[0]))[0][0]
    return None


def _final_stats(run_dir: Path) -> dict:
    """Final attempt stats; all preserved attempts when the final log is gone."""
    final = report.parse_session(run_dir / "agent-out" / "session.jsonl")
    if final["calls"] == 0 and final["item_bytes"]:
        return final
    if final["calls"] == 0:
        merged = report.empty_stats()
        for session in sorted(run_dir.glob("agent-out*/session.jsonl")):
            report._merge_into(merged, report.parse_session(session))
        return merged
    return final


def side_data(root) -> dict:
    tasks = run_dirs(root)
    if not tasks:
        raise MismatchError(f"no task runs under {root}")
    models = collections.Counter()
    stats = report.empty_stats()
    walls: list[float] = []
    actives: list[float] = []
    resolved = 0
    for tid in sorted(tasks):
        run_dir = tasks[tid]
        model = _task_model(run_dir)
        if model:
            models[model] += 1
        report._merge_into(stats, _final_stats(run_dir))
        rec = report.load_result(run_dir)
        times = report.task_times(rec)
        if times["wall"] is not None:
            walls.append(times["wall"])
        if times["active"] is not None:
            actives.append(times["active"])
        if rec and report.task_status(rec) == "resolved":
            resolved += 1
    model = sorted(models.items(), key=lambda kv: (-kv[1], kv[0]))[0][0] if models else None
    return {"tasks": set(tasks), "model": model, "stats": stats,
            "wall_median": report.median(walls), "active_median": report.median(actives),
            "resolved": resolved}


def _metrics(side: dict) -> dict:
    s = side["stats"]
    return {
        "tasks": float(len(side["tasks"])),
        "resolved": float(side["resolved"]),
        "avg_input_per_call": s["input"] / s["calls"] if s["calls"] else None,
        "cache_share": report.cache_share(s),
        "ttfb_share": report.ttfb_share(s),
        "peak_context": float(s["max_ctx"]) if s["max_ctx"] else None,
        "tool_result_share": report.tool_result_share(s),
        "compactions": float(s["compactions"]),
        "masked_results": float(s["masked_results"]) if s["masked_logged"] else None,
        "overflow_errors": float(s["overflow_errors"]),
        "wall_median_s": side["wall_median"],
        "active_median_s": side["active_median"],
    }


# (key, label, kind, target) — kind drives formatting: tokens/share/count/secs.
ROWS = [
    ("tasks", "tasks", "count", "equal"),
    ("resolved", "resolved", "count", "higher"),
    ("avg_input_per_call", "avg input tokens/call", "tokens", "≤ 55,000"),
    ("cache_share", "prompt-cache share", "share", "≥ 95%"),
    ("ttfb_share", "TTFB share of model time", "share", "≤ 20%"),
    ("peak_context", "peak context (max input/call)", "tokens", "≤ 160,000"),
    ("tool_result_share", "tool-result share of item bytes", "share", "≤ 55%"),
    ("compactions", "compaction events", "count", "≥ 1 (long tasks)"),
    ("masked_results", "masked results (peak, if logged)", "count", "—"),
    ("overflow_errors", "context-overflow model errors", "count", "0"),
    ("wall_median_s", "wall median (s)", "secs", "≤ baseline + 5%"),
    ("active_median_s", "active median (s)", "secs", "—"),
]


def _fmt(kind: str, value) -> str:
    if value is None:
        return "-"
    if kind == "share":
        return f"{100.0 * value:.1f}%"
    if kind == "secs":
        return f"{value:,.1f}"
    return f"{value:,.0f}"


def _fmt_delta(kind: str, off, on) -> str:
    if off is None or on is None:
        return "-"
    delta = on - off
    if kind == "share":
        return f"{delta * 100.0:+.1f} pp"
    if kind == "secs":
        return f"{delta:+,.1f}"
    return f"{delta:+,.0f}"


def compare(off_root, on_root) -> str:
    """§3.12 table for both sides. Raises MismatchError on mismatch."""
    off = side_data(off_root)
    on = side_data(on_root)
    if off["tasks"] != on["tasks"]:
        only_off = sorted(off["tasks"] - on["tasks"])
        only_on = sorted(on["tasks"] - off["tasks"])
        raise MismatchError(
            f"task sets differ (only-off={only_off}, only-on={only_on}); refusing to compare")
    if not off["model"] or not on["model"]:
        which = "off" if not off["model"] else "on"
        raise MismatchError(f"cannot determine the {which} model; refusing to compare")
    if off["model"] != on["model"]:
        raise MismatchError(
            f"models differ (off={off['model']}, on={on['model']}); refusing to compare")

    off_m, on_m = _metrics(off), _metrics(on)
    lines = [
        "# Context A/B (A1 §3.12)",
        "",
        f"- off: `{off_root}`",
        f"- on: `{on_root}`",
        f"- model: `{off['model']}` (both sides)",
        f"- tasks: {len(off['tasks'])} (both sides)",
        "",
        "| metric | off | on | delta (on-off) | target |",
        "|---|---|---|---|---|",
    ]
    for key, label, kind, target in ROWS:
        lines.append(f"| {label} | {_fmt(kind, off_m[key])} | {_fmt(kind, on_m[key])}"
                     f" | {_fmt_delta(kind, off_m[key], on_m[key])} | {target} |")
    lines.append("")
    return "\n".join(lines)


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--off", required=True, help="runs root/dir with the profile off")
    ap.add_argument("--on", required=True, help="runs root/dir with the profile on")
    args = ap.parse_args(argv)
    try:
        text = compare(args.off, args.on)
    except MismatchError as exc:
        print(f"ab_context: refusing to compare: {exc}", file=sys.stderr)
        return 2
    print(text, end="" if text.endswith("\n") else "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
