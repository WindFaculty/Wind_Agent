"""WindAgent arm: one task per run of the bench_fastworker test binary.

Each configuration has its own branch name; runs/<branch>/config.json pins it (binary digest,
commit, limits) so that results and cached grades of different configurations never mix.
"""
from __future__ import annotations

import concurrent.futures
import hashlib
import json
import os
import re
import shutil
import subprocess
import tempfile
import threading
from pathlib import Path

import fw
from proxy import Proxy, is_infra, scripted_call

HERE = Path(__file__).resolve().parent
TEST = "fastworker_one_task"
CALLS_HEADROOM = 40  # do not start a multi-call task this close to the quota floor
FORBIDDEN = ("fast-worker", "lcb_test6", "lcb_test5", "private_test_cases", "ifbench-src",
             "ifbench_test", "evaluation_lib")

LCB_HEAD = "Solve the programming problem below. Write your complete solution to solution.py in the workspace.\n"
LCB_STDIN = ("The program must read its input from stdin and write the answer to stdout. "
             "examples.json holds sample inputs and outputs.\n")
LCB_CALL = ("solution.py must define the class of the starter code with the same method signature; the method "
            "is called directly with the arguments. examples.json holds sample arguments (one JSON value per "
            "line) and expected return values.\n")


def lcb_prompt(row: dict) -> str:
    text = LCB_HEAD + (LCB_CALL if row["starter_code"] else LCB_STDIN)
    text += f"\n## Problem\n{row['question_content']}\n"
    if row["starter_code"]:
        text += f"\n## Starter code\n```python\n{row['starter_code']}\n```\n"
    return text


def make_workspace(root: Path, name: str, row: dict) -> str:
    """Only the statement and the public examples; returns the prompt."""
    root.mkdir()
    if not name.startswith("lcb"):
        return row["prompt"]  # verbatim: any added instruction would change the task
    prompt = lcb_prompt(row)
    (root / "PROBLEM.md").write_text(prompt, encoding="utf-8")
    examples = [{"input": t["input"], "output": t["output"]} for t in json.loads(row["public_test_cases"])]
    (root / "examples.json").write_text(json.dumps(examples, indent=1), encoding="utf-8")
    return prompt


# Worker mode: the kind the scripted coordinator picks per benchmark, and the one neutral line that
# makes IFBench's answer readable from a file. Fixed before the test sets are run.
WORKER_KINDS = {"lcb": "code", "ifb": "docs"}
# The code worker edits a git worktree, as a coding worker does in the app; docs shares the workspace.
WORKER_ISOLATION = {"code": "worktree", "docs": "shared"}
ANSWER_FILE_RULE = "\n\nWrite your final answer to the file answer.md in the workspace."


def worker_task(name: str, prompt: str) -> dict:
    kind = WORKER_KINDS[name[:3]]
    return {"kind": kind, "isolation": WORKER_ISOLATION[kind],
            "spec": prompt + (ANSWER_FILE_RULE if kind == "docs" else "")}


def init_repo(root: Path) -> None:
    """A repository with one commit of the task files: what a worktree is created from."""
    run = ["git", "-C", str(root), "-c", "user.name=bench", "-c", "user.email=bench@localhost",
           "-c", "core.autocrlf=false", "-c", "commit.gpgsign=false", "-c", "core.hooksPath=.git/none"]
    for args in (["init", "--quiet"], ["config", "core.autocrlf", "false"], ["add", "-A"],
                 ["commit", "--quiet", "--allow-empty", "-m", "task"]):
        subprocess.run(run + args, check=True, capture_output=True, creationflags=0x08000000)


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def git(*args: str) -> str:
    return subprocess.run(["git", "-C", str(HERE), *args], capture_output=True, text=True,
                          encoding="utf-8", errors="replace", check=True).stdout


ROOT = HERE.parents[2]
MIN_FREE_GB = 25


