"""Runs inside the sandbox: executes one solution against one test input read from stdin.

Usage: python -I -X utf8 child.py <solution.py> stdin
       python -I -X utf8 child.py <solution.py> call <func_name>
The expected output is never passed to this process.
"""
import sys
import threading
import time
import traceback

# Same prelude as LiveCodeBench testing_util.py, so solutions relying on it behave the same.
PRELUDE = "from string import *\nfrom re import *\nfrom datetime import *\nfrom collections import *\nfrom heapq import *\nfrom bisect import *\nfrom copy import *\nfrom math import *\nfrom random import *\nfrom statistics import *\nfrom itertools import *\nfrom functools import *\nfrom operator import *\nfrom io import *\nfrom sys import *\nfrom json import *\nfrom builtins import *\nfrom typing import *\nimport string\nimport re\nimport datetime\nimport collections\nimport heapq\nimport bisect\nimport copy\nimport math\nimport random\nimport statistics\nimport itertools\nimport functools\nimport operator\nimport io\nimport sys\nimport json\nsys.setrecursionlimit(50000)\n"
MARK = "@@FW "


def plain(v):
    """Reduce container/number subclasses to literals so the parent can parse repr()."""
    if isinstance(v, dict):
        return {plain(k): plain(x) for k, x in v.items()}
    if isinstance(v, list):
        return [plain(x) for x in v]
    if isinstance(v, tuple):
        return tuple(plain(x) for x in v)
    for base in (bool, int, float, str):
        if isinstance(v, base):
            return base(v)
    return v


def solve(code, mode, func, result):
    ns = {"__name__": "__main__"}
    exec(PRELUDE, ns)
    real = sys.stdout
    try:
        if mode == "stdin":
            exec(compile(code, "solution.py", "exec"), ns)
            return
        args = sys.stdin.read()
        sys.stdout = sys.stderr
        ns["__name__"] = "tmp_sol"
        exec(compile(code, "solution.py", "exec"), ns)
        import json
        target = ns["Solution"]() if "class Solution" in code else None
        method = getattr(target, func) if target is not None else ns[func]
        values = [json.loads(line) for line in args.split("\n")]
        start = time.perf_counter()
        value = method(*values)
        result["elapsed"] = time.perf_counter() - start
        if isinstance(value, tuple):
            value = list(value)
        sys.set_int_max_str_digits(0)
        real.write("\n" + MARK + repr(plain(value)) + "\n")
    finally:
        sys.stdout = real


def main():
    path, mode = sys.argv[1], sys.argv[2]
    func = sys.argv[3] if len(sys.argv) > 3 else None
    with open(path, encoding="utf-8") as f:
        code = f.read()
    result = {"ok": False, "elapsed": None}

    def target():
        start = time.perf_counter()
        try:
            solve(code, mode, func, result)
            result["ok"] = True
        except SystemExit:
            result["ok"] = True
        except BaseException:
            traceback.print_exc()
        if result["elapsed"] is None:
            result["elapsed"] = time.perf_counter() - start

    # A large thread stack stands in for the big stack limit of the reference (Linux) grader.
    threading.stack_size(255 * 1024 * 1024)
    t = threading.Thread(target=target)
    t.start()
    t.join()
    sys.stdout.flush()
    sys.stderr.write(f"\n{MARK}{result['elapsed']}\n")
    sys.exit(0 if result["ok"] else 1)


main()
