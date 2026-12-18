"""DeepSWE 1.1 pilot runner: WindAgent (G6 VM session) on DeepSWE tasks.

Mirrors tools/bench/run.py + swe.py for SWE-bench Lite, adapted to DeepSWE's
Harbor task format and the G6 microVM execution mode:

  prepare   standalone git snapshot of the task repo at base_commit (swe-base)
            from the browser-downloaded archive/<base_commit>.zip
  agent     bench_deepswe test binary: VM session (root-workload variant),
            guest setup script (Dockerfile RUN steps translated), network
            offline, one agent turn with the task instruction
  collect   agent-out/guest.patch if the harness produced one, else host
            git diff swe-base..worktree -> model.patch
  eval      fresh VM session + fresh snapshot + model.patch + task tests/,
            runs the task's own tests/test.sh + grader.py in the guest

Run with -I from the repo root:
  python -I tools/bench/deepswe.py abs-module-cache-flags
  python -I tools/bench/deepswe.py --first 10
Nothing large lives in the repo: data lives under DEEPSWE_HOME
(default D:/data/deepswe). Provider keys come from Credential Manager
(WindAgentV2.Dev/meta) via the bench_deepswe harness.
"""
from __future__ import annotations

import argparse
import hashlib
import json
from concurrent.futures import ThreadPoolExecutor
import os
import re
import shutil
import stat
import subprocess
import sys
import time
import tomllib
import zipfile
from pathlib import Path

HOME = Path(os.environ.get("DEEPSWE_HOME", r"D:\data\deepswe")).resolve()
TASKS_ROOT = HOME / "deep-swe" / "tasks"
DOWNLOADS = Path(os.environ.get("DEEPSWE_DOWNLOADS", r"D:\tải xuống")).resolve()
RUNS = HOME / "runs"
RESULTS = RUNS / "results.jsonl"
BASE_TAG = "swe-base"
MODEL = "meta/muse-ember-1.1"
PROVIDER_BASE = "https://api.meta.ai/v1"
RUNTIME_ROOT = str(HOME / "nvx-root-variant")


def log(msg: str) -> None:
    print(f"[deepswe {time.strftime('%H:%M:%S')}] {msg}", flush=True)


def _force_remove(func, path, _exc):
    os.chmod(path, stat.S_IWRITE)
    func(path)


def _long(p: Path) -> Path:
    # Long-path prefix: deep node_modules trees exceed MAX_PATH (260)
    # and plain shutil operations fail partway through them.
    if os.name != "nt" or str(p).startswith("\\\\?\\"):
        return p
    return Path("\\\\?\\" + str(p.resolve()))


def rmtree(p: Path) -> None:
    # Non-fatal: a cleanup error must never turn a finished task into driver_error.
    if not p.exists():
        return
    try:
        shutil.rmtree(_long(p), onerror=_force_remove)
    except Exception as e:
        log(f"rmtree failed (continuing): {p}: {e}")


def git(cwd: Path, *args: str, check: bool = True, stdin: str | None = None) -> subprocess.CompletedProcess:
    r = subprocess.run(
        ["git", *args], cwd=cwd, input=stdin, capture_output=True, text=True,
        encoding="utf-8", errors="replace",
    )
    if check and r.returncode != 0:
        raise RuntimeError(f"git {' '.join(args)} failed rc={r.returncode}: {r.stderr.strip()}")
    return r


def bench_bin() -> Path:
    # HOME/bench-bin.txt overrides the env var, so a rebuilt harness (new
    # target dir while the old exe is still running) reaches a running queue.
    override = HOME / "bench-bin.txt"
    if override.exists():
        path = override.read_text(encoding="utf-8").strip()
        if path and Path(path).is_file():
            return Path(path)
    env_bin = os.environ.get("DEEP_BENCH_BIN")
    if env_bin:
        return Path(env_bin)
    repo = Path(__file__).resolve().parents[2]
    cands = sorted(
        (repo / "target" / "debug" / "deps").glob("bench_deepswe-*.exe"),
        key=lambda p: p.stat().st_mtime,
    )
    if not cands:
        raise RuntimeError("bench_deepswe binary not built; run cargo test -p windagent-runtime-host --test bench_deepswe --no-run")
    return cands[-1]


def load_task(task_id: str) -> dict:
    tdir = TASKS_ROOT / task_id
    meta = tomllib.loads((tdir / "task.toml").read_text(encoding="utf-8"))
    md = meta.get("metadata", {})
    repo_url = md["repository_url"].removesuffix(".git")
    slug = repo_url.rsplit("/", 2)[-2] + "/" + repo_url.rsplit("/", 1)[-1]
    return {
        "id": task_id,
        "dir": tdir,
        "language": md.get("language", ""),
        "repo_url": repo_url,
        "repo_name": repo_url.rsplit("/", 1)[-1],
        "slug": slug,
        "base_commit": md["base_commit_hash"],
        "instruction": (tdir / "instruction.md").read_text(encoding="utf-8").strip(),
    }


def find_zip(task: dict) -> Path:
    name = f"{task['repo_name']}-{task['base_commit']}.zip"
    p = DOWNLOADS / name
    if p.exists():
        return p
    matches = sorted(DOWNLOADS.glob(f"{task['repo_name']}-*.zip"))
    for m in matches:
        if task["base_commit"] in m.name:
            return m
    raise RuntimeError(f"archive for {task['slug']}@{task['base_commit']} not in {DOWNLOADS} (expected {name})")


def _resolve_zip_top(src: Path, repo_name: str, base_commit: str) -> Path | None:
    """Top dir of an extracted GitHub archive under src, or None.

    A short base_commit_hash (e.g. eicrud's "68dafce") never matches the
    archive top dir, which carries the full SHA ("eicrud-68dafce500...").
    Resolve by prefix before deciding extraction is needed; the old code
    keyed existence on the short name (re-extracting every call) and could
    fall back to that nonexistent short path, so copytree died with
    WinError 3 on .../src/eicrud-68dafce.
    """
    exact = src / f"{repo_name}-{base_commit}"
    if exact.is_dir():
        return exact
    if not src.is_dir():
        return None
    dirs = [d for d in src.iterdir() if d.is_dir()]
    for prefix in (f"{repo_name}-{base_commit}", f"{repo_name}-"):
        matches = sorted(d for d in dirs if d.name.startswith(prefix))
        if matches:
            return matches[0]
    return dirs[0] if len(dirs) == 1 else None


def _dockerfile_excludes(task: dict) -> list[str]:
    """Patterns the Dockerfile appends to .git/info/exclude via echo/printf."""
    if "dir" not in task:
        return []
    df = task["dir"] / "environment" / "Dockerfile"
    if not df.is_file():
        return []
    text = df.read_text(encoding="utf-8").replace("\\\n", " ")
    out: list[str] = []
    for _, body in re.findall(r"(?:echo|printf)\s+(['\"])(.*?)\1\s*>>\s*\S*\.git/info/exclude", text):
        for pattern in body.replace("\\n", "\n").splitlines():
            if pattern.strip() and pattern.strip() not in out:
                out.append(pattern.strip())
    return out


def prepare_snapshot(task: dict, target: Path) -> Path:
    src = RUNS / task["id"] / "src"
    top = _resolve_zip_top(src, task["repo_name"], task["base_commit"])
    if top is None:
        src.mkdir(parents=True, exist_ok=True)
        with zipfile.ZipFile(find_zip(task)) as zf:
            zf.extractall(_long(src))
        top = _resolve_zip_top(src, task["repo_name"], task["base_commit"])
    if top is None or not top.is_dir():
        raise RuntimeError(
            f"extracted archive for {task['slug']}@{task['base_commit']} has no top dir in {src}")
    if target.exists():
        rmtree(target)
    target.mkdir(parents=True)
    shutil.copytree(_long(top), _long(target), dirs_exist_ok=True)
    git(target, "init", "-q")
    git(target, "config", "user.email", "swe@localhost")
    git(target, "config", "user.name", "swe")
    git(target, "config", "core.hooksPath", "/dev/null")
    # Commit the archive bytes as-is: a host-global core.autocrlf=true would
    # store LF blobs under CRLF working files, which the guest's git then
    # reports as modified (and an agent "restoring" them leaks EOL noise
    # into model.patch).
    git(target, "config", "core.autocrlf", "false")
    # WindAgent's per-session files in the guest work tree (gateway.json…)
    # must never enter the setup tree or the patch.
    (target / ".git" / "info").mkdir(parents=True, exist_ok=True)
    with open(target / ".git" / "info" / "exclude", "a", encoding="utf-8", newline="\n") as f:
        f.write("/.windagent/\n/.windagent-cache/\n/.windagent-synced\n")
        # The image's own excludes (files its setup generates, e.g. dateutil's
        # zoneinfo tarball): setup appends them in the guest, but the VM work
        # tree is rebuilt from the host copy, so the host must carry them too.
        for pattern in _dockerfile_excludes(task):
            f.write(pattern + "\n")
    git(target, "add", "-A")
    git(target, "commit", "-q", "-m", "base snapshot")
    git(target, "tag", BASE_TAG)
    return target


# --- guest setup scripts (Dockerfile RUN steps after the clone, translated) ---

_GUEST_PATH = "/usr/local/sbin:/usr/local/bin:/root/.local/bin:/root/.cargo/bin:/root/go/bin:/usr/local/go/bin:$PATH"
# Offline VMs cannot reach DNS: resolve localhost from /etc/hosts first, or
# glibc answers EAI_AGAIN for it (clack's vitest failed to start).
_GUEST_LOCALHOST = (
    "grep -qE '^127\\.0\\.0\\.1[[:space:]].*\\blocalhost\\b' /etc/hosts 2>/dev/null"
    " || echo '127.0.0.1 localhost' >> /etc/hosts\n"
    "grep -qE '^hosts:.*files' /etc/nsswitch.conf 2>/dev/null"
    " || { sed -i '/^hosts:/d' /etc/nsswitch.conf 2>/dev/null; echo 'hosts: files dns' >> /etc/nsswitch.conf; }\n"
)
# The guest agent's default environment is the kernel console's (TERM=linux,
# no locale); is-unicode-supported then answers false and clack's snapshots
# render ASCII. A container run without a TTY has no TERM and a UTF-8 locale.
_GUEST_LOCALE = "export LANG=C.UTF-8\nunset TERM\n"
# Many-file tools (mongod, jest workers) die with EMFILE at the default
# 1024 open-file limit; raise it where the hard limit allows. Pagers must
# never block a non-interactive guest shell waiting for a TTY keypress.
_ULIMIT_NOFILE = "ulimit -n 65536 2>/dev/null || true\n"
_GUEST_PAGER = "export PAGER=cat MANPAGER=cat LESS=-R GIT_PAGER=cat\n"
_GUEST_ENV = f"export PATH={_GUEST_PATH}\nexport HOME=/root\n" + _ULIMIT_NOFILE + _GUEST_LOCALE + _GUEST_PAGER + _GUEST_LOCALHOST

_APT = (
    "export DEBIAN_FRONTEND=noninteractive\n"
    "for i in 1 2 3; do apt-get update -qq && break || sleep 5; done\n"
    "apt-get update -qq || true\n"
)
# The guest's distro Python (3.14) is newer than the task images' and than
# what pinned dependencies build on (pydantic-core/PyO3 <= 3.13, msgspec,
# aiohttp, uvloop without 3.14 wheels), so Python tasks get a CPython 3.12
# venv from uv, first on PATH via /usr/local/bin for setup, agent and eval.
# The task images were built from the dataset snapshot (every task file is
# dated 2026-08-27); unpinned dependencies resolved today drift past them
# (anyio 4.16 / pytest 9.2 deprecations under filterwarnings=error broke
# collection in fastapi and dateutil). Resolve as of that date.
DEPS_CUTOFF = "2026-08-27T00:00:00Z"
_DEPS_AS_OF = (
    # Not NPM_CONFIG_BEFORE: Debian's npm keeps the env value a string and
    # dies on it (this.before.toISOString is not a function, ink).
    f"export UV_EXCLUDE_NEWER={DEPS_CUTOFF}\n"
)
_PIP_AS_OF = (
    "pip install --help 2>/dev/null | grep -q -- --uploaded-prior-to"
    f" && export PIP_UPLOADED_PRIOR_TO={DEPS_CUTOFF}"
    " && echo \"pip resolves as of $PIP_UPLOADED_PRIOR_TO\"\n"
)
_PYTHON_VENV = (
    "pip install --break-system-packages -q uv\n"
    "uv python install 3.12\n"
    "uv venv /opt/py --python 3.12 --seed\n"
    # Wrappers, not symlinks: a venv interpreter reached through a symlink
    # outside the venv does not find pyvenv.cfg and runs as the base Python.
    "for b in python python3 pip pip3; do printf '#!/bin/sh\\nexec /opt/py/bin/%s \"$@\"\\n' $b > /usr/local/bin/$b; chmod 755 /usr/local/bin/$b; done\n"
    "python3 -c 'import sys; assert sys.prefix == \"/opt/py\", sys.prefix'\n"
    "hash -r\n"
    "python3 --version\n"
)
_PYTEST_8 = (
    "printf 'pytest<9\\n' > /opt/py-constraints.txt\n"
    "export PIP_CONSTRAINT=/opt/py-constraints.txt UV_CONSTRAINT=/opt/py-constraints.txt\n"
)
# Console scripts the task steps installed into the venv (pytest, ...):
# their shebang names /opt/py/bin/python, so plain symlinks work for them.
_PYTHON_VENV_SCRIPTS = (
    "for f in /opt/py/bin/*; do n=${f##*/}; case $n in python*|pip|pip3|activate*|deactivate) continue;; esac; "
    "[ -e /usr/local/bin/$n ] || ln -s \"$f\" /usr/local/bin/$n; done\n"
    "hash -r\n"
)
_TASK_EXTRAS = {
    "anko-typed-variable-bindings": "go install golang.org/x/tools/cmd/goyacc@v0.42.0\n",
    "arcane-drift-detection-baselines": "",  # mod download handled below
}

_AIOMONITOR_PIP = """pip install --no-cache-dir --break-system-packages \\
    aioconsole==0.8.1 aiohttp==3.10.10 aiotools==1.7.0 attrs==24.2.0 build==1.2.2.post1 \\
    'click>=8.0' docutils==0.21.2 ipdb==0.13.13 'janus>=1.0' 'jinja2>=3.1.2' \\
    mypy==1.13.0 pre-commit==3.5.0 'prompt_toolkit>=3.0' pytest==8.3.3 \\
    pytest-asyncio==0.24.0 pytest-aiohttp==1.0.5 pytest-cov==4.0.0 pytest-sugar==0.9.7 \\
    ruff==0.7.2 telnetlib3==2.0.4 terminaltables==3.1.10 towncrier==24.8.0 \\
    'trafaret>=2.1.1' types-requests 'typing-extensions>=4.1' uvloop==0.21.0
"""


