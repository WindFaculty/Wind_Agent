"""SWE-bench Lite helpers for the WindAgent capability-retention benchmark.

Subcommands:
  validate <id>...          check env: base fails FAIL_TO_PASS, gold resolves; writes valid/<id>.json
  prepare  <id> <dir>       fresh worktree of the instance repo at base_commit
  eval     <id> <dir>       apply official tests to <dir>, run them, print JSON verdict
  prompt   <id>             print the task prompt both harnesses receive

Run with -I from any directory, with SWE_BENCH_HOME set. Nothing here talks to a model.
"""
from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

# All data lives outside the repo, under SWE_BENCH_HOME (see README.md):
#   config.json  {"lite": <SWE-bench Lite rows as JSON>, "repos": {repo: clone dir},
#                 "pythons": {repo: python.exe with the instance test deps}}
#   valid/ runs/ out/ results.jsonl   (written by validate / run.py)
BENCH = Path(os.environ["SWE_BENCH_HOME"]).resolve()
_CONFIG = json.loads((BENCH / "config.json").read_text(encoding="utf-8"))
LITE = {r["instance_id"]: r for r in json.loads(Path(_CONFIG["lite"]).read_text(encoding="utf-8"))}
REPOS = {repo: Path(p) for repo, p in _CONFIG["repos"].items()}
PYTHONS = {repo: Path(p) for repo, p in _CONFIG["pythons"].items()}
VALID = BENCH / "valid"
BASE_TAG = "swe-base"


def listish(value):
    return json.loads(value) if isinstance(value, str) else list(value)


def git(cwd: Path, *args: str, check: bool = True, stdin: str | None = None) -> subprocess.CompletedProcess:
    # After a WindAgent run, git sometimes fails for a short while with no stderr
    # (seen as an empty diff); retry those silent failures instead of trusting them.
    import time
    for attempt in range(8):
        r = subprocess.run(
            ["git", *args], cwd=cwd, input=stdin, capture_output=True, text=True,
            encoding="utf-8", errors="replace",
        )
        if r.returncode == 0 or r.stderr.strip():
            break
        with open(BENCH / "git-silent-failures.log", "a", encoding="utf-8") as f:
            f.write(f"{time.strftime('%H:%M:%S')} rc={r.returncode:#x} cwd={cwd} args={args[:3]}\n")
        time.sleep(5 * (attempt + 1))
    if check and r.returncode != 0:
        raise subprocess.CalledProcessError(r.returncode, ["git", *args], r.stdout, r.stderr)
    return r


def prepare(iid: str, target: Path) -> Path:
    """A standalone repo holding only the base snapshot: no future commits, no remote."""
    import os
    inst = LITE[iid]
    origin = REPOS[inst["repo"]]
    target = target.resolve()
    if target.exists():
        shutil.rmtree(target, onerror=_force_remove)
    target.mkdir(parents=True)
    index = target.parent / f".{target.name}.index"
    env = {**_env(), "GIT_INDEX_FILE": str(index)}
    subprocess.run(["git", f"--git-dir={origin / '.git'}", f"--work-tree={target}", "checkout",
                    inst["base_commit"], "--", "."], env=env, check=True, capture_output=True)
    index.unlink(missing_ok=True)
    git(target, "init", "-q")
    git(target, "add", "-A")
    git(target, "-c", "user.name=swe", "-c", "user.email=swe@localhost", "commit", "-q",
        "-m", "base snapshot")
    git(target, "tag", BASE_TAG)
    return target


def _force_remove(func, path, _exc):
    import os, stat
    os.chmod(path, stat.S_IWRITE)
    func(path)


def cleanup(target: Path) -> None:
    shutil.rmtree(target, onerror=_force_remove)


def test_files(inst: dict) -> list[str]:
    files = re.findall(r"^diff --git a/(\S+) b/", inst["test_patch"], flags=re.M)
    return [f for f in files if f.endswith(".py")]


def run_pytest(inst: dict, repo: Path, files: list[str]) -> dict[str, str]:
    proc = subprocess.run(
        [str(PYTHONS[inst["repo"]]), "-m", "pytest", "-rA", "-p", "no:cacheprovider", "-q",
         "-o", "addopts=", *files],
        cwd=repo, capture_output=True, text=True, encoding="utf-8", errors="replace",
        env={**_env(), "PYTHONPATH": str(repo)}, timeout=1800,
    )
    outcomes: dict[str, str] = {}
    for line in proc.stdout.splitlines():
        m = re.match(r"^(PASSED|FAILED|ERROR|SKIPPED|XFAIL|XPASS) (\S+)", line)
        if m:
            outcomes.setdefault(m.group(2), m.group(1))
    return outcomes


def _env() -> dict:
    import os
    env = dict(os.environ)
    env.pop("PYTHONHOME", None)
    return env


