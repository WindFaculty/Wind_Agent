"""Host-only Python function repair oracle with isolated, resource-bounded execution."""
from __future__ import annotations
import ast
import ctypes
from ctypes import wintypes
import hashlib
import json
import math
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib

VERSION = "coding-repair-v1"
MAX_SOURCE = 32768
MAX_CASES = 100
MEMORY_BYTES = 256 * 1024 * 1024
TIMEOUT_SECONDS = 4
BUILTINS = {name: getattr(__import__("builtins"), name) for name in (
    "len", "range", "sum", "min", "max", "sorted", "abs", "round", "str", "int",
    "float", "bool", "list", "dict", "set", "tuple", "enumerate", "zip", "reversed", "any", "all", "isinstance")}
METHODS = frozenset(("append", "extend", "insert", "pop", "remove", "sort", "reverse",
    "count", "index", "copy", "get", "keys", "values", "items", "setdefault", "update",
    "strip", "lstrip", "rstrip", "lower", "upper", "title", "capitalize", "casefold",
    "split", "rsplit", "splitlines", "join", "replace", "startswith", "endswith", "find",
    "rfind", "isdigit", "isalpha", "isalnum", "isspace", "zfill"))
NODES = frozenset((ast.Module, ast.FunctionDef, ast.arguments, ast.arg, ast.Return,
    ast.Assign, ast.AugAssign, ast.AnnAssign, ast.If, ast.For, ast.Break, ast.Continue,
    ast.Pass, ast.Expr, ast.Name, ast.Constant, ast.List, ast.Tuple, ast.Set, ast.Dict,
    ast.ListComp, ast.SetComp, ast.DictComp, ast.GeneratorExp, ast.comprehension,
    ast.Subscript, ast.Slice, ast.BinOp, ast.UnaryOp, ast.BoolOp, ast.Compare,
    ast.IfExp, ast.Call, ast.keyword, ast.Attribute, ast.Lambda, ast.Load, ast.Store,
    ast.Add, ast.Sub, ast.Mult, ast.Div, ast.FloorDiv, ast.Mod, ast.USub, ast.UAdd,
    ast.Not, ast.And, ast.Or, ast.Eq, ast.NotEq, ast.Lt, ast.LtE, ast.Gt, ast.GtE,
    ast.In, ast.NotIn, ast.Is, ast.IsNot))


def validate_source(source: str, function_name: str) -> None:
    if not isinstance(source, str) or not 0 < len(source.encode("utf-8")) <= MAX_SOURCE:
        raise ValueError("candidate source exceeds size bound or is empty")
    tree = ast.parse(source)
    if len(list(ast.walk(tree))) > 3000:
        raise ValueError("candidate AST exceeds node bound")
    if not any(isinstance(n, ast.FunctionDef) and n.name == function_name for n in tree.body):
        raise ValueError("public function is absent")
    for node in tree.body:
        if not isinstance(node, ast.FunctionDef) and not (
            isinstance(node, ast.Expr) and isinstance(node.value, ast.Constant) and isinstance(node.value.value, str)):
            raise ValueError("only function definitions and a module docstring are allowed")
    for node in ast.walk(tree):
        if type(node) not in NODES:
            raise ValueError(f"forbidden syntax: {type(node).__name__}")
        if isinstance(node, ast.FunctionDef):
            if node.decorator_list or node.name.startswith("_"):
                raise ValueError("decorators/private function names are forbidden")
            if node.returns is not None or any(a.annotation is not None for a in (
                node.args.posonlyargs + node.args.args + node.args.kwonlyargs)):
                raise ValueError("annotations are not part of the benchmark language")
        if isinstance(node, (ast.Name, ast.arg)):
            name = node.id if isinstance(node, ast.Name) else node.arg
            if name.startswith("_"):
                raise ValueError("private/magic names are forbidden")
        if isinstance(node, ast.Attribute) and node.attr not in METHODS:
            raise ValueError("attribute outside the pure-method allowlist")
        if isinstance(node, ast.Call):
            if isinstance(node.func, ast.Name):
                if node.func.id not in BUILTINS:
                    raise ValueError("only safe builtin calls are allowed; no recursion")
            elif not isinstance(node.func, ast.Attribute):
                raise ValueError("indirect calls are forbidden")
        if isinstance(node, ast.Constant):
            v = node.value
            if type(v) not in (str, int, float, bool, type(None)):
                raise ValueError("unsupported literal type")
            if isinstance(v, str) and len(v) > 16384:
                raise ValueError("literal string exceeds bound")
            if type(v) is int and v.bit_length() > 64:
                raise ValueError("literal integer exceeds bound")
            if type(v) is float and not math.isfinite(v):
                raise ValueError("non-finite literal")


