"""P34.3.3 replay invariant + P34.3.4 artifact integrity checker.

Reads the durable session database (`.wind/state/wind.db`) and the runtime
journals (`.wind/runtime/logs/*.jsonl`) that wind_agent.py 0.2.0 downloads for
every trial, then verifies the provider-history invariants:

  * every assistant tool_call has exactly one matching tool result
    (matching tool_call_id; provider id when available, canonical id otherwise)
  * no duplicate tool_call / tool_result id inside a turn
  * no orphan tool result
  * no malformed assistant tool_call (no correlatable id)
  * no duplicate `provider_call_id` in the canonical registry
  * replay HTTP 400 == 0 (scanned from the runtime journals)

Usage:
    python check_replay.py <run_dir> [--json report.json] [--md report.md]

`<run_dir>` is a harbor job directory; every immediate subdirectory that
contains an `agent/wind-state` folder is treated as a trial.
"""

from __future__ import annotations

import argparse
import json
import shutil
import sqlite3
import sys
import tempfile
from pathlib import Path

VERDICT_PASS = "PASS"
VERDICT_FAIL = "FAIL"
VERDICT_NO_STATE = "NO_STATE"


def _read_blocks(raw: str) -> list[dict] | None:
    try:
        value = json.loads(raw)
    except (TypeError, ValueError):
        return None
    return value if isinstance(value, list) else None


def _wire_id(provider_call_id: str | None, call_id: str) -> str:
    return provider_call_id or call_id


def _scan_journals(journal_dir: Path) -> dict:
    """Count provider HTTP 400 / replay signatures in the runtime journals."""
    findings: list[str] = []
    events_seen = 0
    if not journal_dir.is_dir():
        return {"events": 0, "replay_400": 0, "findings": ["journal directory missing"]}
    for path in sorted(journal_dir.glob("*.jsonl")):
        try:
            lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError as exc:
            findings.append(f"{path.name}: unreadable ({exc})")
            continue
        for line in lines:
            line = line.strip()
            if not line:
                continue
            events_seen += 1
            lower = line.lower()
            if "replay" in lower or '"400"' in lower or " 400 " in lower:
                try:
                    payload = json.loads(line)
                except ValueError:
                    findings.append(f"{path.name}: replay/400 signature in unparsed line")
                    continue
                fields = payload.get("fields", {}) if isinstance(payload, dict) else {}
                if isinstance(fields, dict):
                    code = str(fields.get("error_code") or fields.get("code") or "")
                    event = str(fields.get("event") or "")
                else:
                    code = event = ""
                if "400" in code or "replay" in event.lower() or "replay" in code.lower():
                    findings.append(
                        f"{path.name}: event={event!r} code={code!r} matches replay/400"
                    )
    return {
        "events": events_seen,
        "replay_400": len(findings),
        "findings": findings,
    }


def _copy_db(state_dir: Path, destination: Path) -> Path | None:
    source = state_dir / "wind.db"
    if not source.is_file():
        return None
    destination.mkdir(parents=True, exist_ok=True)
    for suffix in ("", "-wal", "-shm"):
        candidate = Path(str(source) + suffix)
        if candidate.is_file():
            shutil.copy2(candidate, destination / candidate.name)
    return destination / "wind.db"