def setup_script(task: dict) -> str:
    lang = task["language"].lower()
    tid = task["id"]
    head = _GUEST_ENV + _APT
    verify = {"go": "go version", "python": "python3 --version"}.get(lang, "node --version")
    tail = f"git config core.hooksPath /dev/null\nln -sf /usr/bin/python3 /usr/bin/python || true\n{verify}\n"
    if lang == "go":
        mod = "(cd backend && go mod download)" if tid == "arcane-drift-detection-baselines" else "go mod download"
        body = (
            "apt-get install -y -qq git curl ca-certificates build-essential golang-go python3 python3-pip\n"
            "go version\n"
            f"{mod}\n"
            "go install github.com/ctrf-io/go-ctrf-json-reporter/cmd/go-ctrf-json-reporter@v0.1.0\n"
            "export PATH=/root/go/bin:$PATH\n"
            + _TASK_EXTRAS.get(tid, "")
        )
        return head + body + tail
    if lang == "python":
        pkgs = "git curl ca-certificates build-essential python3 python3-pip python3-venv\n"
        if tid == "aiomonitor-task-snapshots-diff":
            body = (
                f"apt-get install -y -qq {pkgs}"
                + _AIOMONITOR_PIP
                + "export SETUPTOOLS_SCM_PRETEND_VERSION=0.7.1\n"
                + "pip install --break-system-packages -e .\n"
                + "export PYTHONUNBUFFERED=1\n"
            )
            return head + body + tail
        body = (
            f"apt-get install -y -qq {pkgs}"
            "pip install --break-system-packages -e tests/tests_helpers\n"
            "pip install --break-system-packages -r requirements/test_extra_new.txt\n"
            "pip install --break-system-packages -e .\n"
        )
        return head + body + tail
    if lang in ("typescript", "javascript", "node"):
        if tid == "arktype-json-schema-refs-dependencies":
            body = (
                "apt-get install -y -qq git curl ca-certificates build-essential nodejs npm python3 python3-pip\n"
                "node --version; npm --version\n"
                "command -v pnpm >/dev/null 2>&1 || npm install -g pnpm\n"
                "pnpm i --frozen-lockfile --ignore-scripts\n"
                "npm install --prefix /opt/ctrf mocha-ctrf-json-reporter@0.0.11\n"
                "test -f /opt/ctrf/node_modules/mocha-ctrf-json-reporter/dist/index.js\n"
                "cp -a node_modules /work/node_modules 2>/dev/null || true\n"
            )
            return head + body + tail
        # awilix
        body = (
            "apt-get install -y -qq git curl ca-certificates build-essential nodejs npm python3 python3-pip\n"
            "node --version; npm --version\n"
            "export NODE_ENV=development\n"
            "npm install --include=dev\n"
            "git checkout -- package-lock.json\n"
            "mkdir -p /opt/jest-ctrf && cd /opt/jest-ctrf\n"
            "npm install --no-audit --no-fund jest-ctrf-json-reporter@0.0.11 jest-environment-node@29.7.0\n"
            "node -e \"require('/opt/jest-ctrf/node_modules/jest-ctrf-json-reporter')\"\n"
            "node -e \"require.resolve('/opt/jest-ctrf/node_modules/jest-ctrf-json-reporter/dist/index.js')\"\n"
            "cd /tmp/work\n"
            "cp -a node_modules /work/node_modules 2>/dev/null || true\n"
        )
        return head + body + tail
    raise RuntimeError(f"unsupported language {lang!r} for task {tid}")


def _dockerfile_steps(task: dict) -> list[str]:
    """Translate environment/Dockerfile RUN/ENV steps (after the clone, which
    the host snapshot replaces) into a guest shell script body."""
    df = (task["dir"] / "environment" / "Dockerfile").read_text(encoding="utf-8")
    joined = df.replace("\\\n", " ")
    steps = []
    for raw in joined.splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("ENV "):
            # /tmp does not survive the offline reboot after setup (only the
            # root fs does): caches the image kept under /tmp (goreleaser's
            # GOMODCACHE=/tmp/gomodcache) move to /var/tmp.
            env = re.sub(r"=/tmp/(?!work\b)", "=/var/tmp/", line[4:].strip())
            steps.append("export " + env)
            continue
        if line.startswith("ARG "):
            # Build args with a default (ARG NAME=value) become shell vars
            # a caller may still override; bare ARG NAME has nothing to set.
            name, sep, value = line[4:].strip().partition("=")
            if sep and re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", name):
                steps.append(f"export {name}=\"${{{name}:-{value.strip().strip(chr(34))}}}\"")
            continue
        if not line.startswith("RUN "):
            continue
        cmd = line[4:].strip()
        if "git clone" in cmd or "core.hooksPath" in cmd:
            continue
        if "git status --porcelain" in cmd:
            # Keep the rest of the RUN (e.g. the out-of-tree CTRF reporter
            # install): drop only the top-level `&&` segments of the
            # porcelain check, plus a then-dangling trailing `cd`.
            # ...but keep one that feeds untracked files into the excludes.
            parts = [(p, sep) for p, sep in _split_top(cmd, ("&&", ";"))
                     if "porcelain" not in p or "info/exclude" in p]
            while parts and re.fullmatch(r"cd\s+\S+", parts[-1][0]):
                parts.pop()
            if not parts:
                continue
            cmd = " ".join(f"{p} {sep}" for p, sep in parts[:-1]) + (" " if len(parts) > 1 else "") + parts[-1][0]
        cmd = cmd.replace("cd /app", "cd /tmp/work").replace("/app/", "/tmp/work/")
        if "repo.mongodb.org" in cmd:
            # The guest's Ubuntu (26.04) is newer than any MongoDB 7.0 apt
            # suite; use the 22.04 one the image's base could resolve (eicrud).
            cmd = cmd.replace("$(lsb_release -cs)", "jammy").replace(
                '$(. /etc/os-release && echo "$ID")', "ubuntu")
        cmd = re.sub(r"\b(pip3? install)\b(?! --break-system-packages)",
                     r"\1 --break-system-packages", cmd)
        steps.append(cmd)
    return steps


def _split_top_and(cmd: str) -> list[str]:
    """Split a shell command on `&&` outside quotes, parentheses and $(...)."""
    return [p for p, _ in _split_top(cmd, ("&&",))]


def _split_top(cmd: str, seps: tuple[str, ...]) -> list[tuple[str, str]]:
    """(segment, separator after it) at top level: outside quotes, (...), {...}."""
    parts, buf, depth, quote, i = [], [], 0, "", 0
    while i < len(cmd):
        c = cmd[i]
        if quote:
            if c == quote:
                quote = ""
        elif c in "'\"":
            quote = c
        elif c in "({":
            depth += 1
        elif c in ")}":
            depth = max(0, depth - 1)
        elif depth == 0 and (sep := next((x for x in seps if cmd.startswith(x, i)), None)):
            parts.append(("".join(buf).strip(), sep))
            buf, i = [], i + len(sep)
            continue
        buf.append(c)
        i += 1
    parts.append(("".join(buf).strip(), ""))
    return [(p, sep) for p, sep in parts if p]


def _toolchain_gate(task: dict) -> str:
    """Shell check for the commands the verifier declares via `require_cmd`
    in tests/test.sh; empty when the task declares none (or has no test.sh)."""
    test_sh = task["dir"] / "tests" / "test.sh"
    if not test_sh.is_file():
        return ""
    cmds: list[str] = []
    for name in re.findall(r"\brequire_cmd\s+([A-Za-z0-9_.+-]+)",
                           test_sh.read_text(encoding="utf-8", errors="replace")):
        if name not in cmds:
            cmds.append(name)
    if not cmds:
        return ""
    return (
        "_deepswe_missing=0\n"
        f"for _cmd in {' '.join(cmds)}; do command -v \"$_cmd\" >/dev/null 2>&1 || "
        "{ echo \"SETUP_TOOLCHAIN_MISSING $_cmd\"; _deepswe_missing=1; }; done\n"
        "[ \"$_deepswe_missing\" -eq 0 ] || exit 1\n"
    )


# The task images (mars-base) ship Node 24; the guest distro's is 22, and
# tests gated on the Node major (arktype's regex modifiers, >= 24) then never
# register and count as failed. The official build goes to /usr/local and is
# linked into /usr/bin too: the agent's commands run with the guest's default
# PATH, which has no /usr/local/bin.
_NODE_24 = (
    "_n=$(curl -fsSL https://nodejs.org/dist/latest-v24.x/SHASUMS256.txt"
    " | grep -o 'node-v24[0-9.]*-linux-x64.tar.xz' | head -n1)\n"
    "if [ -n \"$_n\" ]; then\n"
    "  for i in 1 2 3; do curl -fsSL \"https://nodejs.org/dist/latest-v24.x/$_n\" -o /tmp/node24.tar.xz && break; sleep 5; done\n"
    "  tar -xJf /tmp/node24.tar.xz -C /usr/local --strip-components=1 && rm -f /tmp/node24.tar.xz\n"
    "  for b in node npm npx corepack; do ln -sf /usr/local/bin/$b /usr/bin/$b; done\n"
    "fi\n"
    "node --version\n"
)

# pnpm installs in the task images sometimes fetch a tarball that has since
# been removed from the registry (ERR_PNPM_FETCH_404, drizzle). Retry once
# without that package; the toolchain gate at the end of setup still fails
# the task when the verifier's required tools are missing, so excluding a
# package cannot produce a false-green setup. Written for /bin/sh (the
# guest exec shell): no PIPESTATUS, so log to a file and capture $?.
_PNPM_INSTALL = r"""_pnpm_install() {
  pnpm i --frozen-lockfile --ignore-scripts "$@" > /tmp/pnpm.log 2>&1; _rc=$?
  cat /tmp/pnpm.log
  if [ "$_rc" -ne 0 ] && grep -q 'ERR_PNPM_FETCH_404' /tmp/pnpm.log; then
    _pkg=$(grep -o 'ERR_PNPM_FETCH_404.*' /tmp/pnpm.log | grep -oE '[A-Za-z0-9@._/-]+\.tgz' | head -1 | sed 's#.*/##; s/-[0-9].*//')
    if [ -n "$_pkg" ]; then
      echo "SETUP_PNPM_EXCLUDED $_pkg (404)"
      pnpm i --frozen-lockfile --ignore-scripts --filter "!$_pkg" "$@"
      return $?
    fi
  fi
  return "$_rc"
}
"""

# Best-effort Go build-cache warm-up after `go mod download` (a Dockerfile
# step): compiling every test binary once (`-run '^$'` runs none) keeps the
# agent's and verifier's cold builds from timing out (arcane). The cache
# lives under /var/tmp so it survives the offline reboot after setup, and
# _eval_script exports the same GOCACHE. arcane keeps go.mod in backend/.
_GO_CACHE_WARM = (
    "export GOCACHE=/var/tmp/gocache\n"
    "mkdir -p /var/tmp/gocache\n"
    "if [ -f /tmp/work/go.mod ]; then (cd /tmp/work && timeout 900 go test -run '^$' ./... >/tmp/gocache-warm.log 2>&1) || true; "
    "elif [ -f /tmp/work/backend/go.mod ]; then (cd /tmp/work/backend && timeout 900 go test -run '^$' ./... >/tmp/gocache-warm.log 2>&1) || true; fi\n"
    "tail -n 20 /tmp/gocache-warm.log 2>/dev/null || true\n"
)


def _rewrite_pnpm_step(step: str) -> str:
    """Replace a top-level `pnpm i|install` segment with `_pnpm_install`,
    preserving `cd ... &&` prefix segments and trailing pnpm arguments.
    The helper owns `--frozen-lockfile`/`--ignore-scripts`, so drop those
    exact tokens from the segment: pnpm rejects a repeated
    `--frozen-lockfile` outright."""
    parts = _split_top(step, ("&&", ";"))
    if not parts:
        return step
    rebuilt = ""
    for seg, sep in parts:
        m = re.match(r"pnpm\s+(?:i|install)(?=\s|$)", seg)
        if m:
            seg = "_pnpm_install" + seg[m.end():]
            seg = re.sub(r"\s--(?:frozen-lockfile|ignore-scripts)(?=\s|$)", "", seg)
        rebuilt += seg + (f" {sep} " if sep else "")
    return rebuilt.strip()


def _setup_step_tolerated(step: str) -> bool:
    # Explicit allowlist of tolerated setup-step failures: a step the
    # Dockerfile itself guards with a trailing `|| true`/`|| :` (its own
    # "optional" marker, e.g. optional installs) and a lone `git config`
    # (a compound step is never tolerated wholesale: its other half could
    # be the part that matters).
    s = step.strip()
    return bool(re.search(r"\|\|\s*(?:true|:)\s*$", s)) or bool(re.fullmatch(r"git\s+config\b[^;&|]*", s))


def _single_quote(s: str) -> str:
    return "'" + s.replace("'", "'\\''") + "'"


def _wrap_setup_step(step: str) -> str:
    """One Dockerfile step in its own subshell, with Docker's `sh -c`
    semantics (no added `set -e`: `RUN a; b` runs b after a fails, and the
    step's status is its last command's). A failed step is never silent: it
    prints `SETUP_STEP_FAILED: <step>`. It aborts setup (exit 1) only when
    DEEP_SETUP_FAIL_FAST=1, because the guest image differs from the task
    image and a step that fails here may be harmless; the toolchain gate at
    the end still fails a setup that cannot run the verifier. `export`
    steps stay unwrapped so the variable persists in the setup shell."""
    if step.startswith("export "):
        return step + "\n"
    body = f"( cd /tmp/work; {step} )"
    if _setup_step_tolerated(step):
        return body + " || true\n"
    abort = "; exit 1" if os.environ.get("DEEP_SETUP_FAIL_FAST") == "1" else ""
    return body + f" || {{ echo {_single_quote('SETUP_STEP_FAILED: ' + step)}{abort}; }}\n"


