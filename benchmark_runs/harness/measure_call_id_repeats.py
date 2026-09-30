"""Does a `chat` re-entry actually re-dispatch the same `tool_call_id`?

T.14 of docs/codex-adoption-plan.md ends on a precondition it could not settle:
the dedup lock for P2.2 can only be built once it is known whether a resumed
chat re-issues the *same* tool call id, because

  * if it does, `tool_results.tool_call_id` UNIQUE plus the existing
    `get_by_call` are the whole lock;
  * if it does not, dedup keyed on `tool_call_id` is dedup on a key that never
    repeats, and the key would have to be `(tool_id, arguments_hash, session)` --
    a different design with a new question attached (does it also suppress a
    deliberate repeat?).

So: count, over every trace in the corpus, how many tool call ids occur more
than once, and where the repeat shows up -- the normalized request row, the
operation ledger, or the result table. A repeat that never reaches
`tool_operations` is a model that re-issued the call; a repeat that *does* reach
it is the double dispatch the lock is supposed to prevent.

Read-only. Every connection is opened `mode=ro`.
"""

import glob
import os
import sqlite3
import sys
from collections import Counter

OUT = os.path.join("benchmark_runs", "tool_call_id_repeats.json")


def tables(conn):
    names = {
        row[0]
        for row in conn.execute("SELECT name FROM sqlite_master WHERE type='table'")
    }
    return names


def has_column(conn, table, column):
    try:
        rows = conn.execute(f"PRAGMA table_info({table})").fetchall()
    except sqlite3.Error:
        return False
    return any(row[1] == column for row in rows)


def analyse(db_path):
    try:
        conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
    except sqlite3.Error:
        return None
    try:
        present = tables(conn)
        result = {"db": db_path}
        for table, key, label in (
            ("model_tool_calls", "call_id", "model_tool_calls"),
            ("tool_operations", "tool_call_id", "tool_operations"),
            ("tool_results", "tool_call_id", "tool_results"),
        ):
            if table not in present or not has_column(conn, table, key):
                result[label] = None
                continue
            try:
                total, distinct = conn.execute(
                    f"SELECT COUNT(*), COUNT(DISTINCT {key}) FROM {table}"
                ).fetchone()
                repeats = conn.execute(
                    f"SELECT COUNT(*) FROM (SELECT {key} FROM {table} "
                    f"GROUP BY {key} HAVING COUNT(*) > 1)"
                ).fetchone()[0]
                worst = 0
                for (count,) in conn.execute(
                    f"SELECT COUNT(*) c FROM {table} GROUP BY {key} HAVING c > 1 ORDER BY c DESC LIMIT 1"
                ):
                    worst = count
            except sqlite3.Error:
                result[label] = None
                continue
            result[label] = {
                "rows": total,
                "distinct_keys": distinct,
                "repeated_keys": repeats,
                "max_multiplicity": worst,
            }
        return result
    finally:
        conn.close()


def main() -> int:
    root = sys.argv[1] if len(sys.argv) > 1 else "."
    paths = sorted(
        set(glob.glob(os.path.join(root, "**", "wind.db"), recursive=True))
        | set(glob.glob(os.path.join(root, "**", "*.wind.db"), recursive=True))
    )
    paths = [p for p in paths if os.path.getsize(p) > 10_000]

    totals = {}
    interesting = []
    for path in paths:
        result = analyse(path)
        if not result:
            continue
        for label in ("model_tool_calls", "tool_operations", "tool_results"):
            entry = result.get(label)
            if not entry:
                continue
            bucket = totals.setdefault(label, Counter())
            bucket["rows"] += entry["rows"]
            bucket["distinct_keys"] += entry["distinct_keys"]
            bucket["repeated_keys"] += entry["repeated_keys"]
            if entry["max_multiplicity"] > bucket["max_multiplicity"]:
                bucket["max_multiplicity"] = entry["max_multiplicity"]
        if any(
            (result.get(label) or {}).get("repeated_keys")
            for label in ("model_tool_calls", "tool_operations", "tool_results")
        ):
            interesting.append(result)

    print(f"databases scanned: {len(paths)}\n")
    print("=== does a tool call id ever repeat? ===")
    for label, bucket in sorted(totals.items()):
        print(
            f"{label:<20} rows={bucket['rows']:>6}  "
            f"distinct keys={bucket['distinct_keys']:>6}  "
            f"keys seen more than once={bucket['repeated_keys']:>4}  "
            f"worst multiplicity={bucket['max_multiplicity']}"
        )

    if not interesting:
        print(
            "\nNOT ONE repeated key in any table, in any database.\n"
            "A `chat` re-entry has therefore never been observed re-dispatching\n"
            "the same tool call id in this corpus."
        )
    else:
        print(f"\ndatabases with a repeated key: {len(interesting)}")
        for result in interesting[:15]:
            parts = []
            for label in ("model_tool_calls", "tool_operations", "tool_results"):
                entry = result.get(label)
                if entry and entry["repeated_keys"]:
                    parts.append(
                        f"{label}: {entry['repeated_keys']} repeated keys "
                        f"(max {entry['max_multiplicity']}x)"
                    )
            print(f"  {result['db']}\n      " + "; ".join(parts))

    with open(OUT, "w", encoding="utf-8") as handle:
        import json

        json.dump(
            {
                "totals": {k: dict(v) for k, v in totals.items()},
                "databases_with_repeats": interesting,
            },
            handle,
            indent=2,
        )
    print(f"\nwritten: {OUT}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
