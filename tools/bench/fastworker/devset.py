"""Builds the LiveCodeBench development set: 40 problems of test5.jsonl (never the test6 test set).

  python -I devset.py <test5.jsonl>

Source: https://huggingface.co/datasets/livecodebench/code_generation_lite (test5.jsonl).
Writes $FW_HOME/data/dev/lcb-dev.jsonl, stratified by difficulty with a fixed seed.
"""
from __future__ import annotations

import json
import os
import random
import sys
from pathlib import Path

SIZE = 40
SEED = 20261222


def pick(difficulties: dict[str, str], size: int = SIZE, seed: int = SEED) -> list[str]:
    """Ids sampled from each difficulty in proportion to its share (largest remainder)."""
    groups: dict[str, list[str]] = {}
    for pid in sorted(difficulties):
        groups.setdefault(difficulties[pid], []).append(pid)
    shares = {d: size * len(ids) / len(difficulties) for d, ids in groups.items()}
    counts = {d: int(share) for d, share in shares.items()}
    for d in sorted(groups, key=lambda d: (counts[d] - shares[d], d))[: size - sum(counts.values())]:
        counts[d] += 1
    rng = random.Random(seed)
    return sorted(pid for d in sorted(groups) for pid in rng.sample(groups[d], counts[d]))


def main() -> int:
    source = Path(sys.argv[1])
    home = Path(os.environ.get("FW_HOME", "D:/data/fast-worker"))
    with open(home / "data" / "lcb_test6.jsonl", encoding="utf-8") as f:
        test_ids = {json.loads(line)["question_id"] for line in f if line.strip()}
    difficulties = {}
    with open(source, encoding="utf-8") as f:
        for line in f:
            row = json.loads(line)
            if row["question_id"] not in test_ids:
                difficulties[row["question_id"]] = row["difficulty"]
    chosen = set(pick(difficulties))
    target = home / "data" / "dev" / "lcb-dev.jsonl"
    target.parent.mkdir(parents=True, exist_ok=True)
    tmp = target.with_suffix(".tmp")
    with open(source, encoding="utf-8") as f, open(tmp, "w", encoding="utf-8") as out:
        for line in f:
            if json.loads(line)["question_id"] in chosen:
                out.write(line)
    os.replace(tmp, target)
    counts: dict[str, int] = {}
    for pid in chosen:
        counts[difficulties[pid]] = counts.get(difficulties[pid], 0) + 1
    print(f"{len(chosen)} problems -> {target}: {counts}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