def setup_script_v2(task: dict) -> str:
    lang = task["language"].lower()
    pkgs = "git curl ca-certificates build-essential python3 python3-pip python3-venv rsync unzip xz-utils"
    if lang == "go":
        pkgs += " golang-go"
    elif lang == "rust":
        pkgs += " cargo rustc"
    steps = _dockerfile_steps(task)
    # Python by what the steps do, not only the label (httpx is tagged
    # typescript but pip-installs its requirements).
    # Non-node tasks may still use node tooling (e.g. boa's junit-to-ctrf).
    uses_node = re.search(r"(^|[\s;&|(])(node|npm|npx|pnpm|corepack|bunx?)\s", "\n".join(steps))
    py = lang == "python" or (
        lang not in ("go", "rust") and not uses_node
        and bool(re.search(r"\bpip3? install|python3? -m pip ", "\n".join(steps))))
    if lang in ("typescript", "javascript", "node") or uses_node:
        pkgs += " nodejs npm"
    # ripgrep separately and best-effort: the agent prompt recommends `rg`,
    # but an unavailable package must not fail guest setup.
    lines = [_GUEST_ENV, _APT, f"apt-get install -y -qq {pkgs}\n",
             "apt-get install -y -qq ripgrep || true\n", _DEPS_AS_OF]
    if "nodejs" in pkgs:
        lines.append(_NODE_24)
    if py:
        lines.append(_PYTHON_VENV)
        lines.append(_PIP_AS_OF)
        if not re.search(r"pytest\s*(>=|==|~=)\s*9", "\n".join(steps)):
            # Unpinned dev requirements now resolve to pytest 9.x, whose new
            # deprecations break collection in repos with filterwarnings=error
            # (dateutil); the task images were built with pytest 8.
            lines.append(_PYTEST_8)
    joined = "\n".join(steps)
    if re.search(r"\bbunx?\b", joined):
        # mars-base ships bun; the guest gets it from npm (bun + bunx).
        lines.append("command -v bun >/dev/null 2>&1 || npm install -g bun\n")
    if "pnpm" in joined:
        lines.append("npm install -g pnpm@10 || corepack enable || npm install -g pnpm\n")
        lines.append("ln -sf /usr/local/bin/pnpm /usr/bin/pnpm 2>/dev/null || true\n")
    if re.search(r"\bpnpm\s+(?:i|install)(?=\s|$)", joined):
        lines.append(_PNPM_INSTALL)
        steps = [_rewrite_pnpm_step(s) for s in steps]
        joined = "\n".join(steps)
    if lang == "go":
        lines.append("go version\n")
    # Docker starts every RUN in WORKDIR (/app); a `cd` inside one step
    # (e.g. into /opt/jest-ctrf) must not leak into the next.
    # ...and in its own shell: a `set -eu` inside one RUN must not leak.
    # A failed step is reported (SETUP_STEP_FAILED) and, with
    # DEEP_SETUP_FAIL_FAST=1, aborts setup (allowlist: _setup_step_tolerated).
    lines.append("".join(_wrap_setup_step(s) for s in steps))
    if lang == "go":
        lines.append(_GO_CACHE_WARM)
    if py and re.search(r"pip3? install\b[^&;|\n]*\s-e\s+\.", joined):
        # The snapshot has no git tags, so a VCS-derived version (setuptools_scm)
        # comes out as 0.x; a later dependency (dateutil's freezegun needs
        # python-dateutil>=2.7) then replaced the editable repo with the PyPI
        # release, and the tests imported site-packages, not the repo.
        lines.append("(cd /tmp/work && pip install --no-deps -e .)\n")
    if py:
        lines.append(_PYTHON_VENV_SCRIPTS)
    env = _task_env(task)
    if env:
        # For the agent's commands (plain `sh -c`, no image ENV): see agent_prompt.
        lines.append(f"mkdir -p /etc/profile.d\ncat > {TASK_ENV_FILE} <<'DEEPSWE_ENV'\n{env}DEEPSWE_ENV\n")
    if lang in ("typescript", "javascript", "node"):
        lines.append(_ARCHIVE_NODE_MODULES)
    node_verify = "node --version && pnpm --version" if "pnpm" in joined else "node --version"
    verify = {"go": "go version", "python": "python3 --version",
              "rust": "cargo --version"}.get(lang, node_verify if lang in ("typescript", "javascript", "node") else "git --version")
    lines.append(f"cd /tmp/work\ngit config core.hooksPath /dev/null\nln -sf /usr/bin/python3 /usr/bin/python || true\n{verify}\n")
    # Last, after the venv console-script links above: fail setup loudly
    # instead of grading a verifier that cannot start for lack of a tool.
    lines.append(_toolchain_gate(task))
    return "".join(lines)


def agent_prompt(task: dict) -> str:
    return (
        f"{task['instruction']}\n\n"
        "---\n"
        "The repository in the workspace root is checked out at the commit where the issue "
        "above was reported. Fix it by changing the source code. Do not modify or add test "
        "files; hidden tests will check your change.\n"
        "You run in autonomous mode inside a Linux VM guest (root, /tmp/work is the repo "
        "root) with the language toolchain and the task dependencies already installed; "
        "command network access is disabled. You have about 2 hours: explore briefly, "
        "then start editing.\n"
        "Workflow (runtime-gated, do not skip a phase): spec via spec_write (one short "
        "row per spec behaviour, each with id, expected and the exact probe command; "
        "patch rows by id, never resend them) -> "
        "reproduce with run_probe (red on the pristine tree before editing) -> implement "
        "-> verify with run_tests/run_probe (green, unmasked, after the last edit) -> "
        "request_review -> submit. A row counts as completed only when its probe ran "
        "green after the last edit; the turn finishes only when submit is accepted. "
        "todo_write is only your short list of next steps (3-8 one-line items).\n"
        "If two readings of a spec sentence are defensible and budget remains, fork both as "
        "commits and call `candidate_select` rather than guessing.\n"
        "Before acting, call activate_skill for repo-orientation, writing-spec, "
        "working-checklist and test-first-bugfix. Before finishing, call activate_skill for "
        "verification-before-completion and requesting-review.\n"
        "Use run_command to build and run tests, e.g. "
        "`go test ./...`, `python3 -m pytest <file> -q`, or `npm test`. Commit work in "
        "progress regularly (`git add -A && git commit -m wip`) and make a final commit "
        "when done. Keep scratch/probe files out of the repository (under `/tmp`) or "
        "delete them before finishing. Before finishing, run the tests relevant to the "
        "change and `git status` so only intended files changed.\n"
        + (f"The task's environment variables (from its original container image) are in "
           f"{TASK_ENV_FILE}; source it before build/test commands, e.g. "
           f"`. {TASK_ENV_FILE} && <command>`.\n" if _task_env(task) else "")
        + "When you are done, call submit with a one-paragraph summary of the change."
    )


def run_harness(env: dict, log_path: Path) -> dict:
    cmd_env = {**os.environ, **env}
    t0 = time.time()
    with open(log_path, "w", encoding="utf-8") as logf:
        r = subprocess.run(
            [str(bench_bin()), "--ignored", "--nocapture", "deepswe_bench_one"],
            env=cmd_env, stdout=logf, stderr=subprocess.STDOUT, text=True,
        )
    log(f"harness rc={r.returncode} elapsed={time.time()-t0:.0f}s log={log_path}")
    out_dir = Path(env["DEEP_OUT"])
    result_path = out_dir / "windagent.json"
    if not result_path.exists():
        return {"error": f"no windagent.json (rc={r.returncode})"}
    return json.loads(result_path.read_text(encoding="utf-8"))


def company_metrics(agent_out: Path, agent_result: dict | None = None) -> dict | None:
    """Company-mode metrics produced for a task: `agent_result["company"]`
    when the harness/user returned it, else `<agent_out>/company.json`.
    Absent unless company mode actually produced data."""
    if isinstance(agent_result, dict) and isinstance(agent_result.get("company"), dict):
        return agent_result["company"]
    path = agent_out / "company.json"
    if not path.exists():
        return None
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return None
    return data if isinstance(data, dict) else None


def company_mode_enabled(flag: bool = False) -> bool:
    """Company tier bench mode (off by default): `--company` or
    DEEPSWE_COMPANY=1. Only forwards DEEP_COMPANY=1 to the harness; it never
    boots a VM or touches the network itself."""
    return bool(flag) or os.environ.get("DEEPSWE_COMPANY") == "1"


def base_env(task_id: str, phase: str, ws: Path, out_dir: Path, vm_data: Path,
             setup_s: int, agent_s: int, eval_s: int,
             company: bool = False) -> dict:
    env = {
        "DEEP_WS": str(ws),
        "DEEP_MODEL": MODEL,
        "DEEP_PROVIDER_BASE": PROVIDER_BASE,
        "DEEP_PROVIDER_AUTH": "bearer",
        "DEEP_REGISTER_MODEL": "1",
        "DEEP_TIMEOUT_SECS": str(agent_s),
        "DEEP_SETUP_TIMEOUT_SECS": str(setup_s),
        "DEEP_EVAL_TIMEOUT_SECS": str(eval_s),
        "DEEP_VM_DATA_ROOT": str(vm_data),
        "DEEP_VM_RUNTIME_ROOT": RUNTIME_ROOT,
        # Eval gets 4 vCPUs: verifier hooks with fixed timeouts (jest beforeAll
        # 30 s booting Nest+Mongo, cold builds) timed out on 2 vCPUs.
        "DEEP_VM_CPUS": "4" if phase == "eval" else "2",
        "DEEP_VM_RAM_MIB": "4096",
        "DEEP_VM_SCRATCH_GIB": "6",
        "DEEP_VM_NETWORK": "default",
        "DEEP_VM_SCRATCH_TEMPLATE": str(HOME / "scratch-template-6g.ext4"),
        "DEEP_OFFLINE_AFTER_SETUP": "1",
        "DEEP_OUT": str(out_dir),
        # Each overridable from the driver's own env var of the same name.
        "DEEP_IMPORT_TIMEOUT_SECS": os.environ.get("DEEP_IMPORT_TIMEOUT_SECS", "900"),
        "DEEP_PAUSE_ON_PROVIDER_WAIT": os.environ.get("DEEP_PAUSE_ON_PROVIDER_WAIT", "1"),
        "DEEP_WALL_CAP_SECS": os.environ.get("DEEP_WALL_CAP_SECS", str(4 * agent_s)),
        "DEEP_TURN_RETRIES": os.environ.get("DEEP_TURN_RETRIES", "6"),
        # Overridable; empty string means no fallback.
        "DEEP_FALLBACK_MODEL": os.environ.get(
            "DEEP_FALLBACK_MODEL", "openrouter/meta/muse-ember-1.1:free"),
        "DEEP_HOST_ENV": os.environ.get(
            "DEEP_HOST_ENV",
            "WINDAGENT_GATEWAY_FIRST_BYTE_TIMEOUT_SECS=120;"
            "WINDAGENT_GATEWAY_RETRY_BUDGET_SECS=600;"
            "WINDAGENT_AGENT_STREAM_RETRY_BUDGET_SECS=900;"
            # Autonomous run: verification gate + budget block (agent crate).
            "WINDAGENT_FINISH_GATE=1;"
            f"WINDAGENT_TURN_DEADLINE_SECS={agent_s}"),
    }
    # P3.6: forward the driver's snapshot switch to the harness. Only its
    # presence is forwarded here; _run_task rewrites it to the per-task
    # snapshot dir for agent/eval and drops it for the prepare run.
    if os.environ.get("DEEP_SETUP_SNAPSHOT_DIR"):
        env["DEEP_SETUP_SNAPSHOT_DIR"] = os.environ["DEEP_SETUP_SNAPSHOT_DIR"]
    if company_mode_enabled(company):
        env["DEEP_COMPANY"] = "1"
    return env


def _setup_snapshot_dir(run_dir: Path) -> Path | None:
    """Per-task setup snapshot dir (P3.6), or None when snapshot mode is off.

    Snapshot mode is on only when the driver env sets
    DEEP_SETUP_SNAPSHOT_DIR (any non-empty value enables it). The snapshot
    itself always lives at <run>/setup-snapshot so one queue-wide env value
    can never collide across tasks; the harness hash-verifies it before
    reuse and falls back to running setup when it is missing or stale."""
    if not os.environ.get("DEEP_SETUP_SNAPSHOT_DIR"):
        return None
    return run_dir / "setup-snapshot"


def _dir_bytes(path: Path) -> int:
    total = 0
    for root, _dirs, files in os.walk(_long(path)):
        for name in files:
            try:
                total += os.lstat(os.path.join(root, name)).st_size
            except OSError:
                pass
    return total


def _cleanup_setup_snapshot(run_dir: Path, result_rec: dict, keep_vm: bool) -> None:
    """Remove <run>/setup-snapshot once grading is done (~6 GiB per task).

    Runs only after an eval with eval_status "valid": a skipped, never-ran
    or invalid eval keeps the snapshot so a retry or --eval-only rerun can
    still reuse it. --keep-vm or DEEP_KEEP_SETUP_SNAPSHOT=1 keeps it too.
    The outcome is recorded under result_rec["setup_snapshot"]."""
    snap = run_dir / "setup-snapshot"
    if not snap.exists() or result_rec.get("eval_status") != "valid":
        return
    info = result_rec.setdefault("setup_snapshot", {"dir": str(snap)})
    if keep_vm or os.environ.get("DEEP_KEEP_SETUP_SNAPSHOT") == "1":
        info["removed"] = False
        return
    size = _dir_bytes(snap)
    rmtree(snap)
    info["removed"] = not snap.exists()
    info["freed_bytes"] = size if info["removed"] else 0
    log(f"setup snapshot removed={info['removed']} freed={size / 2**30:.1f} GiB: {snap}")


def _num_or_none(value) -> float | None:
    return float(value) if isinstance(value, (int, float)) and not isinstance(value, bool) else None


def token_usage(session_jsonl: Path) -> dict:
    """Aggregate a session.jsonl. Beyond the token totals, cache reads,
    peak context (max input_tokens per call), first-byte latency and call
    durations (P1.5): ``first_byte_ms`` sums every logged first-byte time,
    ``ttfb_ms`` only those paired with a valid started/ended duration, so
    ``ttfb_share`` stays a same-calls ratio."""
    tot = {"input": 0, "cached": 0, "output": 0, "reasoning": 0, "calls": 0,
           "rate_limited": 0, "max_ctx": 0, "first_byte_ms": 0.0,
           "model_time_ms": 0.0, "ttfb_ms": 0.0}
    net_attempts = []
    if not session_jsonl.exists():
        return {**tot, "net_attempts": net_attempts}
    net_re = re.compile(r"\b(curl|wget|git\s+(clone|fetch|pull)|pip\s+install|npm\s+install|pnpm\s+install|apt-get)\b")
    for line in session_jsonl.read_text(encoding="utf-8", errors="replace").splitlines():
        try:
            rec = json.loads(line)
        except json.JSONDecodeError:
            continue
        p = rec.get("payload") or {}
        if rec.get("type") == "model_call_finished":
            inp = int(p.get("input_tokens") or 0)
            tot["input"] += inp
            tot["cached"] += int(p.get("cache_read_tokens") or 0)
            tot["output"] += int(p.get("output_tokens") or 0)
            tot["reasoning"] += int(p.get("reasoning_tokens") or 0)
            tot["calls"] += 1
            tot["max_ctx"] = max(tot["max_ctx"], inp)
            fb = _num_or_none(p.get("first_byte_ms"))
            if fb is not None:
                tot["first_byte_ms"] += fb
            started, ended = _num_or_none(p.get("started")), _num_or_none(p.get("ended"))
            if started is not None and ended is not None and ended >= started:
                tot["model_time_ms"] += ended - started
                if fb is not None:
                    tot["ttfb_ms"] += fb
        s = json.dumps(rec)
        if "429" in s and ("rate" in s.lower() or "limit" in s.lower()):
            tot["rate_limited"] += 1
        # run_command texts live in tool call records; scan coarsely.
        if '"run_command"' in s:
            m = net_re.search(s)
            if m:
                net_attempts.append(m.group(0))
    tot["net_attempts"] = net_attempts[:20]
    return tot


