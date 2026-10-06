#!/usr/bin/env python3
"""Compare two recorded arms offline. No network calls or implicit live runs."""
from __future__ import annotations
import argparse
import json
from pathlib import Path
import parity


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--protocol", type=Path, default=parity.DEFAULT_PROTOCOL)
    parser.add_argument("--mode", choices=("A", "B", "C"), required=True)
    parser.add_argument("--left", type=Path, required=True, help="normalized arm JSON containing arm, records, manifest or identity")
    parser.add_argument("--right", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        protocol = parity.load_protocol(args.protocol)
        left = json.loads(args.left.read_text(encoding="utf-8"))
        right = json.loads(args.right.read_text(encoding="utf-8"))
        report = parity.compare_arms(protocol, args.mode, left, right)
    except (parity.ProtocolError, ValueError, TypeError, KeyError, OSError) as exc:
        parser.error(str(exc))
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2, ensure_ascii=False, allow_nan=False) + "\n", encoding="utf-8")
    print(json.dumps({"mode": args.mode, "verdict": report["verdict"]["verdict"], "may_claim_parity": report["verdict"]["may_claim_parity"], "report": str(args.output)}))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
