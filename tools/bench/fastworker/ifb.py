"""IFBench: prompts are sent verbatim; grading is AllenAI's evaluation_lib.py, unmodified."""
from __future__ import annotations

import copy
import json
import sys
from pathlib import Path


def load(src_dir: Path) -> dict[str, dict]:
    with open(src_dir / "data" / "IFBench_test.jsonl", encoding="utf-8") as f:
        rows = [json.loads(line) for line in f if line.strip()]
    return {str(r["key"]): r for r in rows}


def messages(row: dict) -> list[dict]:
    return [{"role": "user", "content": row["prompt"]}]


def grade(src_dir: Path, row: dict, answer: str) -> dict:
    if str(src_dir) not in sys.path:
        sys.path.append(str(src_dir))
    import evaluation_lib

    inp = evaluation_lib.InputExample(key=row["key"], instruction_id_list=row["instruction_id_list"],
                                      prompt=row["prompt"], kwargs=copy.deepcopy(row["kwargs"]))
    responses = {row["prompt"]: answer}
    # Same order as run_eval.py: the strict pass also drops the None kwargs that loose relies on.
    strict = evaluation_lib.test_instruction_following_strict(inp, responses)
    loose = evaluation_lib.test_instruction_following_loose(inp, responses)
    return {"passed": loose.follow_all_instructions, "strict": strict.follow_all_instructions,
            "loose_list": loose.follow_instruction_list, "strict_list": strict.follow_instruction_list}