def cache_share(usage: dict) -> float | None:
    """cached / input tokens, or None when no input was logged."""
    inp = usage.get("input") or 0
    return (usage.get("cached") or 0) / inp if inp else None


def ttfb_share(usage: dict) -> float | None:
    """Paired first-byte time / model-call duration, or None."""
    dur = usage.get("model_time_ms") or 0
    return (usage.get("ttfb_ms") or 0) / dur if dur else None


def all_attempts_usage(run_dir: Path) -> dict:
    """token_usage summed over every session log of the run: current +
    preserved attempts (``agent-out*``), P5.4 candidate dirs
    (``candidate-*/agent-out*``), and review-child logs
    (``subagent-*.jsonl`` next to each parent ``session.jsonl``)."""
    tot = {"input": 0, "cached": 0, "output": 0, "reasoning": 0, "calls": 0,
           "rate_limited": 0, "max_ctx": 0, "first_byte_ms": 0.0,
           "model_time_ms": 0.0, "ttfb_ms": 0.0, "net_attempts": []}
    sessions = sorted(set(run_dir.glob("agent-out*/session.jsonl"))
                      | set(run_dir.glob("agent-out*/subagent-*.jsonl"))
                      | set(run_dir.glob("candidate-*/agent-out*/session.jsonl"))
                      | set(run_dir.glob("candidate-*/agent-out*/subagent-*.jsonl")))
    for session in sessions:
        u = token_usage(session)
        for k in ("input", "cached", "output", "reasoning", "calls", "rate_limited",
                  "first_byte_ms", "model_time_ms", "ttfb_ms"):
            tot[k] += u[k]
        tot["max_ctx"] = max(tot["max_ctx"], u["max_ctx"])
        tot["net_attempts"] += u["net_attempts"]
    return tot


# Pipeline last stages whose exit code hides earlier stages (mirrors the
# agent's MASKING_LAST_STAGE): a run through one is neither green nor red.
_MASKING_LAST_STAGE = ("tail", "head", "grep", "less", "more", "cat", "sort", "tee")
_HARD_BOUNCE_MARKERS = (
    "No checklist matrix:", "Open rows:",
    "Completed rows with no green probe after the last edit:",
    "Duplicate probes:", "New failing tests vs the pristine baseline:",
)
_SOFT_BOUNCE_MARKERS = (
    "Missing row kinds implied by the spec:", "Rows never seen to fail:",
    "Rows whose kind-specific content is invalid:",
)


def _command_masked(command: str) -> bool:
    """True when the pipeline's last stage hides earlier exit codes
    (mirrors the agent's MASKING_LAST_STAGE; pipefail/PIPESTATUS unmask)."""
    if "pipefail" in command or "PIPESTATUS" in command:
        return False
    stages = re.findall(r"\|\s*&?\s*([A-Za-z0-9_./-]+)", command)
    stage = stages[-1].rsplit("/", 1)[-1] if stages else ""
    return stage in _MASKING_LAST_STAGE


def _session_tool_io(session_jsonl: Path):
    """(calls, results, notes) parsed from one session.jsonl: calls maps
    tool_call_id -> (order, tool, args dict), results are tool_result
    dicts in log order, notes are (order, text). Shared by
    workflow_usage (P4.5) and the P5.5 selector extraction so both read
    session logs the same way. Missing/corrupt lines are skipped."""
    calls, results, notes = {}, [], []
    if not session_jsonl.exists():
        return calls, results, notes
    items = []
    for line in session_jsonl.read_text(encoding="utf-8", errors="replace").splitlines():
        try:
            rec = json.loads(line)
        except json.JSONDecodeError:
            continue
        if not isinstance(rec, dict):
            continue
        payload = rec.get("payload") if isinstance(rec.get("payload"), dict) else {}
        item = payload.get("item") if isinstance(payload.get("item"), dict) else None
        if item is None:
            item = payload if payload.get("kind") else (rec if rec.get("kind") else None)
            if item is None:
                continue
        item = dict(item)
        item.setdefault("kind", payload.get("kind"))
        items.append(item)

    def _args(raw) -> dict:
        if isinstance(raw, dict):
            return raw
        if isinstance(raw, str):
            try:
                parsed = json.loads(raw)
            except json.JSONDecodeError:
                return {}
            return parsed if isinstance(parsed, dict) else {}
        return {}

    for order, item in enumerate(items):
        if item.get("kind") == "assistant_message":
            for call in item.get("tool_calls") or []:
                if isinstance(call, dict):
                    calls[str(call.get("tool_call_id") or "")] = (
                        order, str(call.get("tool") or ""), _args(call.get("arguments")))
        elif item.get("kind") == "tool_result":
            results.append({"order": order, "id": str(item.get("tool_call_id") or ""),
                            "tool": str(item.get("tool") or ""),
                            "text": str(item.get("text") or ""),
                            "is_error": bool(item.get("is_error"))})
        elif item.get("kind") == "note":
            notes.append((order, str(item.get("text") or item.get("text_preview") or "")))
    return calls, results, notes


_SPEC_FIELDS = ("text", "spec_ref", "expected", "probe", "kind", "status",
                "exemption", "reason")


def _spec_patch_rows(calls: dict, results: list) -> list[dict] | None:
    """Replay every successful spec_write call (`rows` then `update`, merged
    by id; an empty string clears a field; `remove` drops ids), mirroring the runtime's
    apply_spec_patch closely enough for metrics and the selector: a row the
    runtime would reject (completed without probe/expected, blocked without
    reason, probe over 1,000 chars or masked) keeps its previous version.
    None when the session never wrote a spec."""
    result_by_id = {r["id"]: r for r in results if r["id"]}
    rows: dict[str, dict] = {}
    seen = False
    for call_id, (_order, tool, args) in sorted(calls.items(), key=lambda kv: kv[1][0]):
        res = result_by_id.get(call_id)
        if tool != "spec_write" or res is None or res["is_error"]:
            continue
        seen = True
        entries = [(e, False) for e in args.get("rows") or []] + \
                  [(e, True) for e in args.get("update") or []]
        for entry, is_update in entries:
            if not isinstance(entry, dict):
                continue
            row_id = str(entry.get("id") or "").strip()
            if not row_id or len(row_id) > 16:
                continue
            if row_id not in rows:
                # `update` only patches existing rows; a new row must carry
                # `expected` and `probe` (runtime apply_spec_patch).
                if is_update or not str(entry.get("expected") or "").strip() \
                        or not str(entry.get("probe") or entry.get("verify") or "").strip():
                    continue
            row = dict(rows.get(row_id) or {"id": row_id, "status": "pending"})
            if "verify" in entry and "probe" not in entry:
                entry = {**entry, "probe": entry["verify"]}
            for field in _SPEC_FIELDS:
                if field not in entry or entry[field] is None:
                    continue
                value = str(entry[field]).strip()
                if value:
                    row[field] = value.lower() if field in ("kind", "status") else value
                elif field not in ("kind", "status"):
                    row.pop(field, None)
            probe = row.get("probe", "")
            status = row.get("status", "pending")
            if (len(probe) > 1000 or (probe and _command_masked(probe))
                    or (status == "completed" and not (probe and row.get("expected")))
                    or (status == "blocked" and not row.get("reason"))):
                continue
            rows[row_id] = row
        for row_id in args.get("remove") or []:
            rows.pop(str(row_id).strip(), None)
    return list(rows.values()) if seen else None


def _registry_entries(calls: dict, results: list) -> list[dict]:
    """The verification rows of a session: the replayed spec_write rows,
    else (sessions before the spec split) the items of the latest
    successful todo_write call."""
    spec = _spec_patch_rows(calls, results)
    if spec is not None:
        return spec
    result_by_id = {r["id"]: r for r in results if r["id"]}
    latest_args = {}
    for call_id, (_order, tool, args) in sorted(calls.items(), key=lambda kv: kv[1][0]):
        res = result_by_id.get(call_id)
        if tool == "todo_write" and res is not None and not res["is_error"] \
                and isinstance(args.get("items"), list):
            latest_args = args
    return [entry for entry in latest_args.get("items") or [] if isinstance(entry, dict)]


def workflow_usage(session_jsonl: Path) -> dict:
    """Autonomous workflow metrics from one session.jsonl (the final attempt).

    Deliberately simpler than the runtime's workflow_state: rows come from
    the replayed spec_write rows (else the latest successful todo_write
    call, for sessions before the spec split); a probe covers
    a completed row when a matching run_command/run_tests/run_probe result
    is green after the last successful edit (any edit, not per-file), and a
    completed row is never-red when no matching run ever failed and it has
    no exemption. Probe matching is a normalised substring check, masked
    pipelines (last stage in _MASKING_LAST_STAGE, no pipefail/PIPESTATUS)
    count as neither, and the budget-final downgrade note is not a bounce.
    Gate bounces are Workflow-gate notes, Review-gate notes and rejected
    submit results, split hard/soft/review by their block text (review
    markers win; unmarked blocks default to hard). phase_at_end is the
    phase of the last Workflow-gate note, else "done" after an accepted
    submit, else "unknown".
    """
    usage = {"rows": 0, "completed_covered": 0, "uncovered_at_end": 0,
             "never_red": 0, "kinds": {}, "gate_bounces": 0,
             "gate_bounces_hard": 0, "gate_bounces_soft": 0,
             "gate_bounces_review": 0, "review_runs": 0, "review_verdicts": {},
             "phase_at_end": "unknown"}
    if not session_jsonl.exists():
        return usage
    calls, results, notes = _session_tool_io(session_jsonl)

    rows = []
    for i, entry in enumerate(_registry_entries(calls, results)):
        status = str(entry.get("status")
                     or ("completed" if entry.get("done") else "pending")).lower()
        kind = str(entry.get("kind") or "").strip().lower()
        rows.append({"id": str(entry.get("id") or f"R{i + 1}"), "status": status,
                     "probe": str(entry.get("probe") or entry.get("verify") or "").strip(),
                     "kind": kind,
                     "exemption": bool(str(entry.get("exemption") or "").strip())})
        if kind:
            usage["kinds"][kind] = usage["kinds"].get(kind, 0) + 1
    usage["rows"] = len(rows)

    edit_tools = {"edit", "write_file", "apply_patch", "lsp_rename"}
    last_edit = max((r["order"] for r in results
                     if r["tool"] in edit_tools and not r["is_error"]), default=-1)

    def _exit(text: str, label: str):
        m = re.search(label + r":\s*(-?\d+)", text)
        return int(m.group(1)) if m else None

    runs = []
    for r in results:
        if r["tool"] not in ("run_command", "run_tests", "run_probe"):
            continue
        call_args = calls.get(r["id"], (0, "", {}))[2]
        if r["tool"] == "run_command":
            command = str(call_args.get("command") or "")
        elif r["tool"] == "run_probe":
            command = str(call_args.get("probe") or "")
        else:
            command = next((ln.strip()[len("command:"):].strip()
                            for ln in r["text"].splitlines()
                            if ln.strip().startswith("command:")), "")
        if not command or _command_masked(command):
            continue
        effective, current = _exit(r["text"], "exit code"), _exit(r["text"], "current exit")
        pristine = _exit(r["text"], "pristine exit")
        runs.append({"order": r["order"], "command": " ".join(command.split()),
                     "green": effective == 0 and (current is None or current == 0),
                     "red": (effective not in (None, 0) or current not in (None, 0)
                             or pristine not in (None, 0))})

    def _matches(run: dict, probe: str) -> bool:
        probe = " ".join(probe.split())
        return bool(probe) and probe in run["command"]

    for row in rows:
        if row["status"] != "completed":
            continue
        if any(run["green"] and run["order"] > last_edit and _matches(run, row["probe"])
               for run in runs):
            usage["completed_covered"] += 1
        else:
            usage["uncovered_at_end"] += 1
        if not row["exemption"] and not any(
                run["red"] and _matches(run, row["probe"]) for run in runs):
            usage["never_red"] += 1

    def _bounce_kind(text: str) -> str:
        if "Review gate:" in text:
            return "review"
        if any(marker in text for marker in _HARD_BOUNCE_MARKERS):
            return "hard"
        if any(marker in text for marker in _SOFT_BOUNCE_MARKERS):
            return "soft"
        return "hard"  # unmarked submit/validation blocks still block finishing

    def _bounce(text: str) -> None:
        usage["gate_bounces"] += 1
        usage[f"gate_bounces_{_bounce_kind(text)}"] += 1

    for _order, text in notes:
        stripped = text.lstrip()
        if stripped.startswith("Workflow gate (autonomous):"):
            _bounce(text)
        elif stripped.startswith("Review gate:"):
            _bounce(text)
    for r in results:
        if r["tool"] == "submit" and "Submit rejected (the turn is not finished)" in r["text"]:
            _bounce(r["text"])
        if r["tool"] == "request_review":
            for m in re.finditer(r"(?m)^\s*REVIEW rev=\d+ verdict=([A-Za-z-]+)", r["text"]):
                usage["review_runs"] += 1
                verdict = m.group(1).lower()
                usage["review_verdicts"][verdict] = usage["review_verdicts"].get(verdict, 0) + 1

    phase = None
    for _order, text in notes:
        m = re.search(r"Workflow gate \(autonomous\): phase ([a-z]+)\.", text)
        if m:
            phase = m.group(1)
    if phase:
        usage["phase_at_end"] = phase
    elif any(r["tool"] == "submit" and not r["is_error"]
             and "Submission accepted" in r["text"] for r in results):
        usage["phase_at_end"] = "done"
    return usage


def classify_eval(eval_out_text: str, reward: dict | None,
                  elapsed_secs: float | None = None) -> tuple[str, str | None]:
    """(eval_status, invalid_reason) for a finished eval phase.

    Invalid when the verifier never actually ran the tests: a verifier
    ERROR, a missing reward.json, or a suspiciously fast (<5 s) eval phase.
    Zero passes with every test "missing from report" is NOT enough on its
    own: a patch that breaks the build (e.g. go-git, "build failed") yields
    the same report and is a genuine failure.
    """
    if "[verifier] ERROR" in eval_out_text:
        return "invalid", "[verifier] ERROR in eval.out"
    if not isinstance(reward, dict) or "reward" not in reward:
        return "invalid", "missing reward.json"
    if elapsed_secs is None:
        em = re.search(r"elapsed_ms=(\d+(?:\.\d+)?)", eval_out_text)
        elapsed_secs = float(em.group(1)) / 1000 if em else None
    try:
        passed = int(reward.get("f2p_passed") or 0) + int(reward.get("p2p_passed") or 0)
    except (TypeError, ValueError):
        passed = 0
    # Fast suites are real (csstree: 16 715 tests pass in 2.6 s); only a fast
    # eval with nothing passing means the tests never ran.
    if passed == 0 and elapsed_secs is not None and elapsed_secs < 5:
        return "invalid", f"eval elapsed {elapsed_secs:.1f}s < 5s with 0 passed (tests did not run)"
    return "valid", None