def _check_trial(trial_dir: Path) -> dict:
    result: dict = {
        "trial": trial_dir.name,
        "verdict": VERDICT_NO_STATE,
        "counts": {},
        "violations": [],
        "provider_errors": [],
        "journal": {"events": 0, "replay_400": 0, "findings": []},
    }

    agent_dir = trial_dir / "agent"
    journals = _scan_journals(agent_dir / "wind-runtime-logs")
    result["journal"] = journals
    if journals["replay_400"]:
        result["violations"].append(f"replay/400 signatures: {journals['replay_400']}")

    state_dir = agent_dir / "wind-state"
    with tempfile.TemporaryDirectory(prefix="wind-replay-") as tmp:
        db_path = _copy_db(state_dir, Path(tmp))
        if db_path is None:
            result["violations"].append("wind.db missing")
            return result
        try:
            conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
        except sqlite3.Error as exc:
            result["violations"].append(f"wind.db unreadable: {exc}")
            return result
        try:
            conn.row_factory = sqlite3.Row
            counts: dict = {}

            rows = conn.execute(
                "SELECT state, error_kind, error_code, COUNT(*) AS n "
                "FROM model_requests GROUP BY state, error_kind, error_code"
            ).fetchall()
            counts["model_requests"] = sum(row["n"] for row in rows)
            for row in rows:
                if row["state"] in ("FAILED", "INTERRUPTED"):
                    result["provider_errors"].append(
                        {
                            "state": row["state"],
                            "error_kind": row["error_kind"],
                            "error_code": row["error_code"],
                            "count": row["n"],
                        }
                    )

            counts["turns"] = conn.execute("SELECT COUNT(*) FROM turns").fetchone()[0]
            counts["sessions"] = conn.execute("SELECT COUNT(*) FROM sessions").fetchone()[0]

            tool_rows = conn.execute(
                "SELECT call_id, request_id, turn_id, provider_call_id, tool_name, status "
                "FROM model_tool_calls ORDER BY turn_id, call_id"
            ).fetchall()
            counts["canonical_tool_calls"] = len(tool_rows)

            seen_provider: dict[tuple[str, str], int] = {}
            for row in tool_rows:
                provider = row["provider_call_id"]
                if provider:
                    key = (row["turn_id"], provider)
                    seen_provider[key] = seen_provider.get(key, 0) + 1
            duplicates = {key: n for key, n in seen_provider.items() if n > 1}
            if duplicates:
                result["violations"].append(
                    f"duplicate provider_call_id per turn: {duplicates}"
                )

            expected_by_turn: dict[str, set[str]] = {}
            for row in tool_rows:
                wire = _wire_id(row["provider_call_id"], row["call_id"])
                expected_by_turn.setdefault(row["turn_id"], set()).add(wire)

            messages = conn.execute(
                "SELECT turn_id, ordinal, role, blocks_json FROM turn_messages "
                "ORDER BY turn_id, ordinal"
            ).fetchall()
            counts["turn_messages"] = len(messages)

            call_positions: dict[str, dict[str, int]] = {}
            result_positions: dict[str, dict[str, int]] = {}
            malformed = 0
            for message in messages:
                blocks = _read_blocks(message["blocks_json"])
                if blocks is None:
                    result["violations"].append(
                        f"malformed blocks_json at turn={message['turn_id']} "
                        f"ordinal={message['ordinal']}"
                    )
                    malformed += 1
                    continue
                turn = message["turn_id"]
                for block in blocks:
                    if not isinstance(block, dict):
                        malformed += 1
                        continue
                    block_type = str(block.get("type") or "")
                    if block_type == "tool_call":
                        provider = block.get("provider_call_id")
                        if provider is None:
                            # No provider id: legal only when the canonical
                            # registry supplies the correlation (checked below).
                            continue
                        wire = str(provider)
                        slot = call_positions.setdefault(turn, {})
                        slot[wire] = slot.get(wire, 0) + 1
                    elif block_type == "tool_result":
                        wire = block.get("tool_call_id")
                        if not isinstance(wire, str) or not wire:
                            malformed += 1
                            continue
                        slot = result_positions.setdefault(turn, {})
                        slot[wire] = slot.get(wire, 0) + 1

            for turn, calls in call_positions.items():
                for wire, count in calls.items():
                    if count > 1:
                        result["violations"].append(
                            f"duplicate assistant tool_call id turn={turn} id={wire} n={count}"
                        )
            for turn, results in result_positions.items():
                for wire, count in results.items():
                    if count > 1:
                        result["violations"].append(
                            f"duplicate tool result id turn={turn} id={wire} n={count}"
                        )

            missing = 0
            orphan = 0
            for turn, expected in expected_by_turn.items():
                results = result_positions.get(turn, {})
                calls = call_positions.get(turn, {})
                for wire in sorted(expected):
                    if wire not in results:
                        missing += 1
                        result["violations"].append(
                            f"missing tool result turn={turn} tool_call_id={wire}"
                        )
                for wire in results:
                    if wire not in expected:
                        orphan += 1
                        result["violations"].append(
                            f"orphan tool result turn={turn} tool_call_id={wire}"
                        )
                for wire in calls:
                    if wire not in expected:
                        result["violations"].append(
                            f"assistant tool_call without canonical registry row "
                            f"turn={turn} provider_call_id={wire}"
                        )
            if malformed:
                result["violations"].append(f"malformed history blocks: {malformed}")

            counts.update({"missing_results": missing, "orphan_results": orphan})
            result["counts"] = counts
        finally:
            conn.close()

    result["verdict"] = VERDICT_FAIL if result["violations"] else VERDICT_PASS
    return result


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run_dir", type=Path)
    parser.add_argument("--json", dest="json_out", type=Path, default=None)
    parser.add_argument("--md", dest="md_out", type=Path, default=None)
    args = parser.parse_args()

    trials = []
    for child in sorted(args.run_dir.iterdir()):
        if child.is_dir() and (child / "agent").is_dir():
            trials.append(_check_trial(child))

    checked = [t for t in trials if t["verdict"] != VERDICT_NO_STATE]
    failed = [t for t in checked if t["verdict"] == VERDICT_FAIL]
    missing_state = [t for t in trials if t["verdict"] == VERDICT_NO_STATE]
    report = {
        "run_dir": str(args.run_dir),
        "trials_total": len(trials),
        "trials_checked": len(checked),
        "trials_failed": len(failed),
        "trials_without_state": len(missing_state),
        "verdict": VERDICT_FAIL if failed else VERDICT_PASS,
        "trials": trials,
    }

    print(json.dumps(report, indent=2))
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(report, indent=2), encoding="utf-8")
    if args.md_out:
        lines = [
            "# P34.3.3 replay invariant report",
            "",
            f"- run: `{args.run_dir}`",
            f"- verdict: **{report['verdict']}**",
            f"- trials: {report['trials_total']} "
            f"(checked {report['trials_checked']}, "
            f"failed {report['trials_failed']}, "
            f"no-state {report['trials_without_state']})",
            "",
            "| trial | verdict | missing result | orphan result | replay/400 | notes |",
            "| --- | --- | ---: | ---: | ---: | --- |",
        ]
        for trial in trials:
            counts = trial["counts"]
            lines.append(
                "| {trial} | {verdict} | {missing} | {orphan} | {replay} | {notes} |".format(
                    trial=trial["trial"],
                    verdict=trial["verdict"],
                    missing=counts.get("missing_results", ""),
                    orphan=counts.get("orphan_results", ""),
                    replay=trial["journal"]["replay_400"],
                    notes="; ".join(trial["violations"]) or "-",
                )
            )
        args.md_out.parent.mkdir(parents=True, exist_ok=True)
        args.md_out.write_text("\n".join(lines) + "\n", encoding="utf-8")

    return 0 if report["verdict"] == VERDICT_PASS and not missing_state else 1


if __name__ == "__main__":
    sys.exit(main())