def require_clean(root: Path = ROOT) -> None:
    """A measured build must be a commit: no uncommitted product code."""
    dirty = subprocess.run(["git", "-C", str(root), "status", "--porcelain", "--untracked-files=all", "--",
                            "crates", "Cargo.toml", "Cargo.lock"],
                           capture_output=True, text=True, encoding="utf-8", errors="replace", check=True).stdout
    if dirty.strip():
        raise SystemExit("uncommitted changes in the product code:\n" + dirty[:2000])


def build() -> Path:
    """Builds the measured binaries into their own target directory, so later builds cannot replace them."""
    require_clean()
    target = fw.home() / "bench-target"
    free = shutil.disk_usage(fw.home()).free / 2**30
    if free < MIN_FREE_GB:
        raise SystemExit(f"only {free:.0f} GB free, need {MIN_FREE_GB}")
    env = {**os.environ, "CARGO_TARGET_DIR": str(target), "CARGO_BUILD_JOBS": "3", "CARGO_INCREMENTAL": "0",
           "CARGO_PROFILE_DEV_DEBUG": "0"}
    proc = subprocess.run(["cargo", "test", "-p", "windagent-runtime-host", "--test", "bench_fastworker",
                           "--no-run", "--message-format=json-render-diagnostics"],
                          cwd=ROOT, env=env, stdout=subprocess.PIPE, text=True, encoding="utf-8", check=True)
    for line in proc.stdout.splitlines():
        message = json.loads(line)
        if message.get("target", {}).get("name") == "bench_fastworker" and message.get("executable"):
            return Path(message["executable"])
    raise SystemExit("cargo reported no bench_fastworker executable")


def host_exe(binary: Path) -> Path:
    """The runtime host the test binary starts: its path is compiled in, so ask the binary."""
    out = subprocess.run([str(binary), "host_exe_path", "--exact", "--nocapture"], capture_output=True,
                         text=True, encoding="utf-8", errors="replace", timeout=60, check=True,
                         creationflags=0x08000000).stdout
    found = re.search(r"FWB_HOST_EXE=(.+)", out)
    if not found:
        raise SystemExit(f"{binary} does not report its host executable; rebuild it")
    return Path(found[1].strip()).resolve(strict=True)


def file_hash(path: Path) -> str:
    try:
        return sha256(path.read_bytes())
    except OSError:
        return "unreadable"  # being rebuilt or removed


def config_of(a, pins: dict) -> dict:
    config = {"model": fw.MODEL, "context_window": 262_144, "max_output_tokens": 32_768,
              "timeout_secs": a.timeout, "data": a.data, **{f"{k}_sha256": v[1] for k, v in pins.items()},
              "commit": git("rev-parse", "HEAD").strip(),
              "diff_sha256": sha256(git("diff", "HEAD", "--", "../../../crates").encode()),
              "prompt_sha256": sha256((LCB_HEAD + LCB_STDIN + LCB_CALL).encode())}
    if a.worker:
        script = [scripted_call([], worker_task(name, "")) for name in WORKER_KINDS]
        config["worker"] = {"kinds": WORKER_KINDS, "isolation": WORKER_ISOLATION, "approver": "harness",
                            "worker_timeout_secs": a.timeout, "look_around": "off", "orch_answer": ORCH_ANSWER,
                            "script_sha256": sha256(json.dumps([script, ANSWER_FILE_RULE]).encode()),
                            "proxy_sha256": sha256((HERE / "proxy.py").read_bytes())}
    config["digest"] = sha256(json.dumps(config, sort_keys=True).encode())[:16]
    return config


def pin_config(branch: str, config: dict) -> None:
    path = fw.home() / "runs" / branch / f"config-{config['data']}.json"
    old = fw.read_json(path)
    if old is None:
        fw.write_json(path, config)
    elif old["digest"] != config["digest"]:
        changed = sorted(k for k in config if old.get(k) != config[k] and k != "digest")
        raise SystemExit(f"branch {branch} was run with another configuration ({', '.join(changed)}); "
                         "use a new --branch name")


SECRET_NAMES = ("KEY", "TOKEN", "SECRET", "PASSWORD", "CREDENTIAL")