def _agent_never_ran_reason(agent_result: dict | None, usage: dict | None, patch: str) -> str | None:
    """Eval-invalid reason when the agent never ran (no turn, or zero model
    calls) and produced no patch, else None. Grading an empty patch would
    only waste a full eval VM run on a task the agent never attempted."""
    if patch:
        return None
    agent = agent_result if isinstance(agent_result, dict) else {}
    calls = (usage.get("calls") or 0) if isinstance(usage, dict) else 0
    if agent.get("turn") and calls:
        return None
    if agent.get("harness_panic"):
        return f"agent never ran: harness_panic: {str(agent['harness_panic'])[:300]}"
    if agent.get("error"):
        return f"agent never ran: error: {str(agent['error'])[:300]}"
    if agent.get("aborted_after_setup"):
        return "agent never ran: aborted_after_setup"
    return "agent never ran: no turn" if not agent.get("turn") else "agent never ran: usage.calls == 0"


_SCRATCH_PREFIXES = ("scratch", "probe", "tmp", "repro", "debug_")


def _is_scratch_path(rel: str) -> bool:
    """True for scratch-like repo-relative paths: any component under a
    `.scratch/` dir or starting with scratch/probe/tmp/repro/debug_."""
    parts = [p.lower() for p in rel.replace("\\", "/").split("/") if p not in ("", ".")]
    if ".scratch" in parts:
        return True
    return any(part.startswith(_SCRATCH_PREFIXES) for part in parts)


def _host_patch(ws: Path) -> str:
    """Host fallback patch: `git diff BASE_TAG` over tracked files (committed
    and modified alike) plus untracked files that are neither ignored nor
    scratch-like. Untracked kept files get intent-to-add only, so ignored
    and scratch junk never enters the patch (unlike the old `add -A`)."""
    untracked = git(ws, "ls-files", "--others", "--exclude-standard", "-z").stdout
    keep = [p for p in untracked.split("\0") if p and not _is_scratch_path(p)]
    if keep:
        git(ws, "add", "-N", "--", *keep, check=False)
    return git(ws, "diff", "--binary", BASE_TAG).stdout


def _select_patch(host_patch: str, agent_out: Path, agent_result: dict) -> tuple[str, str, int, int]:
    """(patch, source, guest_bytes, host_bytes): prefer agent-out/guest.patch
    when the harness guest_patch phase exited 0 untruncated and it is non-empty."""
    guest_path = agent_out / "guest.patch"
    guest = guest_path.read_bytes() if guest_path.exists() else b""
    phase = (agent_result.get("phases") or {}).get("guest_patch") or {}
    use_guest = bool(guest) and phase.get("exit") == 0 and not phase.get("truncated")
    patch = guest.decode("utf-8", errors="replace") if use_guest else host_patch
    return patch, ("guest" if use_guest else "host"), len(guest), len(host_patch.encode("utf-8"))


def _preserve_previous_attempt(run_dir: Path) -> int:
    """Rename a previous run's agent-out/agent.stdout.log aside; return this
    run's attempt number (preserved copy takes the next free suffix, this
    run is the following number; 1 when nothing was preserved)."""
    agent_out = run_dir / "agent-out"
    agent_log = run_dir / "agent.stdout.log"
    if not agent_out.exists() and not agent_log.exists():
        suffixes = []
        for p in run_dir.glob("agent-out.attempt*"):
            try:
                suffixes.append(int(p.name.rsplit(".", 1)[-1]))
            except ValueError:
                continue
        return (max(suffixes) + 1) if suffixes else 1
    n = 1
    while (run_dir / f"agent-out.attempt{n}").exists() or (run_dir / f"agent.stdout.attempt{n}.log").exists():
        n += 1
    if agent_out.exists():
        agent_out.rename(run_dir / f"agent-out.attempt{n}")
    if agent_log.exists():
        agent_log.rename(run_dir / f"agent.stdout.attempt{n}.log")
    return n + 1


TASK_ENV_FILE = "/etc/profile.d/deepswe-env.sh"
# The offline reboot after setup loses /tmp/work's node_modules (not synced).
# One tar on the work share instead of a file-by-file cp: tens of thousands
# of small files over virtio-fs ran past the setup timeout (dynamodb,
# drizzle), and nested workspace node_modules dirs were not kept at all.
# .windagent-cache is excluded from sync, import and the patch.
_ARCHIVE_NODE_MODULES = (
    "mkdir -p /work/.windagent-cache && (cd /tmp/work && "
    "find . -name node_modules -type d -prune -print0 | "
    "tar --null -cf /work/.windagent-cache/node_modules.tar -T -) || true\n"
)


def _task_env(task: dict) -> str:
    """The Dockerfile's ENV/ARG exports: the original image carried them into
    every process (DENO_DIR, GOCACHE, VIRTUAL_ENV, PATH additions...)."""
    return "".join(s + "\n" for s in _dockerfile_steps(task) if s.startswith("export "))


def _eval_script(task: dict | None = None) -> str:
    return _GUEST_ENV + (_task_env(task) if task else "") + (
        # Same open-file limit as setup (already in _GUEST_ENV; repeated so
        # the verifier shell raises it even if the header changes), plus
        # the Go cache location setup warmed when the tree is a Go module.
        "ulimit -n 65536 2>/dev/null || true\n"
        "if [ -f /tmp/work/go.mod ] || [ -f /tmp/work/backend/go.mod ]; then export GOCACHE=/var/tmp/gocache; fi\n"
        "mkdir -p /logs/verifier /logs/artifacts /tests\n"
        "cp -a /tmp/work/.bench-tests/. /tests/\n"
        "cp /tmp/work/.bench-artifacts/model.patch /logs/artifacts/model.patch\n"
        "ln -sfn /tmp/work /app\n"
        "bash /tests/test.sh > /tmp/eval-run.log 2>&1 || true\n"
        "echo __REWARD_JSON_BEGIN__\n"
        "cat /logs/verifier/reward.json 2>/dev/null || echo MISSING_REWARD_JSON\n"
        "echo __REWARD_JSON_END__\n"
        "echo __EVAL_DIAG_BEGIN__\n"
        "echo open-files-limit: $(ulimit -n) hard: $(ulimit -Hn)\n"
        "command -v python python3 pytest 2>&1; python3 --version 2>&1\n"
        "getent hosts localhost 2>&1 | head -2; grep '^hosts:' /etc/nsswitch.conf 2>&1\n"
        "python3 -c 'import pytest; print(\"pytest\", pytest.__version__)' 2>&1 | tail -2\n"
        "head -60 /tmp/eval-run.log 2>/dev/null || true\n"
        "echo __EVAL_DIAG_END__\n"
        "echo __EVAL_LOG_TAIL_BEGIN__\n"
        "tail -120 /tmp/eval-run.log 2>/dev/null || true\n"
        "echo __EVAL_LOG_TAIL_END__\n"
    )


# Rust builds and large pnpm monorepos fill a 6 GiB scratch (boa's target
# dir, arktype's node_modules), failing builds and tests with ENOSPC; they
# get a 12 GiB template (a guest resize of a smaller one hits EBUSY).
_BIG_SCRATCH_TASKS = {"arktype-json-schema-refs-dependencies", "boa-hierarchical-evaluation-cancellation"}


def scratch_gib(task: dict) -> int:
    big = task["language"].lower() == "rust" or task["id"] in _BIG_SCRATCH_TASKS
    return 12 if big else 6


def apply_scratch(env: dict, gib: int) -> None:
    env["DEEP_VM_SCRATCH_GIB"] = str(gib)
    env["DEEP_VM_SCRATCH_TEMPLATE"] = str(ensure_template(gib))


def ensure_template(gib: int = 6) -> Path:
    """One-time 12 GiB scratch template built with mkfs.ext4 inside a probe
    guest (the stock 64 MiB smoke template cannot grow: guest resize2fs gets
    EBUSY on the mounted overlay upper). Sessions copy this template, so no
    guest resize is needed."""
    tpl = HOME / f"scratch-template-{gib}g.ext4"
    if tpl.exists() and tpl.stat().st_size >= gib * 1024**3:
        return tpl
    tpl_dir = RUNS / f"_template{gib}"
    tpl_dir.mkdir(parents=True, exist_ok=True)
    script = tpl_dir / "make-template.sh"
    script.write_text(
        "set -e\n"
        "mkdir -p /work/.bench-template\n"
        f"truncate -s {gib}G /work/.bench-template/scratch-template.ext4\n"
        "mkfs.ext4 -q -F /work/.bench-template/scratch-template.ext4\n"
        "ls -lh /work/.bench-template/scratch-template.ext4\n",
        encoding="utf-8", newline="\n")
    ws = HOME / "smoke-ws"
    ws.mkdir(parents=True, exist_ok=True)
    if not (ws / "hello.txt").exists():
        (ws / "hello.txt").write_text("hello\n", encoding="utf-8")
    env = {
        "DEEP_WS": str(ws),
        "DEEP_MODEL": MODEL,
        "DEEP_PROVIDER_BASE": PROVIDER_BASE,
        "DEEP_PROVIDER_AUTH": "bearer",
        "DEEP_REGISTER_MODEL": "1",
        "DEEP_SETUP_FILE": str(script),
        "DEEP_SETUP_TIMEOUT_SECS": "600",
        "DEEP_VM_DATA_ROOT": str(HOME / f"vm-template-probe-{gib}"),
        "DEEP_VM_RUNTIME_ROOT": RUNTIME_ROOT,
        "DEEP_VM_CPUS": "2",
        "DEEP_VM_RAM_MIB": "4096",
        "DEEP_VM_SCRATCH_GIB": "2",
        "DEEP_OUT": str(tpl_dir / "out"),
    }
    log(f"building {gib} GiB scratch template (one-time, mkfs.ext4 in guest)")
    run_harness(env, tpl_dir / "make.stdout.log")
    found = sorted((HOME / f"vm-template-probe-{gib}").glob("sessions/*/work/.bench-template/scratch-template.ext4"))
    if not found:
        raise RuntimeError(f"scratch template not created; see {tpl_dir / 'make.stdout.log'}")
    shutil.copy2(_long(found[0]), tpl)
    rmtree(HOME / f"vm-template-probe-{gib}")
    log(f"scratch template ready: {tpl} ({tpl.stat().st_size} bytes)")
    return tpl