def load_contract(task_dir: Path) -> dict:
    task_dir = Path(task_dir)
    for name in ("task.toml", "oracle.json", "solution.py"):
        p = task_dir / name
        if p.is_symlink() or not p.is_file():
            raise ValueError(f"fixture missing or symlinked: {name}")
    task = tomllib.loads((task_dir / "task.toml").read_text(encoding="utf-8"))
    oracle = json.loads((task_dir / "oracle.json").read_text(encoding="utf-8"))
    if task.get("kind") != "coding-repair" or oracle.get("schema_version") != 1:
        raise ValueError("unsupported coding fixture schema/family")
    if not task.get("task_id") or task["task_id"] != oracle.get("task_id"):
        raise ValueError("task/oracle identity mismatch")
    cases = oracle.get("cases")
    if not isinstance(cases, list) or not 1 <= len(cases) <= MAX_CASES:
        raise ValueError("hidden cases must be nonempty and bounded")
    if len(json.dumps(cases)) > 100000:
        raise ValueError("hidden inputs exceed bound")
    for case in cases:
        if not isinstance(case, dict) or not isinstance(case.get("args"), list) or "expected" not in case:
            raise ValueError("malformed hidden case")
    name = oracle.get("function_name")
    if not isinstance(name, str) or not name.isidentifier() or name.startswith("_"):
        raise ValueError("invalid function name")
    seed = (task_dir / "solution.py").read_text(encoding="utf-8")
    digest = hashlib.sha256(seed.encode("utf-8")).hexdigest()
    if oracle.get("seed_sha256") != digest:
        raise ValueError("seed bytes differ from pinned oracle")
    validate_source(seed, name)
    validate_source(oracle.get("reference_source"), name)
    return dict(oracle, prompt=task.get("prompt"), task=task, seed=seed)


def provision(task_dir: Path, workspace: Path) -> int:
    contract = load_contract(task_dir)
    target = Path(workspace) / "solution.py"
    if target.is_symlink():
        raise ValueError("candidate target is a symlink")
    target.write_text(contract["seed"], encoding="utf-8")
    return 1


class WindowsJob:
    """Attach before supplying source input; deny execution if limits cannot be set."""
    def __init__(self, process):
        class Basic(ctypes.Structure):
            _fields_ = [("process_time", ctypes.c_int64), ("job_time", ctypes.c_int64),
                ("flags", wintypes.DWORD), ("min_ws", ctypes.c_size_t), ("max_ws", ctypes.c_size_t),
                ("active", wintypes.DWORD), ("affinity", ctypes.c_size_t),
                ("priority", wintypes.DWORD), ("scheduling", wintypes.DWORD)]
        class IO(ctypes.Structure):
            _fields_ = [(n, ctypes.c_uint64) for n in ("read_ops", "write_ops", "other_ops", "read_bytes", "write_bytes", "other_bytes")]
        class Extended(ctypes.Structure):
            _fields_ = [("basic", Basic), ("io", IO), ("process_memory", ctypes.c_size_t),
                ("job_memory", ctypes.c_size_t), ("peak_process", ctypes.c_size_t), ("peak_job", ctypes.c_size_t)]
        self.kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        k = self.kernel
        k.CreateJobObjectW.argtypes = [ctypes.c_void_p, wintypes.LPCWSTR]
        k.CreateJobObjectW.restype = wintypes.HANDLE
        k.SetInformationJobObject.argtypes = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD]
        k.SetInformationJobObject.restype = wintypes.BOOL
        k.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
        k.OpenProcess.restype = wintypes.HANDLE
        k.AssignProcessToJobObject.argtypes = [wintypes.HANDLE, wintypes.HANDLE]
        k.AssignProcessToJobObject.restype = wintypes.BOOL
        k.CloseHandle.argtypes = [wintypes.HANDLE]
        self.handle = k.CreateJobObjectW(None, None)
        if not self.handle:
            raise OSError("host cannot create grader job")
        limits = Extended()
        limits.basic.flags = 0x100 | 0x2000
        limits.process_memory = MEMORY_BYTES
        child = None
        try:
            if not k.SetInformationJobObject(self.handle, 9, ctypes.byref(limits), ctypes.sizeof(limits)):
                raise OSError("host cannot set grader memory limit")
            child = k.OpenProcess(0x0100 | 0x0001, False, process.pid)
            if not child or not k.AssignProcessToJobObject(self.handle, child):
                raise OSError("host cannot attach grader to memory-limited job")
        except Exception:
            self.close()
            raise
        finally:
            if child:
                k.CloseHandle(child)

    def close(self):
        if self.handle:
            self.kernel.CloseHandle(self.handle)
            self.handle = None