def child_env(extra: dict) -> dict:
    # Commands the agent runs inherit this environment: no secrets, no benchmark settings.
    env = {k: v for k, v in os.environ.items()
           if not k.upper().startswith(("FW_", "OPENROUTER", "WINDAGENT_"))
           and not any(word in k.upper() for word in SECRET_NAMES)}
    # Commands the agent runs get no internet; the host still reaches the loopback proxy.
    dead = "http://127.0.0.1:9"
    env.update(HTTP_PROXY=dead, HTTPS_PROXY=dead, ALL_PROXY=dead, NO_PROXY="127.0.0.1,localhost",
               PIP_NO_INDEX="1", GIT_TERMINAL_PROMPT="0", **extra)
    return env


def usage_of(calls: list[dict]) -> tuple[dict, int]:
    total = {"prompt_tokens": 0, "completion_tokens": 0}
    peak = 0
    for call in calls:
        usage = call.get("usage") or {}
        for key in total:
            total[key] += usage.get(key) or 0
        peak = max(peak, (usage.get("prompt_tokens") or 0) + (usage.get("completion_tokens") or 0))
    return total, peak


def scan_sessions(out: Path) -> tuple[int, list[str]]:
    """Compaction count and any sign that the agent saw benchmark files."""
    compactions, hits = 0, set()
    for path in sorted((out / "sessions").glob("*.jsonl")):
        text = path.read_text(encoding="utf-8", errors="replace")
        compactions += sum('"type":"compaction"' in line for line in text.splitlines())
        low = text.lower()
        hits.update(word for word in FORBIDDEN if word in low)
    return compactions, sorted(hits)


def solution_check_calls(out: Path) -> int:
    """Calls to the checker, as its own tool or as the command of that name in run_command."""
    count = 0
    for path in sorted((out / "sessions").glob("*.jsonl")):
        for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
            if '"item_completed"' not in line or "solution_check" not in line:
                continue
            try:
                item = json.loads(line)["payload"]["item"]
            except (ValueError, KeyError, TypeError):
                continue
            for call in item.get("tool_calls") or []:
                if call.get("tool") == "solution_check":
                    count += 1
                elif call.get("tool") == "run_command":
                    try:
                        command = str(json.loads(call.get("arguments") or "{}").get("command") or "")
                    except (ValueError, AttributeError):
                        continue
                    count += command.split(maxsplit=1)[:1] == ["solution_check"]
    return count


# The reply to every question of a worker, the same for every task and pinned in the config.
ORCH_ANSWER = "No more information is available. Decide yourself, finish the task and report with orch_done."


def provider_fault(call: dict) -> bool:
    """429, 5xx, a dropped connection or a spent quota. Not a call the host cancelled, not another 4xx."""
    return is_infra(call) and not re.match(r"HTTP 4(?!29)", call["error"])


def infra_counts(calls: list[dict]) -> tuple[int, int]:
    """Calls lost to the provider, and how often a later call of the same task got through."""
    failed, recovered, open_failure = 0, 0, False
    for call in calls:
        if not call.get("sent"):
            continue
        if provider_fault(call):
            failed, open_failure = failed + 1, True
        elif not call.get("error") and open_failure:
            recovered, open_failure = recovered + 1, False
    return failed, recovered


def worker_status(windagent: dict, sent: list[dict]) -> str:
    """Fixed before measuring: a failed dispatch is "infra" only when the provider ended it."""
    if windagent.get("dispatch_state") == "completed":
        return "done"
    if any("free-models-per-day" in (c.get("error") or "") for c in sent):
        return "infra"
    reason = str(windagent.get("dispatch_error") or "")
    if reason.startswith(("turn cap", "token cap")):
        return "done"
    ended = [c for c in sent if c.get("error") != "client_closed"]
    if reason.startswith("timeout:") or windagent.get("dispatch_state") == "timeout":
        # Out of time counts as the model's result unless nothing got through since its last answer.
        last_good = max((i for i, c in enumerate(ended) if not c.get("error")), default=-1)
        tail = ended[last_good + 1:]
        return "infra" if tail and all(map(provider_fault, tail)) else "done"
    return "infra" if ended and provider_fault(ended[-1]) else "done"