def _pid_alive(pid: int) -> bool:
    """True if a process with this pid is running. Never signals it: on
    Windows os.kill(pid, 0) would terminate the process."""
    if pid <= 0:
        return False
    if os.name != "nt":
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return False
        except PermissionError:
            return True
        return True
    import ctypes
    k32 = ctypes.windll.kernel32
    handle = k32.OpenProcess(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
    if not handle:
        return False
    try:
        code = ctypes.c_ulong()
        if not k32.GetExitCodeProcess(handle, ctypes.byref(code)):
            return False
        return code.value == 259  # STILL_ACTIVE
    finally:
        k32.CloseHandle(handle)


def claim_task(run_dir: Path) -> bool:
    """Claim a task for this process so two queues never run it at once.
    Returns False when another live process holds the claim."""
    run_dir.mkdir(parents=True, exist_ok=True)
    claim = run_dir / ".claim"
    for _ in range(2):
        try:
            fd = os.open(claim, os.O_CREAT | os.O_EXCL | os.O_WRONLY)
        except FileExistsError:
            try:
                owner = int(claim.read_text(encoding="utf-8").strip() or "0")
            except (OSError, ValueError):
                owner = 0
            if owner == os.getpid() or _pid_alive(owner):
                return owner == os.getpid()
            try:
                claim.unlink()  # stale claim of a dead process
            except FileNotFoundError:
                pass
            continue
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            f.write(str(os.getpid()))
        return True
    return False


def release_task(run_dir: Path) -> None:
    claim = run_dir / ".claim"
    try:
        if int(claim.read_text(encoding="utf-8").strip() or "0") == os.getpid():
            claim.unlink()
    except (OSError, ValueError):
        pass


# --- P5.4: candidate generation (K runs/task, variants, temperatures, budget) ---
#
# K candidates (default 2, max 3) run as K harness processes, each with its
# own workspace copy, prompt variant, temperature, out/ws/VM dirs under
# <run>/candidate-<i>/. When the P3.6 setup snapshot is enabled every
# candidate reuses it (DEEP_SETUP_SNAPSHOT_DIR) instead of repeating setup.
# Sequential by default (DEEP_CANDIDATES_PARALLEL=1 for a thread pool).
# Budget: `--budget-min` minutes total per task minus the selection reserve
# (SELECT_RESERVE_SECS, env DEEPSWE_SELECT_TIMEOUT_SECS, default 900 s):
# parallel candidates each get the whole window, sequential candidates split
# it. K=1 never enters this block: _run_task keeps the legacy single-run
# path (agent_timeout, legacy dirs/env) byte for byte. Selection
# staging/ranking is P5.5 (see stage_select_bundle below): the eval
# harness picks the graded patch, falling back to candidate 0.

SELECT_RESERVE_SECS = 900
CANDIDATE_VARIANTS = ("baseline", "localise-first", "adversarial")
CANDIDATE_TEMPERATURES = (0.0, 0.7, 1.0)
_VARIANT_TEXTS = {
    "baseline": "",
    "localise-first": (
        "Before your first edit, write a location table: every file:symbol you will touch, "
        "with the intended behaviour derived from the spec sentence; then write the 5 "
        "hidden-test cases you would write from the spec alone as spec_write rows "
        "(input -> exact expected output). Keep every later edit inside that table; "
        "if you touch a file not in it, add the row and its case first."
    ),
    "adversarial": (
        "After your probes are green, write one hostile case per spec sentence before "
        "finishing: the other whitespace kind, the falsy value combined with an "
        "explicit default, the same value through the other binding namespace, the "
        "unsupported sibling that must keep raising, the same feature through the "
        "other mode or transport. Each hostile case must be red on the pristine "
        "tree and green now, or you have found a bug."
    ),
}
# Mirrors base_env: agent sessions run 2 vCPUs, eval 4.
_AGENT_VM_CPUS = 2
# Disk guard: refuse to start candidates unless the run drive holds every
# remaining candidate's scratch plus this headroom for the shared pool
# (other tasks, eval) (20 GiB). The D: drive is shared with other work.
_DISK_HEADROOM_BYTES = 20 * 1024 ** 3


def _select_reserve_secs() -> int:
    raw = (os.environ.get("DEEPSWE_SELECT_TIMEOUT_SECS") or "").strip()
    try:
        value = int(raw)
    except ValueError:
        return SELECT_RESERVE_SECS
    return value if value > 0 else SELECT_RESERVE_SECS


def _parse_int_env(raw: str | None, default: int) -> int:
    try:
        return int((raw or "").strip())
    except ValueError:
        return default


def candidate_variant(index: int) -> tuple[str, str]:
    """(name, appended prompt text) for candidate `index`, cycling over
    CANDIDATE_VARIANTS (env DEEPSWE_CANDIDATE_VARIANTS overrides the names;
    unknown names append no text). Baseline (index 0) appends nothing, so its
    prompt is byte-identical to the single-run prompt."""
    raw = os.environ.get("DEEPSWE_CANDIDATE_VARIANTS") or ""
    names = [n.strip() for n in raw.split(",") if n.strip()] or list(CANDIDATE_VARIANTS)
    name = names[index % len(names)]
    return name, _VARIANT_TEXTS.get(name, "")


def candidate_temperature(index: int) -> float:
    """Sampling temperature for candidate `index`, cycling over
    CANDIDATE_TEMPERATURES (env DEEPSWE_CANDIDATE_TEMPERATURES overrides,
    comma-separated; values outside 0..=2 are dropped)."""
    raw = os.environ.get("DEEPSWE_CANDIDATE_TEMPERATURES") or ""
    temps = []
    for part in raw.split(","):
        try:
            value = float(part.strip())
        except ValueError:
            continue
        if 0.0 <= value <= 2.0:
            temps.append(value)
    table = temps or list(CANDIDATE_TEMPERATURES)
    return table[index % len(table)]


def budget_split(budget_min: int, k: int, parallel: bool,
                 reserve_secs: int | None = None) -> int:
    """Per-candidate agent seconds for a total budget of `budget_min`
    minutes. K=1 reserves nothing (the caller uses --agent-timeout there);
    K>1 reserves the selection window first: parallel candidates each get
    `budget*60 - reserve`, sequential candidates split it. Vectors (A5 §4):
    90 min, K=2 -> 4500 s parallel, 2250 s sequential."""
    if k < 1:
        raise ValueError(f"candidates must be >= 1, got {k}")
    total = budget_min * 60
    if k == 1:
        return total
    window = total - (SELECT_RESERVE_SECS if reserve_secs is None else reserve_secs)
    if window <= 0:
        raise ValueError(
            f"budget {budget_min} min leaves no candidate window after the "
            f"selection reserve ({reserve_secs if reserve_secs is not None else SELECT_RESERVE_SECS} s)")
    return window if parallel else window // k


def resolve_candidate_plan(candidates: int | None = None,
                           budget_min: int | None = None) -> dict:
    """Effective (K, budget, parallel, per-candidate secs) from CLI/env.
    Defaults: K=$DEEP_CANDIDATES or 2, budget=$DEEP_BUDGET_MIN or 120 min,
    sequential unless DEEP_CANDIDATES_PARALLEL=1. K=3 requires budget >=
    120 min here; the host-capacity side (disk/CPU) is checked separately in
    _ensure_candidate_capacity before any harness run."""
    if candidates is None:
        candidates = _parse_int_env(os.environ.get("DEEP_CANDIDATES"), 2)
    if not 1 <= candidates <= 3:
        raise ValueError(f"--candidates must be 1..3, got {candidates}")
    if budget_min is None:
        budget_min = _parse_int_env(os.environ.get("DEEP_BUDGET_MIN"), 120)
    if budget_min <= 0:
        raise ValueError(f"--budget-min must be positive, got {budget_min}")
    if candidates == 3 and budget_min < 120:
        raise ValueError("--candidates 3 requires --budget-min >= 120")
    parallel = os.environ.get("DEEP_CANDIDATES_PARALLEL") == "1" and candidates > 1
    reserve = _select_reserve_secs()
    return {"k": candidates, "budget_min": budget_min, "parallel": parallel,
            "reserve_secs": reserve,
            "per_candidate_secs": budget_split(budget_min, candidates, parallel, reserve)}


def _free_bytes(path: Path) -> int:
    return shutil.disk_usage(path).free


def _disk_needed_bytes(k: int, scratch_gib_value: int) -> int:
    return k * scratch_gib_value * 1024 ** 3 + _DISK_HEADROOM_BYTES


def _ensure_disk_headroom(run_dir: Path, k: int, scratch_gib_value: int) -> None:
    """Refuse (RuntimeError) when free space on the run drive cannot hold
    `k` more candidates' scratch + the 20 GiB headroom. Checked before the
    first candidate and again before each later one starts."""
    needed = _disk_needed_bytes(k, scratch_gib_value)
    free = _free_bytes(run_dir)
    if free < needed:
        raise RuntimeError(
            f"disk guard: refusing candidate(s): {free / 1024 ** 3:.1f} GiB free on "
            f"{run_dir} < {needed / 1024 ** 3:.1f} GiB needed "
            f"({k} x {scratch_gib_value} GiB scratch + {_DISK_HEADROOM_BYTES // 1024 ** 3} GiB headroom)")


def _check_cpu_capacity(k: int) -> bool:
    """Warn (A5 guard) when K agent VMs would oversubscribe host CPUs;
    returns whether capacity suffices (hard requirement only for K=3)."""
    cpus = os.cpu_count() or 1
    ok = k * _AGENT_VM_CPUS <= cpus
    if not ok:
        log(f"CPU guard: {k} candidates x {_AGENT_VM_CPUS} vCPUs > {cpus} host CPUs "
            "(candidates will contend; K=3 requires enough CPUs)")
    return ok


def _ensure_candidate_capacity(plan: dict, run_dir: Path, scratch_gib_value: int) -> None:
    _ensure_disk_headroom(run_dir, plan["k"], scratch_gib_value)
    if plan["k"] == 3 and not _check_cpu_capacity(plan["k"]):
        raise RuntimeError(
            "K=3 refused: host-capacity check failed "
            f"({plan['k']} x {_AGENT_VM_CPUS} vCPUs > {os.cpu_count() or 1} host CPUs)")


def _candidate_dirs(run_dir: Path, index: int) -> dict[str, Path]:
    """All per-candidate paths (A5 §3.4.1/§4): distinct out/ws/VM dirs plus
    prompt, harness log and collected patch under <run>/candidate-<i>/."""
    base = run_dir / f"candidate-{index}"
    return {"dir": base, "ws": base / "agent-ws", "out": base / "agent-out",
            "vm": base / "vm-agent", "prompt": base / "prompt.txt",
            "log": base / "agent.stdout.log", "patch": base / "model.patch"}


def _candidate_env(task_id: str, dirs: dict[str, Path], setup_timeout: int,
                   agent_secs: int, eval_timeout: int, snapshot_dir: Path | None,
                   setup_path: Path, temperature: float, scratch_gib_value: int,
                   company: bool = False) -> dict:
    """Harness env for one candidate: base_env with this candidate's dirs and
    agent window (DEEP_TIMEOUT_SECS + WINDAGENT_TURN_DEADLINE_SECS follow
    from `agent_secs`), the shared setup snapshot when enabled, and
    WINDAGENT_TEMPERATURE appended to DEEP_HOST_ENV for the host to read at
    session/new."""
    env = base_env(task_id, "agent", dirs["ws"], dirs["out"], dirs["vm"],
                   setup_timeout, agent_secs, eval_timeout, company=company)
    apply_scratch(env, scratch_gib_value)
    if snapshot_dir is not None:
        env["DEEP_SETUP_SNAPSHOT_DIR"] = str(snapshot_dir)
    env["DEEP_SETUP_FILE"] = str(setup_path)
    env["DEEP_PROMPT_FILE"] = str(dirs["prompt"])
    env["DEEP_IMPORT"] = "1"
    env["DEEP_HOST_ENV"] += f";WINDAGENT_TEMPERATURE={temperature:g}"
    return env


# --- P5.5: bench selector bundle staging (host side) --- #
#
# The registry is NOT a model-written registry.tsv: rows are extracted
# host-side from each candidate's session log (replayed spec_write rows,
# else the latest successful todo_write), and probe scratch scripts are reconstructed from
# successful write_file/full-content edits in that same log. Bundle caps
# (documented here, enforced in stage_select_bundle): at most 64 probe
# files, 256 KiB per file, 2 MiB total per candidate; a probe file over
# a cap is dropped and every row referencing it becomes unstageable.
SELECT_BUNDLE_MAX_FILES = 64
SELECT_BUNDLE_MAX_FILE_BYTES = 256 * 1024
SELECT_BUNDLE_MAX_TOTAL_BYTES = 2 * 1024 * 1024


def _analyze_selection_enabled(flag: bool = False) -> bool:
    """`--analyze-selection` (or DEEPSWE_ANALYZE_SELECTION=1): grade every
    candidate with the hidden verifier AFTER selection and record the
    rewards under selection["analysis"] only — never used for ranking."""
    return bool(flag) or os.environ.get("DEEPSWE_ANALYZE_SELECTION") == "1"


def session_registry_rows(session_jsonl: Path) -> list[dict]:
    """Registry rows for the selector (id, kind, probe, expected, status):
    the replayed spec_write rows, else the items of the latest SUCCESSFUL
    todo_write call (same parsing as workflow_usage; `probe` falls back to
    its `verify` alias)."""
    calls, results, _notes = _session_tool_io(session_jsonl)
    rows = []
    for i, entry in enumerate(_registry_entries(calls, results)):
        status = str(entry.get("status")
                     or ("completed" if entry.get("done") else "pending")).lower()
        rows.append({
            "id": str(entry.get("id") or f"R{i + 1}"),
            "kind": str(entry.get("kind") or "").strip().lower(),
            "probe": str(entry.get("probe") or entry.get("verify") or "").strip(),
            "expected": str(entry.get("expected") or "").strip(),
            "status": status,
        })
    return rows


def _is_scratch_guest_path(normalized: str) -> bool:
    return (normalized.startswith("/tmp/") or normalized.startswith("/var/tmp/")) \
        and not normalized.startswith("/tmp/work/")


def session_probe_files(session_jsonl: Path) -> dict[str, str]:
    """Reconstruct scratch files a probe may reference: final content of
    every successful write_file to /tmp/... or /var/tmp/... (never
    /tmp/work, which is the repo), applied in call order. A successful
    `edit` is applied only when its old_string matches the reconstructed
    content exactly (once, or replace_all); an edit that cannot be
    applied exactly taints the path until a later write_file re-establishes
    it. Files created any other way (shell heredoc, apply_patch) are
    absent here, so probes using them are unstageable — never guessed."""
    import posixpath

    calls, results, _notes = _session_tool_io(session_jsonl)
    result_by_id = {r["id"]: r for r in results if r["id"]}
    files: dict[str, str] = {}
    for call_id, (_order, tool, args) in sorted(calls.items(), key=lambda kv: kv[1][0]):
        res = result_by_id.get(call_id)
        if res is None or res["is_error"] or tool not in ("write_file", "edit"):
            continue
        raw_path = posixpath.normpath(str(args.get("path") or "").strip().replace("\\", "/"))
        if not _is_scratch_guest_path(raw_path):
            continue
        if tool == "write_file":
            if isinstance(args.get("content"), str):
                files[raw_path] = args["content"]
            continue
        old = args.get("old_string")
        new = args.get("new_string")
        current = files.get(raw_path)
        if current is None or not isinstance(old, str) or not isinstance(new, str) \
                or old not in current:
            files.pop(raw_path, None)  # tainted: cannot reconstruct exactly
        elif args.get("replace_all"):
            files[raw_path] = current.replace(old, new)
        elif current.count(old) == 1:
            files[raw_path] = current.replace(old, new, 1)
        else:
            files.pop(raw_path, None)
    return files


def session_review_marker(session_jsonl: Path) -> dict | None:
    """Latest `REVIEW rev=<n> verdict=<v> ...` marker from request_review
    results (P5.2 grammar), with the open Critical count from its F
    lines; None when the candidate was never reviewed."""
    _calls, results, _notes = _session_tool_io(session_jsonl)
    best = None
    for r in results:
        if r["tool"] != "request_review":
            continue
        for m in re.finditer(r"(?m)^\s*REVIEW rev=(\d+) verdict=([A-Za-z-]+)([^\n]*)", r["text"]):
            tail = m.group(3) or ""
            findings = re.search(r"\bfindings=(\d+)", tail)
            open_critical = 0
            for fm in re.finditer(r"(?im)^\s*F\S+\s+[^\n]*\bseverity=critical\b", r["text"]):
                open_critical += 1
            best = {"rev": int(m.group(1)), "verdict": m.group(2).lower(),
                    "findings": int(findings.group(1)) if findings else 0,
                    "open_critical": open_critical}
    return best


def _probe_referenced_scratch(probe: str) -> list[str]:
    """Absolute /tmp/... or /var/tmp/... paths a probe command references
    (in order, deduped, trailing punctuation stripped), excluding
    /tmp/work (the repo itself, present from the patch/pristine)."""
    import posixpath

    out: list[str] = []
    for m in re.finditer(r"/(?:var/tmp|tmp)/[^\s'\"`;<>)|\]]+", probe or ""):
        path = posixpath.normpath(m.group(0).rstrip(".,;:}"))
        if _is_scratch_guest_path(path) and path not in out:
            out.append(path)
    return out


def _patch_diffstat(patch_text: str) -> dict:
    files = added = removed = 0
    for line in patch_text.splitlines():
        if line.startswith("diff --git "):
            files += 1
        elif line.startswith("+") and not line.startswith("+++"):
            added += 1
        elif line.startswith("-") and not line.startswith("---"):
            removed += 1
    return {"files": files, "added": added, "removed": removed,
            "bytes": len(patch_text.encode("utf-8"))}


def stage_select_bundle(run_dir: Path, records: list[dict]) -> list[Path]:
    """Stage one selector bundle per candidate at <run>/select/c<i>/:
    model.patch, registry.json (extracted rows + review marker +
    diffstat; a row whose scratch script cannot be reconstructed is
    marked unstageable and skipped by the selector), and reconstructed
    probe files mirrored at their guest absolute path minus the leading
    slash (tmp/..., var/tmp/...). Caps: SELECT_BUNDLE_MAX_* above."""
    bundle_root = run_dir / "select"
    dirs: list[Path] = []
    for i, rec in enumerate(records):
        bundle = bundle_root / f"c{i}"
        if bundle.exists():
            rmtree(bundle)
        bundle.mkdir(parents=True)
        patch_path = Path(rec.get("patch_path") or Path(rec["dir"]) / "model.patch")
        patch_bytes = patch_path.read_bytes() if patch_path.exists() else b""
        (bundle / "model.patch").write_bytes(patch_bytes)
        out_dir = Path(rec.get("out") or Path(rec["dir"]) / "agent-out")
        session = out_dir / "session.jsonl"
        reconstructed = session_probe_files(session)
        staged: dict[str, str] = {}
        total = 0
        for path in sorted(reconstructed):
            data = reconstructed[path].encode("utf-8")
            if len(data) > SELECT_BUNDLE_MAX_FILE_BYTES \
                    or total + len(data) > SELECT_BUNDLE_MAX_TOTAL_BYTES \
                    or len(staged) >= SELECT_BUNDLE_MAX_FILES:
                continue
            staged[path] = reconstructed[path]
            total += len(data)
        rows = []
        for row in session_registry_rows(session):
            missing = [p for p in _probe_referenced_scratch(row["probe"]) if p not in staged]
            rows.append({**row,
                         "masked": _command_masked(row["probe"]) if row["probe"] else False,
                         "unstageable": bool(missing),
                         "unstageable_reason": f"missing-probe-file:{missing[0]}" if missing else None})
        for path, content in staged.items():
            dest = bundle / path.lstrip("/")
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_text(content, encoding="utf-8", newline="\n")
        meta = {
            "candidate": i,
            "variant": rec.get("variant"),
            "temperature": rec.get("temperature"),
            "rows": rows,
            "review": session_review_marker(session),
            "diffstat": _patch_diffstat(patch_bytes.decode("utf-8", errors="replace")),
            "patch_sha256": hashlib.sha256(patch_bytes).hexdigest(),
            "probe_files": sorted(staged),
            "bundle_caps": {
                "max_files": SELECT_BUNDLE_MAX_FILES,
                "max_file_bytes": SELECT_BUNDLE_MAX_FILE_BYTES,
                "max_total_bytes": SELECT_BUNDLE_MAX_TOTAL_BYTES,
            },
        }
        (bundle / "registry.json").write_text(
            json.dumps(meta, indent=1, ensure_ascii=False), encoding="utf-8", newline="\n")
        dirs.append(bundle)
    return dirs


def selection_env(run_dir: Path, records: list[dict], bundle_dirs: list[Path] | None = None,
                  analyze_selection: bool = False) -> dict:
    """P5.5: env handed to the eval harness once candidates exist.
    DEEP_SELECT_DIRS names the staged select/cN bundle dirs (patch +
    registry.json + probe-file mirrors); DEEP_SELECT_TIMEOUT_SECS is
    the reserved selection window. DEEP_ANALYZE_SELECTION is set only
    for --analyze-selection runs (the harness never sees rewards)."""
    if bundle_dirs is None:
        bundle_dirs = [run_dir / "select" / f"c{i}" for i in range(len(records))]
    env = {
        "DEEP_SELECT_DIRS": os.pathsep.join(str(d) for d in bundle_dirs),
        "DEEP_SELECT_TIMEOUT_SECS": str(_select_reserve_secs()),
    }
    if _analyze_selection_enabled(analyze_selection):
        env["DEEP_ANALYZE_SELECTION"] = "1"
    return env


def read_selection(eval_out: Path, records: list[dict],
                   bundle_dirs: list[Path] | None = None) -> dict:
    """result_rec["selection"] from the eval harness's selection.json.
    Missing/corrupt/rejecting selection files fall back to candidate 0
    (fallback=True, reason recorded) — the pending P5.4 record shape
    (chosen/candidate_patches/candidate_dirs/select_reserve_secs) is
    kept and extended, never replaced."""
    if bundle_dirs is None:
        bundle_dirs = [Path(r["dir"]).parent / "select" / f"c{i}"
                       for i, r in enumerate(records)]
    selection = {
        "status": "fallback", "chosen": 0, "fallback": True, "reason": None,
        "candidate_patches": [r["patch_path"] for r in records],
        "candidate_dirs": [r["dir"] for r in records],
        "bundle_dirs": [str(d) for d in bundle_dirs],
        "select_reserve_secs": _select_reserve_secs(),
        "candidates": [], "budget": None,
    }
    path = eval_out / "selection.json"
    if not path.exists():
        selection["reason"] = "no-selection-json"
        return selection
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        selection["reason"] = "bad-selection-json"
        return selection
    if not isinstance(data, dict):
        selection["reason"] = "bad-selection-json"
        return selection
    chosen = data.get("chosen")
    selection["budget"] = data.get("budget")
    selection["candidates"] = data.get("candidates") or []
    selection["tie"] = bool(data.get("tie", False))
    if isinstance(chosen, int) and not isinstance(chosen, bool) and 0 <= chosen < len(records):
        selection["chosen"] = chosen
        selection["fallback"] = bool(data.get("fallback", False))
        selection["reason"] = data.get("reason")
        selection["status"] = "fallback" if selection["fallback"] else "done"
    else:
        selection["reason"] = data.get("reason") or "no-candidate-applies"
    return selection


def _reward_from_eval_out(eval_out_path: Path):
    """Hidden reward dict from one eval.out (analysis runs only)."""
    if not eval_out_path.exists():
        return None
    text = eval_out_path.read_text(encoding="utf-8", errors="replace")
    m = re.search(r"__REWARD_JSON_BEGIN__\s*(.*?)\s*__REWARD_JSON_END__", text, re.S)
    if not m:
        return None
    try:
        reward = json.loads(m.group(1))
    except json.JSONDecodeError:
        return {"raw": m.group(1)[:500]}
    return reward if isinstance(reward, dict) else None


def run_task(task_id: str, agent_timeout: int, setup_timeout: int, eval_timeout: int,
             skip_eval: bool, keep_vm: bool, eval_only: bool = False,
             candidates: int | None = None, budget_min: int | None = None,
             analyze_selection: bool = False, company: bool = False) -> dict:
    """Claimed wrapper around _run_task: a task held by another live queue
    process is skipped (resolved None, claimed_by set) instead of rerun.
    `candidates`/`budget_min` (P5.4) default from DEEP_CANDIDATES/$DEEP_BUDGET_MIN
    or 2/120 inside _run_task; the queue passes neither and gets the defaults."""
    run_dir = RUNS / task_id
    # HOME/skip-tasks.txt (one id per line) keeps a second queue from rerunning
    # tasks another queue already finished; eval-only runs are not affected.
    skip_file = HOME / "skip-tasks.txt"
    if not eval_only and skip_file.exists():
        skip = {s.strip() for s in skip_file.read_text(encoding="utf-8").splitlines()}
        if task_id in skip:
            log(f"skip {task_id}: listed in skip-tasks.txt")
            return {"task_id": task_id, "resolved": None, "skipped": True}
    if not claim_task(run_dir):
        log(f"skip {task_id}: claimed by another queue process")
        return {"task_id": task_id, "resolved": None, "claimed_by_other": True}
    try:
        return _run_task(task_id, agent_timeout, setup_timeout, eval_timeout,
                         skip_eval, keep_vm, eval_only, candidates, budget_min,
                         analyze_selection, company)
    finally:
        release_task(run_dir)


def _run_task(task_id: str, agent_timeout: int, setup_timeout: int, eval_timeout: int,
              skip_eval: bool, keep_vm: bool, eval_only: bool = False,
              candidates: int | None = None, budget_min: int | None = None,
              analyze_selection: bool = False, company: bool = False) -> dict:
    # HOME/PAUSE holds new tasks (a running queue reloads this driver per
    # task) while tasks already running finish; delete it to resume.
    while (HOME / "PAUSE").exists():
        time.sleep(30)
    task = load_task(task_id)
    ensure_template()
    run_dir = RUNS / task_id
    run_dir.mkdir(parents=True, exist_ok=True)
    if eval_only and (run_dir / "result.json").exists():
        result_rec: dict = json.loads((run_dir / "result.json").read_text(encoding="utf-8"))
    else:
        result_rec = {"task_id": task_id, "language": task["language"], "repo": task["slug"],
                      "base_commit": task["base_commit"], "model": MODEL}
    log(f"=== {task_id} ({task['language']}) {task['slug']}@{task['base_commit'][:8]} ===")

    # --- prepare agent workspace ---
    agent_ws = prepare_snapshot(task, run_dir / "agent-ws")
    setup_path = run_dir / "setup.sh"
    setup_path.write_text(setup_script_v2(task), encoding="utf-8", newline="\n")
    prompt_path = run_dir / "prompt.txt"
    prompt_path.write_text(agent_prompt(task), encoding="utf-8", newline="\n")

    # --- P5.4: resolve the candidate plan before paying for the prepare
    # phase; eval-only reuses the previous run, so it never re-plans. K=1
    # keeps today's single-run behaviour (agent_timeout, no reserve/guards).
    plan = None
    if not eval_only:
        plan = resolve_candidate_plan(candidates, budget_min)
        if plan["k"] > 1:
            _ensure_candidate_capacity(plan, run_dir, scratch_gib(task))
            log(f"candidates={plan['k']} budget_min={plan['budget_min']} "
                f"parallel={plan['parallel']} per_candidate={plan['per_candidate_secs']}s "
                f"select_reserve={plan['reserve_secs']}s")

    # --- prepare phase (P3.6): setup once into a snapshot reused by the
    # agent and eval phases; absent entirely unless snapshot mode is on ---
    snapshot_dir = _setup_snapshot_dir(run_dir)
    if snapshot_dir is not None and eval_only and not (snapshot_dir / "meta.json").is_file():
        snapshot_dir = None
    if snapshot_dir is not None and not eval_only:
        if (snapshot_dir / "meta.json").is_file():
            result_rec["setup_snapshot"] = {"dir": str(snapshot_dir), "prepared": True,
                                            "preexisting": True}
            log(f"setup snapshot present: {snapshot_dir} "
                "(harness verifies its hash before reuse)")
        else:
            env_prep = base_env(task_id, "prepare", agent_ws, run_dir / "setup-prepare-out",
                                run_dir / "vm-prepare", setup_timeout, agent_timeout, eval_timeout,
                                company=company)
            apply_scratch(env_prep, scratch_gib(task))
            env_prep["DEEP_SETUP_FILE"] = str(setup_path)
            env_prep["DEEP_SAVE_SETUP_SNAPSHOT"] = str(snapshot_dir)
            env_prep["DEEP_SNAPSHOT_ONLY"] = "1"
            env_prep.pop("DEEP_SETUP_SNAPSHOT_DIR", None)
            prep_result = run_harness(env_prep, run_dir / "setup-prepare.stdout.log")
            saved = (snapshot_dir / "meta.json").is_file()
            save_phase = None
            if isinstance(prep_result, dict):
                save_phase = (prep_result.get("phases") or {}).get("setup_snapshot_save")
            result_rec["setup_snapshot"] = {"dir": str(snapshot_dir), "prepared": saved,
                                            "save_phase": save_phase}
            if saved:
                log(f"setup snapshot saved: {snapshot_dir}")
            else:
                log("setup snapshot prepare did not save (see setup-prepare.stdout.log); "
                    "agent/eval fall back to running setup")
                snapshot_dir = None
            if not keep_vm:
                rmtree(run_dir / "vm-prepare")

    # --- agent phase ---
    candidate_records: list[dict] = []
    candidate_patches: list[str] = []
    if plan is not None and plan["k"] > 1:
        # P5.4 candidate loop: K independent harness runs (thread pool only
        # when DEEP_CANDIDATES_PARALLEL=1). Each candidate boots from the
        # P3.6 setup snapshot via DEEP_SETUP_SNAPSHOT_DIR when enabled.
        # Top-level result fields mirror candidate 0 until the P5.5 selector
        # replaces that fallback choice.
        def _run_candidate(index: int) -> tuple[dict, Path, dict, dict, str]:
            dirs = _candidate_dirs(run_dir, index)
            _ensure_disk_headroom(run_dir, plan["k"] - index, scratch_gib(task))
            attempt = _preserve_previous_attempt(dirs["dir"])
            cand_ws = prepare_snapshot(task, dirs["ws"])
            name, variant_text = candidate_variant(index)
            dirs["prompt"].parent.mkdir(parents=True, exist_ok=True)
            dirs["prompt"].write_text(
                agent_prompt(task) + (f"\n\n{variant_text}" if variant_text else ""),
                encoding="utf-8", newline="\n")
            temperature = candidate_temperature(index)
            env = _candidate_env(task_id, dirs, setup_timeout, plan["per_candidate_secs"],
                                 eval_timeout, snapshot_dir, setup_path, temperature,
                                 scratch_gib(task), company=company)
            log(f"candidate {index}: variant={name} temperature={temperature:g} "
                f"timeout={plan['per_candidate_secs']}s out={dirs['out']}")
            result_i = run_harness(env, dirs["log"])
            res = result_i if isinstance(result_i, dict) else {}
            usage_i = token_usage(dirs["out"] / "session.jsonl")
            patch_i, source_i, guest_i, host_i = _select_patch(
                _host_patch(cand_ws), dirs["out"], res)
            dirs["patch"].write_text(patch_i, encoding="utf-8", newline="\n")
            if not keep_vm:
                rmtree(dirs["vm"])
            record = {
                "index": index, "variant": name, "temperature": temperature,
                "timeout_secs": plan["per_candidate_secs"], "attempt": attempt,
                "dir": str(dirs["dir"]), "ws": str(dirs["ws"]), "out": str(dirs["out"]),
                "vm_dir": str(dirs["vm"]), "prompt": str(dirs["prompt"]),
                "patch_path": str(dirs["patch"]),
                "patch_bytes": len(patch_i.encode("utf-8")),
                "patch_bytes_guest": guest_i, "patch_bytes_host": host_i,
                "patch_source": source_i, "turn": res.get("turn"),
                "agent_elapsed_secs": res.get("agent_elapsed_secs"),
                "active_secs": res.get("active_secs"),
                "provider_wait_secs": res.get("provider_wait_secs"),
                "usage": usage_i,
            }
            return record, cand_ws, res, usage_i, patch_i

        if plan["parallel"]:
            with ThreadPoolExecutor(max_workers=plan["k"]) as pool:
                done = list(pool.map(_run_candidate, range(plan["k"])))
        else:
            done = [_run_candidate(i) for i in range(plan["k"])]
        candidate_records = [d[0] for d in done]
        candidate_patches = [d[4] for d in done]
        agent_ws = done[0][1]
        agent_out = _candidate_dirs(run_dir, 0)["out"]
        agent_result = done[0][2]
        usage = done[0][3]
        patch = candidate_patches[0]
        result_rec["agent"] = agent_result
        result_rec["attempt"] = candidate_records[0]["attempt"]
        result_rec["candidates"] = candidate_records
        result_rec["budget"] = {
            "budget_min": plan["budget_min"], "k": plan["k"],
            "parallel": plan["parallel"],
            "per_candidate_secs": plan["per_candidate_secs"],
            "select_reserve_secs": plan["reserve_secs"]}
        # P5.5 hook: bundle staging + the eval-VM selector replace this
        # pending record below; chosen=0 is the fallback until then.
        result_rec["selection"] = {
            "status": "pending", "chosen": 0, "fallback": True,
            "candidate_patches": [r["patch_path"] for r in candidate_records],
            "candidate_dirs": [r["dir"] for r in candidate_records],
            "select_reserve_secs": plan["reserve_secs"]}
    else:
        # Legacy single run (K=1 / eval-only): unchanged dirs, env and names.
        if not eval_only:
            result_rec["attempt"] = _preserve_previous_attempt(run_dir)
        agent_out = run_dir / "agent-out"
        env = base_env(task_id, "agent", agent_ws, agent_out, run_dir / "vm-agent",
                       setup_timeout, agent_timeout, eval_timeout, company=company)
        apply_scratch(env, scratch_gib(task))
        if snapshot_dir is not None:
            env["DEEP_SETUP_SNAPSHOT_DIR"] = str(snapshot_dir)
        env["DEEP_SETUP_FILE"] = str(setup_path)
        env["DEEP_PROMPT_FILE"] = str(prompt_path)
        env["DEEP_IMPORT"] = "1"
        if eval_only:
            agent_result = result_rec.get("agent", {})
            usage = result_rec.get("usage") or token_usage(agent_out / "session.jsonl")
            log(f"eval-only: reusing agent patch from previous run (turn={agent_result.get('turn')})")
        else:
            agent_result = run_harness(env, run_dir / "agent.stdout.log")
            result_rec["agent"] = agent_result
            usage = token_usage(agent_out / "session.jsonl")
    result_rec["usage"] = usage
    result_rec["usage_all_attempts"] = all_attempts_usage(run_dir)
    result_rec["workflow"] = workflow_usage(agent_out / "session.jsonl")
    if company_mode_enabled(company):
        metrics = company_metrics(
            agent_out, agent_result if isinstance(agent_result, dict) else None)
        if metrics is not None:
            result_rec["company"] = metrics
    if isinstance(agent_result, dict):
        for k in ("active_secs", "provider_wait_secs", "wall_secs", "timeout_reason"):
            if k in agent_result:
                result_rec[k] = agent_result[k]
    log(f"agent done: turn={agent_result.get('turn', {}).get('state') if isinstance(agent_result.get('turn'), dict) else agent_result.get('turn')} "
        f"elapsed={agent_result.get('agent_elapsed_secs')} tokens_in={usage['input']} calls={usage['calls']}")

    # --- collect patch: guest.patch preferred, host git diff as fallback ---
    if eval_only:
        patch = (run_dir / "model.patch").read_text(encoding="utf-8")
        result_rec.setdefault("patch_source", "host")
        result_rec.setdefault("patch_bytes_guest", 0)
        result_rec.setdefault("patch_bytes_host", len(patch.encode("utf-8")))
    elif candidate_records:
        # Patch already collected per candidate above; candidate 0 fronts the
        # legacy fields until P5.5 selection picks the graded patch.
        rec0 = candidate_records[0]
        result_rec["patch_source"] = rec0["patch_source"]
        result_rec["patch_bytes_guest"] = rec0["patch_bytes_guest"]
        result_rec["patch_bytes_host"] = rec0["patch_bytes_host"]
    else:
        host_patch = _host_patch(agent_ws)
        patch, source, guest_bytes, host_bytes = _select_patch(
            host_patch, agent_out, agent_result if isinstance(agent_result, dict) else {})
        result_rec["patch_source"] = source
        result_rec["patch_bytes_guest"] = guest_bytes
        result_rec["patch_bytes_host"] = host_bytes
    patch_path = run_dir / "model.patch"
    patch_path.write_text(patch, encoding="utf-8", newline="\n")
    result_rec["patch_bytes"] = len(patch.encode("utf-8"))
    log(f"patch bytes={result_rec['patch_bytes']} source={result_rec.get('patch_source')}")

    if not keep_vm:
        rmtree(run_dir / "vm-agent")

    never_ran = None if eval_only else _agent_never_ran_reason(
        agent_result if isinstance(agent_result, dict) else {}, usage, patch)
    if skip_eval:
        result_rec["resolved"] = None
        result_rec["eval_skipped"] = True
        result_rec["eval_status"] = "skipped"
        result_rec.pop("eval_invalid_reason", None)
    elif never_ran is not None:
        result_rec["eval_status"] = "invalid"
        result_rec["eval_invalid_reason"] = never_ran
        result_rec["resolved"] = None
        log(f"skipping eval: {never_ran}")
    else:
        # --- verifier phase: fresh VM + fresh snapshot + tests ---
        eval_ws = prepare_snapshot(task, run_dir / "eval-ws")
        artifacts = eval_ws / ".bench-artifacts"
        artifacts.mkdir(exist_ok=True)
        (artifacts / "model.patch").write_text(patch, encoding="utf-8", newline="\n")
        shutil.copytree(_long(task["dir"] / "tests"), _long(eval_ws / ".bench-tests"), dirs_exist_ok=True)
        eval_script = _eval_script(task)
        eval_path = run_dir / "eval.sh"
        eval_path.write_text(eval_script, encoding="utf-8", newline="\n")
        eval_out = run_dir / "eval-out"
        env2 = base_env(task_id, "eval", eval_ws, eval_out, run_dir / "vm-eval",
                        setup_timeout, agent_timeout, eval_timeout, company=company)
        apply_scratch(env2, scratch_gib(task))
        if snapshot_dir is not None:
            env2["DEEP_SETUP_SNAPSHOT_DIR"] = str(snapshot_dir)
        env2["DEEP_SETUP_FILE"] = str(setup_path)
        env2["DEEP_EVAL_FILE"] = str(eval_path)
        bundle_dirs: list[Path] = []
        if candidate_records:
            # P5.5: stage select bundles (patch + extracted registry +
            # reconstructed probe files), mirror them into the eval
            # workspace at .bench-select/cN (guest /tmp/work/.bench-select),
            # and hand the bundle dirs + reserve to the eval harness.
            bundle_dirs = stage_select_bundle(run_dir, candidate_records)
            for bundle_index, bundle_dir in enumerate(bundle_dirs):
                shutil.copytree(_long(bundle_dir),
                                _long(eval_ws / ".bench-select" / f"c{bundle_index}"),
                                dirs_exist_ok=True)
            exclude_file = eval_ws / ".git" / "info" / "exclude"
            if exclude_file.is_file():
                excludes = exclude_file.read_text(encoding="utf-8", errors="replace")
                if "/.bench-select/" not in excludes:
                    with open(exclude_file, "a", encoding="utf-8", newline="\n") as f:
                        f.write("/.bench-select/\n")
            env2.update(selection_env(run_dir, candidate_records, bundle_dirs,
                                      analyze_selection))
        # A previous attempt's eval.out must never be graded as this one's.
        (eval_out / "eval.out").unlink(missing_ok=True)
        (eval_out / "selection.json").unlink(missing_ok=True)
        eval_result = run_harness(env2, run_dir / "eval.stdout.log")
        result_rec["eval_harness"] = eval_result
        reward = None
        text = ""
        eval_out_path = eval_out / "eval.out"
        if eval_out_path.exists():
            text = eval_out_path.read_text(encoding="utf-8", errors="replace")
            m = re.search(r"__REWARD_JSON_BEGIN__\s*(.*?)\s*__REWARD_JSON_END__", text, re.S)
            if m:
                try:
                    reward = json.loads(m.group(1))
                except json.JSONDecodeError:
                    reward = {"raw": m.group(1)[:500]}
        result_rec["reward"] = reward
        eval_phase = ((eval_result.get("phases") or {}).get("eval") or {}) if isinstance(eval_result, dict) else {}
        elapsed = eval_phase.get("elapsed_secs")
        eval_status, eval_reason = classify_eval(
            text, reward, elapsed if isinstance(elapsed, (int, float)) else None)
        panic = eval_result.get("harness_panic") if isinstance(eval_result, dict) else None
        if panic:
            eval_status, eval_reason = "invalid", f"eval harness panic: {str(panic)[:300]}"
        result_rec["eval_status"] = eval_status
        if eval_status == "invalid":
            result_rec["eval_invalid_reason"] = eval_reason
            result_rec["resolved"] = None
        else:
            result_rec.pop("eval_invalid_reason", None)
            result_rec["resolved"] = bool(isinstance(reward, dict) and reward.get("reward") == 1)
        log(f"eval reward={reward} status={eval_status} reason={eval_reason}")
        if candidate_records:
            # P5.5: read the selector's verdict. The harness already
            # overwrote the guest artifact patch with the chosen one
            # (that is what was just graded); align the host records.
            selection = read_selection(eval_out, candidate_records, bundle_dirs)
            result_rec["selection"] = selection
            chosen = selection["chosen"]
            if chosen != 0:
                patch = candidate_patches[chosen]
                patch_path.write_text(patch, encoding="utf-8", newline="\n")
                (artifacts / "model.patch").write_text(patch, encoding="utf-8", newline="\n")
                picked = candidate_records[chosen]
                result_rec["patch_source"] = picked["patch_source"]
                result_rec["patch_bytes_guest"] = picked["patch_bytes_guest"]
                result_rec["patch_bytes_host"] = picked["patch_bytes_host"]
                result_rec["patch_bytes"] = len(patch.encode("utf-8"))
            log(f"selection chosen={chosen} fallback={selection['fallback']} "
                f"reason={selection.get('reason')}")
            if _analyze_selection_enabled(analyze_selection):
                # Analysis only: grade every other candidate with the
                # hidden verifier (selection env stripped so the selector
                # never re-runs) and record rewards under analysis —
                # this never feeds back into the ranking above.
                rewards = {chosen: reward.get("reward") if isinstance(reward, dict) else None}
                env_plain = {k: v for k, v in env2.items()
                             if not k.startswith("DEEP_SELECT") and k != "DEEP_ANALYZE_SELECTION"}
                for cand_index, cand_patch in enumerate(candidate_patches):
                    if cand_index == chosen:
                        continue
                    (artifacts / "model.patch").write_text(
                        cand_patch, encoding="utf-8", newline="\n")
                    eval_out_path.unlink(missing_ok=True)
                    run_harness(env_plain, run_dir / f"eval-analysis-c{cand_index}.stdout.log")
                    analysis_reward = _reward_from_eval_out(eval_out_path)
                    rewards[cand_index] = (analysis_reward.get("reward")
                                           if isinstance(analysis_reward, dict) else None)
                (artifacts / "model.patch").write_text(patch, encoding="utf-8", newline="\n")
                oracle_best = None
                for cand_index in range(len(candidate_patches)):
                    value = rewards.get(cand_index)
                    if value is not None and (oracle_best is None
                                              or value > rewards[oracle_best]):
                        oracle_best = cand_index
                analysis = {
                    "hidden_reward": {str(i): rewards.get(i)
                                      for i in range(len(candidate_patches))},
                    "oracle_best": oracle_best,
                }
                selection["analysis"] = analysis
                result_rec["selection"] = selection
                sel_path = eval_out / "selection.json"
                if sel_path.exists():
                    try:
                        sel_data = json.loads(sel_path.read_text(encoding="utf-8"))
                        if isinstance(sel_data, dict):
                            sel_data["analysis"] = analysis
                            sel_path.write_text(json.dumps(sel_data, indent=1,
                                                           ensure_ascii=False),
                                                encoding="utf-8", newline="\n")
                    except (OSError, json.JSONDecodeError):
                        pass
        if not keep_vm:
            rmtree(run_dir / "vm-eval")

    _cleanup_setup_snapshot(run_dir, result_rec, keep_vm)
    (run_dir / "result.json").write_text(json.dumps(result_rec, indent=1, ensure_ascii=False), encoding="utf-8")
    if not eval_only:
        RUNS.mkdir(parents=True, exist_ok=True)
        with open(RESULTS, "a", encoding="utf-8") as f:
            f.write(json.dumps({k: result_rec.get(k) for k in
                                ("task_id", "language", "repo", "resolved", "reward", "patch_bytes", "usage",
                                 "attempt", "eval_status")},
                               ensure_ascii=False) + "\n")
    return result_rec


def already_done(task_id: str) -> bool:
    rp = RUNS / task_id / "result.json"
    return rp.exists()


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("tasks", nargs="*", help="task ids (default: --first N alphabetical)")
    ap.add_argument("--first", type=int, default=0, help="run the first N tasks alphabetically")
    ap.add_argument("--agent-timeout", type=int, default=7200,
                    help="single-run agent timeout in seconds (used when --candidates 1)")
    ap.add_argument("--candidates", type=int, default=None,
                    help="agent candidates per task, 1..3 (default: $DEEP_CANDIDATES or 2; "
                         "3 requires --budget-min >= 120 and host capacity)")
    ap.add_argument("--budget-min", type=int, default=None,
                    help="total per-task budget in minutes for K>1 "
                         "(default: $DEEP_BUDGET_MIN or 120; selection reserve excluded)")
    ap.add_argument("--setup-timeout", type=int, default=1800)
    ap.add_argument("--eval-timeout", type=int, default=1800)
    ap.add_argument("--skip-eval", action="store_true")
    ap.add_argument("--eval-only", action="store_true", help="reuse model.patch from a previous agent run; only re-grade")
    ap.add_argument("--analyze-selection", action="store_true",
                    help="after selection, grade every candidate with the hidden verifier "
                         "and record rewards under selection.analysis (never used for ranking)")
    ap.add_argument("--company", action="store_true",
                    help="company tier bench mode (off by default; sets DEEP_COMPANY=1 "
                         "for the harness)")
    ap.add_argument("--keep-vm", action="store_true", help="keep VM data dirs for forensics")
    ap.add_argument("--force", action="store_true", help="rerun tasks with existing result.json")
    args = ap.parse_args()

    if args.first:
        ids = sorted(p.name for p in TASKS_ROOT.iterdir() if p.is_dir())[: args.first]
    else:
        ids = args.tasks
    if not ids:
        ap.error("give task ids or --first N")
    try:
        resolve_candidate_plan(args.candidates, args.budget_min)
    except ValueError as e:
        ap.error(str(e))
    for tid in ids:
        if already_done(tid) and not args.force:
            log(f"skip {tid}: result.json exists (use --force to rerun)")
            continue
        try:
            rec = run_task(tid, args.agent_timeout, args.setup_timeout, args.eval_timeout,
                           args.skip_eval, args.keep_vm, eval_only=args.eval_only,
                           candidates=args.candidates, budget_min=args.budget_min,
                           analyze_selection=args.analyze_selection,
                           company=args.company)
            log(f"RESULT {tid}: resolved={rec.get('resolved')} reward={(rec.get('reward') or {}).get('reward') if isinstance(rec.get('reward'), dict) else rec.get('reward')}")
        except Exception as e:
            log(f"ERROR {tid}: {e}")
            RUNS.mkdir(parents=True, exist_ok=True)
            with open(RESULTS, "a", encoding="utf-8") as f:
                f.write(json.dumps({"task_id": tid, "error": str(e)}, ensure_ascii=False) + "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