def lookup(outcomes: dict[str, str], name: str) -> str:
    if name in outcomes:
        return outcomes[name]
    base = name.split(" ")[0]
    for node, state in outcomes.items():
        if node == base or node.endswith("::" + base) or node.split("[")[0].endswith("::" + base):
            return state
    return "MISSING"


def evaluate(iid: str, repo: Path, flt: dict | None = None) -> dict:
    inst = LITE[iid]
    repo = repo.resolve()
    files = test_files(inst)
    # Tests are restored from base before applying the official patch, so model
    # edits to the test files never count.
    for f in files:
        git(repo, "checkout", BASE_TAG, "--", f, check=False)
    applied = git(repo, "apply", "-", check=False, stdin=inst["test_patch"])
    if applied.returncode != 0:
        return {"instance_id": iid, "error": "test patch did not apply: " + applied.stderr.strip()}
    try:
        outcomes = run_pytest(inst, repo, files)
    finally:
        git(repo, "apply", "-R", "-", check=False, stdin=inst["test_patch"])
    f2p_names = flt["f2p"] if flt else listish(inst["FAIL_TO_PASS"])
    p2p_names = flt["p2p"] if flt else listish(inst["PASS_TO_PASS"])
    f2p = {n: lookup(outcomes, n) for n in f2p_names}
    p2p = {n: lookup(outcomes, n) for n in p2p_names}
    ok = lambda d: all(v in ("PASSED", "XFAIL") for v in d.values())
    return {
        "instance_id": iid,
        "resolved": ok(f2p) and ok(p2p),
        "f2p_pass": sum(v == "PASSED" for v in f2p.values()), "f2p_total": len(f2p),
        "p2p_pass": sum(v in ("PASSED", "XFAIL") for v in p2p.values()), "p2p_total": len(p2p),
        "failing": {k: v for k, v in {**f2p, **p2p}.items() if v not in ("PASSED", "XFAIL")},
    }


def validate(iid: str) -> dict:
    inst = LITE[iid]
    repo = prepare(iid, BENCH / "runs" / "_validate" / iid)
    base = evaluate(iid, repo)
    git(repo, "apply", "-", stdin=inst["patch"])
    gold = evaluate(iid, repo)
    # Environment adjustment (Windows, no network): grade only official tests whose
    # outcome the gold patch actually decides here. F2P = fails on base, passes on gold;
    # P2P = passes on gold (official P2P, plus official F2P that already pass on base).
    gold_bad = gold.get("failing", {})
    base_bad = base.get("failing", {})
    f2p_all = listish(inst["FAIL_TO_PASS"])
    eff_f2p = [n for n in f2p_all if n in base_bad and n not in gold_bad]
    eff_p2p = [n for n in listish(inst["PASS_TO_PASS"]) + f2p_all
               if n not in gold_bad and n not in eff_f2p]
    verdict = {
        "instance_id": iid,
        "base_f2p_pass": base.get("f2p_pass"),
        "gold_f2p_pass": gold.get("f2p_pass"), "f2p_total": gold.get("f2p_total"),
        "eff_f2p": len(eff_f2p), "eff_p2p": len(eff_p2p),
        "valid": len(eff_f2p) > 0,
        "filter": {"f2p": eff_f2p, "p2p": eff_p2p},
        "gold_failing": gold.get("failing"),
        "error": base.get("error") or gold.get("error"),
    }
    VALID.mkdir(exist_ok=True)
    (VALID / f"{iid}.json").write_text(json.dumps(verdict, indent=1), encoding="utf-8")
    cleanup(repo)
    return verdict


def prompt(iid: str) -> str:
    inst = LITE[iid]
    py = PYTHONS[inst["repo"]]
    return (
        f"{inst['problem_statement'].strip()}\n\n"
        "---\n"
        "The repository in the workspace root is checked out at the commit where the issue "
        "above was reported. Fix the issue by changing the library source code. Do not "
        "modify or add test files; hidden tests will check your change.\n"
        f"A Python interpreter with the dependencies installed is at: {py}\n"
        f"Use it to run code or tests, e.g. \"{py}\" -m pytest <test file> -q\n"
        "When you are done, reply with a one-paragraph summary of the change."
    )


def main() -> int:
    cmd, *rest = sys.argv[1:]
    if cmd == "validate":
        for iid in rest:
            v = validate(iid)
            print(json.dumps({k: v[k] for k in v if k != "filter"}), flush=True)
    elif cmd == "prepare":
        print(prepare(rest[0], Path(rest[1])))
    elif cmd == "eval":
        vf = VALID / f"{rest[0]}.json"
        flt = json.loads(vf.read_text(encoding="utf-8")).get("filter") if vf.exists() else None
        print(json.dumps(evaluate(rest[0], Path(rest[1]), flt)))
    elif cmd == "prompt":
        sys.stdout.reconfigure(encoding="utf-8")
        print(prompt(rest[0]))
    else:
        raise SystemExit(__doc__)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
