"""Per-trial forensic inspector (Terminal-Bench campaign).

Prints the ordered model-request timeline, the tool-call timeline, the
verification runs and the last assistant message recorded in the durable
session database of one harbor trial. Used to reconstruct "last known good
state -> first causal failure" for every failed task.

Usage:
    python inspect_trial.py <trial_dir> [--requests N] [--tools N]
"""

from __future__ import annotations

import argparse
import json
import shutil
import sqlite3
import tempfile
from pathlib import Path


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trial_dir", type=Path)
    parser.add_argument("--requests", type=int, default=40)
    parser.add_argument("--tools", type=int, default=40)
    args = parser.parse_args()

    state = args.trial_dir / "agent" / "wind-state"
    if not (state / "wind.db").is_file():
        print(f"no wind.db under {state}")
        return 1
    tmp = Path(tempfile.mkdtemp(prefix="inspect-trial-"))
    for suffix in ("", "-wal", "-shm"):
        candidate = Path(str(state / "wind.db") + suffix)
        if candidate.is_file():
            shutil.copy2(candidate, tmp / candidate.name)
    conn = sqlite3.connect(f"file:{tmp / 'wind.db'}?mode=ro", uri=True)
    conn.row_factory = sqlite3.Row

    print("== model requests (ordered) ==")
    rows = conn.execute(
        "SELECT request_id, attempt, state, finish_reason, error_kind, error_code, "
        "error_message_safe, dispatched_at, finished_at, provider_model_id "
        "FROM model_requests ORDER BY requested_at"
    ).fetchall()
    for index, row in enumerate(rows[: args.requests]):
        print(
            f"  [{index:02d}] {row['request_id']} attempt={row['attempt']} state={row['state']} "
            f"finish={row['finish_reason']} err={row['error_kind']}/{row['error_code']} "
            f"model={row['provider_model_id']} end={row['finished_at']}"
        )
        if row["error_message_safe"]:
            print(f"        error: {str(row['error_message_safe'])[:300]}")

    print("\n== model usage per request ==")
    for row in conn.execute(
        "SELECT request_id, input_tokens, output_tokens, cache_read_tokens, "
        "cache_write_tokens, reasoning_tokens, total_tokens FROM model_usage"
    ):
        print(f"  {dict(row)}")

    print("\n== tool calls ==")
    rows = conn.execute(
        "SELECT c.tool_name, c.status, c.arguments_json, o.state, o.policy_outcome, "
        "o.error_kind, o.error_code, a.execution_outcome, a.exit_code, a.error_json "
        "FROM model_tool_calls c "
        "LEFT JOIN tool_operations o ON o.tool_call_id = c.call_id "
        "LEFT JOIN tool_attempts a ON a.operation_id = o.operation_id "
        "ORDER BY c.created_at"
    ).fetchall()
    for index, row in enumerate(rows[: args.tools]):
        arguments = str(row["arguments_json"] or "")[:160]
        outcome = row["execution_outcome"] or row["error_kind"] or row["policy_outcome"] or ""
        print(
            f"  [{index:02d}] {row['tool_name']} status={row['status']} "
            f"outcome={outcome} exit={row['exit_code']} args={arguments}"
        )
        if row["error_json"]:
            print(f"        error: {str(row['error_json'])[:300]}")

    print("\n== verification runs ==")
    for row in conn.execute(
        "SELECT verification_id, state, plan_version, criteria_json, result_json, "
        "started_at, finished_at FROM verification_runs ORDER BY started_at"
    ):
        print(f"  state={row['state']} plan={row['plan_version']}")
        print(f"    criteria: {str(row['criteria_json'])[:500]}")
        print(f"    result:   {str(row['result_json'])[:800]}")

    print("\n== turns ==")
    for row in conn.execute("SELECT * FROM turns"):
        print(f"  {dict(row)}")

    print("\n== last assistant text blocks ==")
    rows = conn.execute(
        "SELECT ordinal, role, blocks_json FROM turn_messages ORDER BY ordinal DESC LIMIT 6"
    ).fetchall()
    for row in rows:
        try:
            blocks = json.loads(row["blocks_json"] or "[]")
        except ValueError:
            blocks = []
        kinds = [b.get("type") for b in blocks if isinstance(b, dict)]
        texts = "\n".join(
            str(b.get("text") or "") for b in blocks if isinstance(b, dict) and b.get("text")
        )
        print(f"  ordinal={row['ordinal']} role={row['role']} blocks={kinds}")
        if texts:
            print(f"    {texts[:700]}")
    conn.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
