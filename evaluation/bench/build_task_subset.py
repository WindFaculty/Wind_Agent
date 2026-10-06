#!/usr/bin/env python3
"""Build a `--tasks-dir` holding only the fixtures this runner can grade.

WHY THIS EXISTS

    run_bench.py refuses to emit a score when a single task fails to produce a
    verdict (run_bench.py:1673-1686: `provider_calls_made < population_size`
    -> `ERRORED`, `score = None`). That is the right rule. But three of the 33
    committed fixtures can never produce one -- `evolution`, `unity` and `unreal`
    declare no `[scenarios].expected`, so asked_for() returns [] and
    runtime_runner.py:890 refuses with "a wrong answer and a right one are
    indistinguishable". Those three are not three model failures; they are three
    questions this instrument cannot ask.

    Left in the population they would veto the score of the 30 that CAN be
    asked. Dropping them silently would be worse: the resulting number would
    read as coverage of the committed dataset when it is 30/33.

SO THIS IS A FILTER WITH A RECEIPT, NOT A DELETE

    - The excluded set is DERIVED by calling runtime_runner.asked_for(), the
      same function runtime_runner.main() calls, so this script cannot drift
      from the instrument's own idea of "gradeable". Nothing is hand-listed.
    - Each excluded domain is written to the manifest with the reason string
      the runner itself produces, so the receipt is the runner's, not mine.
    - Every split must remain non-empty. run_bench.py:348-355 refuses a
      population that empties a split, and it is right to: a baseline that
      measured development only must not appear under a heading implying
      otherwise. Dropping three tasks must not do that by accident.
    - Fixtures are copied BYTE-IDENTICALLY. `task_set_digest`
      (run_bench.py:377) and the pin-time re-hash at run_bench.py:470-483 hash
      the files on disk, so a reformatted copy would produce a different
      population identity and a comparison refusal that names a digest change
      nobody made. Copies, never rewrites.
    - Every source digest is recorded, so a reader can prove the subset is the
      committed corpus minus three, not some other set of 30.

THE COPIES ARE NOT A SECOND SOURCE OF TRUTH

    They are byte-identical copies of committed fixtures, so committing them
    would put two copies of every task in the tree where only one can be
    reviewed. They are gitignored; this script and the manifest are not. To
    rebuild:  python evaluation/bench/build_task_subset.py

    Note also that this subset is a view for ONE instrument. `agent_runner.py`
    grades differently, and a subset justified against runtime_runner's rule is
    not automatically the right population for the harness-number run.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import shutil
import sys
import tomllib
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent.parent
TASKS = REPO / "evaluation" / "tasks"
DEFAULT_OUT = REPO / "evaluation" / "bench" / "tasks-gradeable"
MANIFEST = REPO / "evaluation" / "bench" / "tasks-gradeable.manifest.json"

sys.path.insert(0, str(REPO / "evaluation" / "bench" / "runner"))
import runtime_runner as rr  # noqa: E402  -- path is set immediately above
import source_qa

# run_bench.py:449 -- sha256(task_id)[:8] mod 100, banded 60/25/15. Named here
# only so this script can PROVE the subset still covers every split; the band
# edges are owned by run_bench.py and by
# evaluation/wind-evaluation/src/tasks/mod.rs:20-27, and re-deriving them here is
# not a second implementation of the rule, it is a check that the rule's output
# still has all three bands present.
SPLIT_BANDS = ((60, "DEVELOPMENT"), (85, "REGRESSION"), (100, "HOLDOUT"))


def split_of(task_id: str) -> str:
    bucket = int(hashlib.sha256(task_id.encode("utf-8")).hexdigest()[:8], 16) % 100
    for edge, name in SPLIT_BANDS:
        if bucket < edge:
            return name
    return "HOLDOUT"


def sha256_file(path: Path) -> str:
    return "sha256:" + hashlib.sha256(path.read_bytes()).hexdigest()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    parser.add_argument("--source-qa", action="store_true", help="use host source-QA contracts and pinned INVALID_TASK dispositions")
    parser.add_argument(
        "--check", action="store_true",
        help="verify the existing subset matches what this script would build; write nothing",
    )
    args = parser.parse_args()
    out: Path = args.out.resolve()

    included, excluded = [], []
    for domain_dir in sorted(d for d in TASKS.iterdir() if (d / "task.toml").is_file()):
        task = rr.load_task(REPO, domain_dir.name)
        spec = source_qa.contract(domain_dir.name) if args.source_qa else None
        if args.source_qa and not spec:
            raise ValueError(f"no source-QA contract for {domain_dir.name}")
        with open(domain_dir / "task.toml", "rb") as handle:
            parsed = tomllib.load(handle)
        record = {
            "domain": domain_dir.name,
            "task_id": parsed.get("task_id"),
            "split": split_of(str(parsed.get("task_id"))),
            "task_digest": sha256_file(domain_dir / "task.toml"),
            "oracle": str((parsed.get("fixture") or {}).get("oracle") or "oracle.json"),
        }
        record["oracle_digest"] = sha256_file(domain_dir / record["oracle"])
        # asked_for() is the runner's own function. `not task["asked"]` is
        # exactly the condition runtime_runner.main() refuses on, so this filter
        # cannot be wider or narrower than the instrument.
        if spec:
            record["status"] = spec["status"]
            record["reason"] = spec.get("reason")
        (excluded if (spec["status"] != "VALID" if spec else not task["asked"]) else included).append(record)

    counts = {name: 0 for name in ("DEVELOPMENT", "REGRESSION", "HOLDOUT")}
    for record in included:
        counts[record["split"]] += 1
    empty = [name for name, n in counts.items() if n == 0]
    if empty:
        print(f"REFUSING: excluding {len(excluded)} fixture(s) emptied split(s) {empty}.")
        print("  run_bench.py:348-355 refuses that population, and rightly: a baseline that")
        print("  measured one band must not be published under a heading implying all three.")
        return 1

    if args.check:
        problems = []
        for record in included:
            for name in ("task.toml", record["oracle"]):
                if not (out / record["domain"] / name).is_file():
                    problems.append(f"{record['domain']}/{name} missing")
        for record in excluded:
            if (out / record["domain"]).exists():
                problems.append(f"{record['domain']} is present but is excluded")
        print(f"subset: {len(included)} included, {len(excluded)} excluded, splits={counts}")
        for problem in problems:
            print(f"  MISMATCH: {problem}")
        if problems:
            return 1
        print("  matches what build_task_subset.py would write")
        return 0

    if out.exists():
        # NOT `rmtree`. The output is a directory of byte-identical copies of
        # committed files, so the only thing a rebuild can need to change is a
        # file whose source moved -- `copy2` overwrites those. Wiping the tree
        # first would mean a rebuild destroys anything a reader had dropped
        # beside it, in exchange for no correctness the overwrite does not
        # already give. A stale domain left behind by an earlier, different
        # filter is REPORTED rather than deleted: silently removing it would
        # make the script's effect depend on what it guessed.
        stale = sorted(
            d.name for d in out.iterdir()
            if d.is_dir() and not (out / d.name / "task.toml").is_file()
        )
        if stale:
            print(f"REFUSING: {out} holds directories that are not task copies: {stale}")
            print("  Move them aside yourself. This script never deletes: it cannot tell a")
            print("  stale copy from something a reader put there on purpose.")
            return 1

    for record in included:
        target = out / record["domain"]
        target.mkdir(parents=True, exist_ok=True)
        for name in ("task.toml", record["oracle"]):
            shutil.copy2(TASKS / record["domain"] / name, target / name)

    manifest = {
        "what_this_is": (
            "A --tasks-dir view holding the fixtures runtime_runner.py can grade. "
            "Byte-identical copies; the committed corpus is still evaluation/tasks/."
        ),
        "generated_by": "evaluation/bench/build_task_subset.py",
        "filter": "source_qa.contract(domain).status" if args.source_qa else "runtime_runner.asked_for(task) == []  (the runner's own function)",
        "answer_contract_version": source_qa.VERSION if args.source_qa else None,
        "out": out.relative_to(REPO).as_posix(),
        "included_count": len(included),
        "excluded_count": len(excluded),
        "split_counts": counts,
        "coverage_note": (
            f"{len(included)}/{len(included) + len(excluded)} of the committed dataset. "
            "Coverage is NOT 100% and must not be reported as such."
        ),
        "excluded": [
            {
                "domain": r["domain"],
                "task_id": r["task_id"],
                "split": r["split"],
                "task_digest": r["task_digest"],
                "status": r.get("status"),
                "reason": r.get("reason") or "declares no [scenarios].expected, so asked_for() is empty and "
                          "runtime_runner.py refuses: a wrong answer and a right one "
                          "would be indistinguishable",
            }
            for r in excluded
        ],
        "included": included,
    }
    receipt = out.with_suffix(".manifest.json") if args.source_qa else MANIFEST
    receipt.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")

    print(f"wrote {len(included)} fixture(s) to {out}")
    print(f"  excluded: {', '.join(r['domain'] for r in excluded)}")
    print(f"  splits: {counts}")
    print(f"  manifest: {receipt.relative_to(REPO)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