def evaluate(source: str, contract: dict) -> dict:
    try:
        validate_source(source, contract["function_name"])
    except (ValueError, SyntaxError, TypeError, RecursionError) as exc:
        return {"passed": False, "reason": f"invalid candidate: {type(exc).__name__}", "checks": len(contract["cases"])}
    payload = {"source": source, "function_name": contract["function_name"], "cases": contract["cases"]}
    env = {name: value for name, value in os.environ.items() if name.upper() in (
        "SYSTEMROOT", "WINDIR", "TEMP", "TMP", "PATH", "PATHEXT")}
    job = None
    with tempfile.TemporaryDirectory(prefix="wind-coding-grade-") as scratch:
        child = subprocess.Popen([sys.executable, "-I", "-S", "-X", "utf8", str(Path(__file__).resolve()), "--child"],
            cwd=scratch, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0)
        try:
            if os.name == "nt":
                job = WindowsJob(child)
            stdout, stderr = child.communicate(json.dumps(payload).encode("utf-8"), timeout=TIMEOUT_SECONDS)
        except subprocess.TimeoutExpired:
            child.kill()
            child.communicate()
            return {"passed": False, "reason": "candidate exceeded execution deadline", "checks": len(contract["cases"])}
        except Exception:
            child.kill()
            child.communicate()
            raise
        finally:
            if job:
                job.close()
    if child.returncode:
        return {"passed": False, "reason": "candidate execution failed/resource bound", "checks": len(contract["cases"])}
    result = json.loads(stdout)
    if type(result.get("passed")) is not bool or result.get("checks") != len(contract["cases"]):
        raise ValueError("isolated grader returned malformed verdict")
    return result


def grade(task_dir: Path, workspace: Path) -> dict:
    contract = load_contract(task_dir)
    path = Path(workspace) / "solution.py"
    if path.is_symlink() or not path.is_file():
        return {"passed": False, "reason": "solution.py missing or symlinked", "checks": len(contract["cases"])}
    if path.stat().st_size > MAX_SOURCE:
        return {"passed": False, "reason": "candidate source exceeds size bound", "checks": len(contract["cases"])}
    try:
        source = path.read_text(encoding="utf-8")
    except UnicodeDecodeError:
        return {"passed": False, "reason": "candidate is not UTF-8 Python", "checks": len(contract["cases"])}
    return evaluate(source, contract)


def preflight(entries, repo, log_dir) -> dict:
    rows = []
    for entry in entries:
        contract = load_contract(entry["dir"])
        seed = evaluate(contract["seed"], contract)
        reference = evaluate(contract["reference_source"], contract)
        rows.append({"task_id": entry["task_id"], "passed": seed["passed"] is False and reference["passed"] is True,
            "checks": len(contract["cases"]), "seed_rejected": not seed["passed"], "reference_accepted": reference["passed"]})
    report = {"executed": True, "version": VERSION, "tasks_total": len(rows),
              "tasks_passed": sum(row["passed"] for row in rows), "per_task": rows}
    Path(log_dir).mkdir(parents=True, exist_ok=True)
    (Path(log_dir) / "coding-oracle.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    return report


def coherence(entry) -> list:
    try:
        contract = load_contract(entry["dir"])
    except (OSError, ValueError, SyntaxError, TypeError) as exc:
        return [("CR.contract", False, type(exc).__name__)]
    task = contract["task"]
    return [("CR.identity", contract["task_id"] == entry["task_id"], "task/oracle ID"),
        ("CR.family", task.get("kind") == "coding-repair", "coding family"),
        ("CR.seed_digest", True, "seed digest verified"), ("CR.hidden_cases", len(contract["cases"]) > 0, "nonempty cases"),
        ("CR.function", bool(contract["function_name"]), "public function validated"),
        ("CR.syntax", True, "seed and reference AST allowlist"),
        ("CR.split", task.get("split") in ("DEVELOPMENT", "REGRESSION", "HOLDOUT"), "split vocabulary"),
        ("CR.prompt", isinstance(contract["prompt"], str) and bool(contract["prompt"].strip()), "declared task prompt")]


def child_main():
    if os.name != "nt":
        import resource
        resource.setrlimit(resource.RLIMIT_AS, (MEMORY_BYTES, MEMORY_BYTES))
        resource.setrlimit(resource.RLIMIT_CPU, (2, 2))
    payload = json.loads(sys.stdin.buffer.read(200000))
    validate_source(payload["source"], payload["function_name"])
    namespace = {"__builtins__": BUILTINS}
    exec(compile(payload["source"], "<candidate>", "exec"), namespace, namespace)
    function = namespace[payload["function_name"]]
    passed = True
    for case in payload["cases"]:
        try:
            result = function(*case["args"])
            # JSON shape comparison avoids tuple/list disagreement and NaN acceptance.
            actual = json.dumps(result, allow_nan=False, sort_keys=True)
            expected = json.dumps(case["expected"], allow_nan=False, sort_keys=True)
            passed = passed and actual == expected
        except Exception:
            passed = False
    json.dump({"passed": passed, "reason": "all hidden cases passed" if passed else "hidden behavior mismatch",
               "checks": len(payload["cases"])}, sys.stdout)


if __name__ == "__main__":
    if sys.argv[1:] != ["--child"]:
        raise SystemExit("Host oracle module; use the benchmark harness")
    child_main()
