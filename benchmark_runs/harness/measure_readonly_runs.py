"""Measure the real frequency of consecutive read-only tool calls.

T.15 of docs/codex-adoption-plan.md measured the *cost* of a read-only dispatch
and the *cost* of overlapping it, but recorded that the *frequency* -- how many
consecutive `read_file` the model actually emits inside one batch -- was never
measured, and that it is the number that decides whether batching 2.4x or
threading is worth chasing.

This reads it off the traces instead of guessing. For every `model_tool_calls`
group (one model response) it walks the calls in dispatch order, marks the ones
whose tool is read-only, and counts the maximal runs of read-only calls. It
answers three questions:

  1. How large is a batch at all, and how often does the model emit more than
     one call in a single response?
  2. How many read-only runs have length >= 2 -- the groups that batching (one
     `read_files`) or overlapping (threads) could both collapse?
  3. What share of all read-only calls sit inside such a group, weighted by the
     time a serial loop would spend on them?

Read-only only. Every connection is opened `mode=ro`; nothing is written.
"""

import glob
import json
import os
import sqlite3
import sys
from collections import Counter

# A tool is read-only if it never changes the workspace and never spawns a
# process. Anything else is a barrier: a serial loop cannot overlap across one.
READ_ONLY = {
    "read_file",
    "read_files",
    "search_files",
    "list_directory",
    "git_status",
    "code_search",
    "code_outline",
    "code_definition",
    "code_references",
}

MIN_RUN = 2  # a run shorter than this has nothing to collapse


def batches(db_path):
    """Yield (request_id, [tool_name, ...]) for one database, in dispatch order."""
    try:
        conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
    except sqlite3.Error:
        return
    try:
        rows = conn.execute(
            "SELECT request_id, tool_name FROM model_tool_calls "
            "ORDER BY request_id, created_at, call_id"
        ).fetchall()
    except sqlite3.Error:
        return
    finally:
        conn.close()

    grouped = {}
    for request_id, tool_name in rows:
        grouped.setdefault(request_id, []).append(tool_name)
    for request_id, calls in grouped.items():
        yield request_id, calls


def analyse(db_path):
    """Return per-database counters, or None when the database has no calls."""
    batch_sizes = Counter()
    run_lengths = Counter()
    read_calls = 0
    calls_in_collapsible_runs = 0
    tools = Counter()

    for _, calls in batches(db_path):
        batch_sizes[len(calls)] += 1
        for name in calls:
            tools[name] += 1
        run = 0
        for name in calls:
            if name in READ_ONLY:
                run += 1
                read_calls += 1
            else:
                if run:
                    run_lengths[run] += 1
                    if run >= MIN_RUN:
                        calls_in_collapsible_runs += run
                run = 0
        if run:
            run_lengths[run] += 1
            if run >= MIN_RUN:
                calls_in_collapsible_runs += run

    if not batch_sizes:
        return None
    return {
        "db": db_path,
        "batches": sum(batch_sizes.values()),
        "calls": sum(n * k for n, k in batch_sizes.items()),
        "batch_sizes": dict(sorted(batch_sizes.items())),
        "multi_call_batches": sum(n for size, n in batch_sizes.items() if size > 1),
        "read_calls": read_calls,
        "read_runs": sum(run_lengths.values()),
        "read_run_lengths": dict(sorted(run_lengths.items())),
        "collapsible_runs": sum(n for length, n in run_lengths.items() if length >= MIN_RUN),
        "calls_in_collapsible_runs": calls_in_collapsible_runs,
        "share_read_calls_collapsible": (
            round(100.0 * calls_in_collapsible_runs / read_calls, 2) if read_calls else None
        ),
        "tools": dict(tools.most_common(12)),
    }


def main() -> int:
    root = sys.argv[1] if len(sys.argv) > 1 else "."
    paths = sorted(
        set(glob.glob(os.path.join(root, "**", "wind.db"), recursive=True))
        | set(glob.glob(os.path.join(root, "**", "*.wind.db"), recursive=True))
    )
    paths = [p for p in paths if os.path.getsize(p) > 10_000]

    per_db = []
    for path in paths:
        result = analyse(path)
        if result and result["calls"]:
            per_db.append(result)

    if not per_db:
        print("no model_tool_calls rows found")
        return 1

    totals = Counter()
    merged_runs = Counter()
    merged_tools = Counter()
    for result in per_db:
        totals["batches"] += result["batches"]
        totals["calls"] += result["calls"]
        totals["multi_call_batches"] += result["multi_call_batches"]
        totals["read_calls"] += result["read_calls"]
        totals["read_runs"] += result["read_runs"]
        totals["collapsible_runs"] += result["collapsible_runs"]
        totals["calls_in_collapsible_runs"] += result["calls_in_collapsible_runs"]
        merged_runs.update(result["read_run_lengths"])
        merged_tools.update(result["tools"])

    print(f"databases with tool-call traces: {len(per_db)}\n")
    print("=== aggregate ===")
    print(f"model responses carrying tool calls : {totals['batches']}")
    print(f"of which more than one call         : {totals['multi_call_batches']}"
          f"  ({round(100.0 * totals['multi_call_batches'] / totals['batches'], 1)}%)")
    print(f"tool calls                          : {totals['calls']}")
    print(f"read-only calls                     : {totals['read_calls']}")
    print(f"read-only runs (maximal)            : {totals['read_runs']}")
    print(f"runs of length >= {MIN_RUN}                : {totals['collapsible_runs']}")
    print(f"read-only calls inside those runs   : {totals['calls_in_collapsible_runs']}"
          f"  ({round(100.0 * totals['calls_in_collapsible_runs'] / max(1, totals['read_calls']), 1)}%"
          " of all read-only calls)")

    print("\n=== read-only run length histogram (1 = nothing to collapse) ===")
    for length, count in sorted(merged_runs.items()):
        bar = "#" * min(40, count)
        print(f"  len {length:>2}: {count:>5}  {bar}")

    print("\n=== tools seen ===")
    for name, count in merged_tools.most_common(20):
        flag = "read-only" if name in READ_ONLY else "barrier"
        print(f"  {name:<24} {count:>6}  {flag}")

    print("\n=== per database (top 10 by tool calls) ===")
    for result in sorted(per_db, key=lambda r: -r["calls"])[:10]:
        print(
            f"  {result['db']}\n"
            f"      calls={result['calls']} batches={result['batches']} "
            f"multi={result['multi_call_batches']} read={result['read_calls']} "
            f"collapsible={result['collapsible_runs']} "
            f"in_runs={result['calls_in_collapsible_runs']} "
            f"share={result['share_read_calls_collapsible']}%"
        )

    out = os.path.join("benchmark_runs", "read_only_run_frequency.json")
    with open(out, "w", encoding="utf-8") as handle:
        json.dump(
            {
                "totals": dict(totals),
                "read_run_lengths": dict(sorted(merged_runs.items())),
                "tools": dict(merged_tools.most_common(30)),
                "per_db": per_db,
            },
            handle,
            indent=2,
        )
    print(f"\nwritten: {out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
