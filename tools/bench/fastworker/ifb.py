"""IFBench: prompts are sent verbatim; grading is AllenAI's evaluation_lib.py, unmodified."""
from __future__ import annotations

import contextlib
import copy
import hashlib
import importlib
import json
import pickle
import socket
import sys
import types
from pathlib import Path


def load(src_dir: Path) -> dict[str, dict]:
    with open(src_dir / "data" / "IFBench_test.jsonl", encoding="utf-8") as f:
        rows = [json.loads(line) for line in f if line.strip()]
    return {str(r["key"]): r for r in rows}


def messages(row: dict) -> list[dict]:
    return [{"role": "user", "content": row["prompt"]}]


# The development set (ifb_dev.py) is graded by AllenAI's IFEvalG checkers. They are downloaded, not
# ours, so only these exact files run, and they run without network or pickle.
IFEVALG_FILES = {"instructions.py": "ad89968ab6fab66e", "instructions_registry.py": "269ad2a86aaf5ce4",
                 "instructions_util.py": "b0b21dd189474071"}


def _blocked(*args, **kwargs):
    raise RuntimeError("blocked while running downloaded checkers: network or pickle")


@contextlib.contextmanager
def guarded():
    targets = [(socket.socket, "connect"), (socket, "create_connection"), (socket, "getaddrinfo"),
               (pickle, "load"), (pickle, "loads")]
    saved = [(owner, name, getattr(owner, name)) for owner, name in targets]
    try:
        for owner, name in targets:
            setattr(owner, name, _blocked)
        yield
    finally:
        for owner, name, value in saved:
            setattr(owner, name, value)


def ifevalg(folder: Path):
    """The IFEvalG instruction registry, imported in place from `folder`."""
    if loaded := sys.modules.get("open_instruct.IFEvalG.instructions_registry"):
        return loaded
    for name, digest in IFEVALG_FILES.items():
        if not hashlib.sha256((folder / name).read_bytes()).hexdigest().startswith(digest):
            raise ValueError(f"{folder / name} is not the reviewed file")
    for name, path in (("open_instruct", []), ("open_instruct.IFEvalG", [str(folder)])):
        package = types.ModuleType(name)
        package.__path__ = path
        sys.modules[name] = package
    before, sys.dont_write_bytecode = sys.dont_write_bytecode, True
    try:
        with guarded():
            import nltk
            util = importlib.import_module("open_instruct.IFEvalG.instructions_util")
            # punkt_tab is plain tables; upstream asks for the pickled english.pickle.
            util._get_sentence_tokenizer = lambda: nltk.tokenize.PunktTokenizer("english")
            return importlib.import_module("open_instruct.IFEvalG.instructions_registry")
    finally:
        sys.dont_write_bytecode = before


def grade(src_dir: Path, row: dict, answer: str) -> dict:
    if str(src_dir) not in sys.path:
        sys.path.append(str(src_dir))
    import evaluation_lib

    registry, guard = None, contextlib.nullcontext()
    if row.get("grader") == "ifevalg":
        registry, guard = ifevalg(src_dir.parent / "data" / "dev" / "src" / "IFEvalG"), guarded()
    inp = evaluation_lib.InputExample(key=row["key"], instruction_id_list=row["instruction_id_list"],
                                      prompt=row["prompt"], kwargs=copy.deepcopy(row["kwargs"]))
    responses = {row["prompt"]: answer}
    # Same order as run_eval.py: the strict pass also drops the None kwargs that loose relies on.
    # For the development set the same strict and loose rules read the IFEvalG registry instead.
    original = evaluation_lib.instructions_registry
    try:
        if registry:
            evaluation_lib.instructions_registry = registry
        with guard:
            strict = evaluation_lib.test_instruction_following_strict(inp, responses)
            loose = evaluation_lib.test_instruction_following_loose(inp, responses)
    finally:
        evaluation_lib.instructions_registry = original
    return {"passed": loose.follow_all_instructions, "strict": strict.follow_all_instructions,
            "loose_list": loose.follow_instruction_list, "strict_list": strict.follow_instruction_list}
