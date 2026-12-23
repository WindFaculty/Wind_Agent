"""LiveCodeBench v6 (test6.jsonl): prompt, answer extraction and grading.

Prompt and comparison follow lcb_runner/prompts/code_generation.py, utils/extraction_utils.py and
evaluation/testing_util.py of LiveCodeBench. Differences: each test runs in its own process
(a stdin solution runs as a normal script), with a 6 s limit per test.
"""
from __future__ import annotations

import ast
import base64
import functools
import hashlib
import io
import json
import os
import pickle
import subprocess
import sys
import tempfile
import zlib
from decimal import Decimal
from pathlib import Path

import sandbox

HERE = Path(__file__).resolve().parent
TEST_TIMEOUT = 6.0
# The WindAgent worker tries its solution with the system python, which has these packages; the grading
# interpreter must have the same versions, for both arms.
PACKAGES = {"numpy": "2.5.4", "networkx": "3.7"}

SYSTEM = ("You are an expert Python programmer. You will be given a question (problem specification) and will "
          "generate a correct Python program that matches the specification and passes all tests.")
WITH_STARTER = ("You will use the following starter code to write the solution to the problem and enclose your "
                "code within delimiters.")
WITHOUT_STARTER = ("Read the inputs from stdin solve the problem and write the answer to stdout (do not directly "
                   "test on the sample inputs). Enclose your code within delimiters as follows. Ensure that when "
                   "the python program runs, it reads the inputs, runs the algorithm and writes output to STDOUT.")


def load(data_dir: Path) -> dict[str, dict]:
    with open(data_dir / "lcb_test6.jsonl", encoding="utf-8") as f:
        rows = [json.loads(line) for line in f if line.strip()]
    return {r["question_id"]: r for r in rows}


def messages(row: dict) -> list[dict]:
    prompt = f"### Question:\n{row['question_content']}\n\n"
    if row["starter_code"]:
        prompt += f"### Format: {WITH_STARTER}\n```python\n{row['starter_code']}\n```\n\n"
    else:
        prompt += f"### Format: {WITHOUT_STARTER}\n```python\n# YOUR CODE HERE\n```\n\n"
    prompt += "### Answer: (use the provided format with backticks)\n\n"
    return [{"role": "system", "content": SYSTEM}, {"role": "user", "content": prompt}]


def extract_code(answer: str) -> str:
    lines = answer.split("\n")
    fences = [i for i, line in enumerate(lines) if "```" in line]
    if len(fences) < 2:
        return ""
    return "\n".join(lines[fences[-2] + 1:fences[-1]])


class _NoGlobals(pickle.Unpickler):
    def find_class(self, module, name):
        raise pickle.UnpicklingError(f"global {module}.{name} is blocked")


def decode_private(text: str) -> list[dict]:
    try:
        return json.loads(text)
    except ValueError:
        raw = zlib.decompress(base64.b64decode(text))
        return json.loads(_NoGlobals(io.BytesIO(raw)).load())


def tests_of(row: dict) -> list[dict]:
    return json.loads(row["public_test_cases"]) + decode_private(row["private_test_cases"])


def grading_python(python: str | None = None) -> str:
    return python or os.environ.get("FW_PYTHON") or sys.executable


@functools.lru_cache
def _environment(python: str) -> dict:
    code = ("import importlib.metadata as m, json, sys\n"
            "have = {d.metadata['Name'].lower(): d.version for d in m.distributions()}\n"
            "print(json.dumps({'python': sys.version.split()[0],\n"
            "                  'packages': {n: have.get(n) for n in sys.argv[1:]}}))")
    done = subprocess.run([python, "-I", "-c", code, *PACKAGES], capture_output=True, text=True, check=True)
    return json.loads(done.stdout)


def grader(python: str | None = None) -> dict:
    """What a grade depends on. Its id names the grade directory, so grades of different graders never mix."""
    files = hashlib.sha256()
    for name in ("lcb.py", "sandbox.py", "child.py"):
        files.update((HERE / name).read_bytes().replace(b"\r\n", b"\n"))
    info = {"files_sha256": files.hexdigest(), **_environment(grading_python(python))}
    info["id"] = hashlib.sha256(json.dumps(info, sort_keys=True).encode()).hexdigest()[:12]
    return info


def _lines(text: str) -> list[str]:
    return [line.strip() for line in text.strip().split("\n")]


def _decimals(line: str):
    try:
        return [Decimal(x) for x in line.split()]
    except ArithmeticError:
        return None


def same_output(actual: str, expected: str) -> bool:
    # Count before splitting: tens of MB of short lines would otherwise cost gigabytes.
    if actual.strip().count("\n") != expected.strip().count("\n"):
        return False
    a, e = _lines(actual), _lines(expected)
    for x, y in zip(a, e):
        if x == y:
            continue
        if len(x) > 20 * len(y) + 1000:  # not the same numbers, and too big to tokenize
            return False
        dx, dy = _decimals(x), _decimals(y)
        if dx is None or dy is None or dx != dy:
            return False
    return True


def grade(row: dict, code: str, python: str | None = None, timeout: float = TEST_TIMEOUT) -> dict:
    """Stops at the first failing test, like the reference grader."""
    tests = tests_of(row)
    total = len(tests)
    if not code.strip():
        return {"passed": False, "reason": "no_code", "tests": total, "tests_passed": 0}
    func = json.loads(row.get("metadata") or "{}").get("func_name") if row["starter_code"] else None
    python = grading_python(python)
    with tempfile.TemporaryDirectory(prefix="fw-lcb-") as tmp:
        solution = Path(tmp) / "solution.py"
        solution.write_text(code, encoding="utf-8", errors="replace")
        for index, test in enumerate(tests):
            work = Path(tmp) / f"w{index}"
            work.mkdir()
            argv = [python, "-I", "-X", "utf8", str(HERE / "child.py"), str(solution)]
            argv += ["call", func] if func else ["stdin"]
            # Grace for interpreter start-up; the 6 s limit is checked on the child's own clock.
            r = sandbox.run(argv, str(work), test["input"].encode("utf-8"), timeout + 2.0)
            reason = _verdict(r, test["output"], func, timeout)
            if reason:
                detail = r["stderr"].decode("utf-8", "replace")[-600:]
                return {"passed": False, "reason": reason, "tests": total, "tests_passed": index, "stderr": detail}
    return {"passed": True, "reason": "ok", "tests": total, "tests_passed": total}


def _verdict(r: dict, expected: str, func: str | None, timeout: float) -> str | None:
    if r["end"] != "exit":
        return r["end"]
    err = r["stderr"].decode("utf-8", "replace")
    if r["code"] != 0:
        if "MemoryError" in err:
            return "memory"
        if "ModuleNotFoundError" in err:
            return "missing_module"
        return "runtime_error"
    marks = [line[5:] for line in err.splitlines() if line.startswith("@@FW ")]
    if marks and float(marks[-1]) > timeout:
        return "timeout"
    out = r["stdout"].decode("utf-8", "replace")
    if not func:
        return None if same_output(out, expected) else "wrong_answer"
    values = [line[5:] for line in out.splitlines() if line.startswith("@@FW ")]
    if not values:
        return "runtime_error"
    if len(values[-1]) > 4 * len(expected) + 1000:  # parsing it could take gigabytes
        return "wrong_answer"
    sys.set_int_max_str_digits(0)
    try:
        return None if ast.literal_eval(values[-1]) == json.loads(expected) else "wrong_answer"
    except (ValueError, SyntaxError, TypeError, MemoryError, RecursionError):
        return "wrong_answer"
