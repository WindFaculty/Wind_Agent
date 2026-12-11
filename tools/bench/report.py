"""Summarise results.jsonl for one model: per-instance table and retention on the common set.

Usage: python -I report.py <provider/model> [ids-file] [--json] [--wa=windagent@f0] [--exclude=id,id]
Excluded instances (e.g. a run that reached the network, see netcheck.py) are dropped for both harnesses.
Reads SWE_BENCH_HOME/results.jsonl; the last record per (harness, instance) wins.
"""
from __future__ import annotations

import json
import os
import sys
from pathlib import Path


def load(model: str) -> dict[tuple[str, str], dict]:
    path = Path(os.environ["SWE_BENCH_HOME"]) / "results.jsonl"
    last: dict[tuple[str, str], dict] = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        if not line.strip():
            continue
        row = json.loads(line)
        if row["model"] == model:
            last[(row["harness"], row["instance_id"])] = row
    return last


def summarise(model: str, ids: list[str], wa_label: str = "windagent") -> dict:
    last = load(model)
    rows = []
    for iid in ids:
        wa, di = last.get((wa_label, iid)), last.get(("direct", iid))
        rows.append({
            "instance_id": iid,
            "windagent": None if wa is None else bool(wa["resolved"]),
            "direct": None if di is None else bool(di["resolved"]),
            "windagent_secs": None if wa is None else wa["wall_secs"],
            "direct_secs": None if di is None else di["wall_secs"],
            "windagent_net": [] if wa is None else wa["meta"].get("net_attempts", []),
            "direct_net": [] if di is None else di["meta"].get("net_attempts", []),
        })
    common = [r for r in rows if r["windagent"] is not None and r["direct"] is not None]
    wa_ok = sum(r["windagent"] for r in common)
    di_ok = sum(r["direct"] for r in common)
    return {
        "model": model,
        "instances": len(ids),
        "windagent_done": sum(r["windagent"] is not None for r in rows),
        "direct_done": sum(r["direct"] is not None for r in rows),
        "common": len(common),
        "windagent_resolved": wa_ok,
        "direct_resolved": di_ok,
        "retention": round(wa_ok / di_ok, 3) if di_ok else None,
        "only_windagent": [r["instance_id"] for r in common if r["windagent"] and not r["direct"]],
        "only_direct": [r["instance_id"] for r in common if r["direct"] and not r["windagent"]],
        "rows": rows,
    }


def main() -> int:
    wa_label = next((a.split("=", 1)[1] for a in sys.argv[1:] if a.startswith("--wa=")), "windagent")
    excluded = {i for a in sys.argv[1:] if a.startswith("--exclude=") for i in a.split("=", 1)[1].split(",") if i}
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    model = args[0]
    ids_file = Path(args[1]) if len(args) > 1 else Path(__file__).with_name("sympy27.txt")
    ids = [i for i in ids_file.read_text(encoding="utf-8").split() if i not in excluded]
    s = summarise(model, ids, wa_label)
    if "--json" in sys.argv:
        print(json.dumps(s, indent=1))
        return 0
    mark = {True: "yes", False: "no", None: "-"}
    print(f"{'instance':<22} {'windagent':>9} {'direct':>7} {'wa s':>7} {'direct s':>8}")
    for r in s["rows"]:
        print(f"{r['instance_id']:<22} {mark[r['windagent']]:>9} {mark[r['direct']]:>7} "
              f"{r['windagent_secs'] or '-':>7} {r['direct_secs'] or '-':>8}")
    print(f"\ncommon {s['common']}: windagent {s['windagent_resolved']}, direct {s['direct_resolved']}, "
          f"retention {s['retention']}")
    print(f"only windagent: {s['only_windagent']}\nonly direct: {s['only_direct']}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