def classify(windagent: dict | None, calls: list[dict], worker: bool = False) -> str:
    """"done" is a model result; "infra" is retried and never graded."""
    sent = [c for c in calls if c.get("sent")]
    if windagent is None or not sent:
        return "infra"
    if worker:  # the coordinator is scripted: its turn says nothing about the worker
        return worker_status(windagent, sent)
    if windagent["turn"].get("state") == "completed":
        return "done"
    if any("free-models-per-day" in (c.get("error") or "") for c in calls):
        return "infra"
    return "infra" if is_infra(calls[-1]) else "done"


class AgentRunner:
    def __init__(self, a, key: str, binary: Path, upstream: str | None = None):
        self.a, self.key, self.binary, self.upstream = a, key, binary, upstream
        self.stop = threading.Event()
        self.pins = {name: (path, file_hash(path))
                     for name, path in (("binary", binary), ("host", host_exe(binary)))}

    def unchanged(self) -> bool:
        """Stops the run when an executable is no longer the one the configuration pins."""
        changed = [str(path) for path, digest in self.pins.values() if file_hash(path) != digest]
        if changed:
            print(f"STOP: executable changed during the run: {', '.join(changed)}", flush=True)
            self.stop.set()
        return not changed

    def quota(self) -> int:
        return fw.quota_remaining(self.key)

    def path(self, name: str, pid: str) -> Path:
        return fw.home() / "runs" / self.a.branch / name / f"{pid}.json"

    def one(self, name: str, pid: str, row: dict) -> dict | None:
        if self.stop.is_set() or not self.unchanged():
            return None
        if self.upstream is None:
            left = self.quota()
            if left < fw.QUOTA_FLOOR + CALLS_HEADROOM:
                print(f"STOP: {left} free requests left today", flush=True)
                self.stop.set()
                return None
        with tempfile.TemporaryDirectory(prefix="wa-task-", ignore_cleanup_errors=True) as tmp:
            tmp = Path(tmp)
            workspace, out = tmp / "ws", tmp / "out"
            prompt = make_workspace(workspace, name, row)
            (tmp / "prompt.txt").write_text(prompt, encoding="utf-8")
            options = {"upstream": self.upstream} if self.upstream else {"quota": self.quota}
            if self.a.worker:
                options["coordinator"] = worker_task(name, prompt)
                if options["coordinator"]["isolation"] == "worktree":
                    init_repo(workspace)
            with Proxy(self.key, fw.MODEL, **options) as proxy:
                log = self.execute(tmp, workspace, out, proxy.url)
                calls = list(proxy.calls)
            if not self.unchanged():
                return None  # the task may have run other code: no result
            windagent = fw.read_json(out / "windagent.json")
            status = classify(windagent, calls, self.a.worker)
            usage, peak = usage_of(calls)
            compactions, tainted = scan_sessions(out)
            errors = [c["error"] for c in calls if is_infra(c)]
            result = {"id": pid, "set": name, "branch": self.a.branch, "status": status,
                      "calls": sum(bool(c.get("sent")) for c in calls), "usage": usage, "peak_context": peak,
                      "compactions": compactions, "tainted": tainted, "infra_errors": errors[-5:],
                      "finish_reason": calls[-1].get("finish_reason") if calls else None,
                      "max_tokens_sent": sorted({c.get("max_tokens") for c in calls if c.get("sent")}, key=str),
                      "model": fw.MODEL}
            if windagent:
                result.update(turn_state=windagent["turn"].get("state"), elapsed_secs=windagent["elapsed_secs"],
                              permissions_denied=windagent["permissions_denied"], answer=windagent["answer"])
            if self.a.worker:
                written = workspace / "answer.md"
                if name.startswith("ifb") and written.is_file():
                    result["answer"] = written.read_text(encoding="utf-8", errors="replace")
                if windagent:
                    # Each approval stops the worker; the extra turns re-issue the stopped command.
                    result.update(dispatch_state=windagent.get("dispatch_state"),
                                  solution_source=windagent.get("solution_source"),
                                  dispatch_error=windagent.get("dispatch_error"),
                                  questions=windagent.get("questions", 0),
                                  non_worker_requests=sum(bool(c.get("sent")) and not c.get("worker") for c in calls),
                                  approvals=windagent.get("permissions_allowed", 0),
                                  resumed_turns=max(windagent.get("turns", 0) - 1, 0))
            if name.startswith("lcb"):
                result["solution_check_calls"] = solution_check_calls(out)
                solution = workspace / "solution.py"
                result["code"] = solution.read_text(encoding="utf-8", errors="replace") if solution.is_file() else ""
            keep = self.path(name, pid).with_suffix(".out")
            shutil.rmtree(keep, ignore_errors=True)  # output of an earlier infra attempt of this task
            if out.is_dir():
                shutil.copytree(out, keep)
            keep.mkdir(parents=True, exist_ok=True)
            (keep / "runner.log").write_text(log.replace(self.key or "\0", "***"), encoding="utf-8")
        previous = fw.read_json(self.path(name, pid)) or {}
        result["infra_runs"] = previous.get("infra_runs", 0) + (status == "infra")
        result["infra_calls"], result["infra_recovered"] = infra_counts(calls)
        fw.write_json(self.path(name, pid), result)
        if any("free-models-per-day" in e for e in errors) and status == "infra":
            self.stop.set()
        print(f"{name}/{pid} {status} turn={result.get('turn_state')} calls={result['calls']} "
              f"peak={peak} compactions={compactions}" + (f" TAINTED {tainted}" if tainted else ""), flush=True)
        return result

    def execute(self, tmp: Path, workspace: Path, out: Path, url: str) -> str:
        extra = {"FWB_WS": str(workspace), "FWB_PROMPT_FILE": str(tmp / "prompt.txt"), "FWB_OUT": str(out),
                 "FWB_BASE": url, "FWB_TIMEOUT_SECS": str(self.a.timeout)}
        if self.a.worker:
            extra["FWB_WORKER"] = "1"
            extra["FWB_ORCH_ANSWER"] = ORCH_ANSWER
        env = child_env(extra)
        proc = subprocess.Popen([str(self.binary), TEST, "--exact", "--ignored", "--nocapture"], cwd=tmp, env=env,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, creationflags=0x08000000)
        try:
            output, _ = proc.communicate(timeout=self.a.timeout + 300)
        except subprocess.TimeoutExpired:
            subprocess.run(["taskkill", "/T", "/F", "/PID", str(proc.pid)], capture_output=True)
            output, _ = proc.communicate(timeout=60)
        return output.decode("utf-8", "replace")[-20000:]


def find_binary(explicit: str | None) -> Path:
    path = explicit or os.environ.get("FW_TEST_BINARY")
    if not path:
        raise SystemExit("--binary (or FW_TEST_BINARY) must name the bench_fastworker test executable")
    return Path(path).resolve(strict=True)


def run(a) -> int:
    require_clean()
    runner = AgentRunner(a, fw.key_for("openrouter"), find_binary(a.binary))
    pin_config(a.branch, config_of(a, runner.pins))
    print(f"pid={os.getpid()} branch={a.branch} data={a.data} model={fw.MODEL}", flush=True)
    todo = fw.pending(runner, fw.set_names(a), a.limit)
    with concurrent.futures.ThreadPoolExecutor(a.parallel) as pool:
        list(pool.map(lambda t: runner.one(*t), todo))
    missing = {n: sum(not fw.done(runner.path(n, p)) for p in fw.load_set(n)) for n in fw.set_names(a)}
    print(f"finished; still missing {missing}; stopped={runner.stop.is_set()}", flush=True)
    return 0 if not any(missing.values()) else 2
