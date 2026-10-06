#!/usr/bin/env python3
"""Measure a model REPAIRING a broken file, through the real WindAgent runtime.

WHAT THIS IS
------------
`runtime_runner.py` measures the runtime on a question whose answer is text: it
reads the assistant prose out of `.wind/state/wind.db` and grades it against the
fixture's `expected` identifiers. This runner measures the same real runtime on a
question whose answer is a FILE. The fixture ships a broken `solution.py`; the
model must repair it with the runtime's own file tools; the answer is the bytes
that are on disk when the turn ends.

That difference is the whole reason this file exists rather than a flag on the
other one:

  * there is no `answer` key to grade, because prose is not the deliverable;
  * `coding_repair.grade()` reads the ACTUAL artifact the runtime left behind,
    host-side, on this machine;
  * a turn that ended Failed still has an artifact, so `empty_budget_failure`'s
    text-absence arm does not apply here -- what decides a budget failure is
    whether PHYSICAL model attempts were recorded (see `physical_attempts`).

WHAT IS REUSED, AND WHY THAT IS THE POINT
-----------------------------------------
Every mechanical step is `runtime_runner.py`'s: `find_repo_root`, `wind_exe`,
`binary_record`, `make_workspace`, `provision`, `run_wind`, `parse_stdout`,
`read_report`, `classify`, `turn_diagnostics`, `request_metrics`,
`provider_measured_a_model`, `not_a_solve`, `emit`, `cleanup`, and
`NON_MEASUREMENT_EXIT`. This file adds no second notion of what a report is, no
second timeout, no second "is this a measurement" policy and no second verdict
schema. A second copy of `classify` would be a second opinion that drifts, and a
second copy of the refusal rules is exactly how "0 that is empty" starts
reading as "0 that is real".

`runtime_runner.provision` is called with a FAKE task whose `source_crates` is
empty, so it provisions `config/` (plus the live provider config and the
benchmark policy when the operator selected them) and copies NO repository
source. A repair fixture is one Python file; handing the runtime a checkout of
the repository would only give the model a place to look for the answer, and
`hard_deny_outside_workspace` already denies it the real one.

Note the fake task still carries `"crate"`. `provision` writes
`task.get("source_crates", [task["crate"]])`, and Python evaluates that default
argument EAGERLY -- a dict without `crate` raises `KeyError` before `.get` is
ever called, in a comprehension whose body never runs. That is why the key is
present even though no crate is ever looked up.

SourceQA IS NOT TOUCHED, IN EITHER DIRECTION
--------------------------------------------
`runtime_runner.provision` appends `read_only = true` and rewrites `agents.toml`
when `WIND_BENCH_SOURCE_QA=1` is set in the environment. `run_bench.py:2525`
sets exactly that variable whenever `--behavioral-oracle` is used, in the HOST
process, and the host environment is inherited by every child. Inherited here it
would hide every mutation tool from the repair agent -- the agent could read the
seed and could not write a single byte, so every task would FAIL with a full
looking report and an empty workspace diff. SourceQA's read-only mode is correct
for a read-only oracle; it is simply the wrong mode for a file repair.

So the variable is popped around `provision()` and restored after, and
`WIND_BENCH_CODING_TASKS_DIR` is popped around `run_wind()`. Nothing in
`source_qa.py` is edited and no sourceQA fixture is read from here.

THE ORACLE ROOT IS HOST-ONLY
----------------------------
`WIND_BENCH_CODING_TASKS_DIR` names the absolute root the operator's harness
exported. The HOST process needs it: `coding_repair.load_contract` supplies the
prompt and `coding_repair.grade` holds the answer key. The CHILD must not
inherit it. `wind` is spawned with the inherited environment, so a live model
whose shell echoed its environment could learn the path to the directory holding
the reference solution, and `fs.read` is exactly the capability it was given.
The variable is therefore removed for the duration of the spawn and restored in
a `finally` -- restored, not consumed, because the run after this one is a paid
one.

The workspace itself cannot reach it either: `config/` plus whatever single
seed `coding_repair.provision` copied is all that is provisioned, and
`hard_deny_outside_workspace` refuses any path outside the workspace root.

WHAT IS GRADED, AND WHEN
------------------------
The artifact on disk, after the turn. Not the model's prose, not its summary of
what it did, and not a tool-call argument: `coding_repair.grade(task_dir,
workspace)` reads the file the runtime left behind. `artifact_record()` also
diffs the workspace against the surface captured immediately after provisioning,
so "the model wrote nothing" is a measurement rather than a guess -- a workspace
still byte-identical to the seed is reported as such in the verdict's reason, and
no reader has to infer it from a hash.

KNOWN LIMIT, stated rather than hidden: the destination of the seed is whatever
`coding_repair.provision` chose, so the instruction is built from the discovered
path (`repair_target`) instead of a hard-coded one. If a fixture ever provisions
two Python files, this file names the first and says so in a log line rather than
guessing which one the grader means.

FAILURE IS NOT A ZERO
---------------------
Every condition this runner cannot prove leaves an artifact is exit 3 with ZERO
bytes on stdout: no binary, no tasks root, a domain that escapes the root or
resolves through a symlink, a fixture with no prompt, a provision failure, a
cancelled/approval-pending/timed-out/malformed turn, a turn whose outcome was a
terminal provider failure, a Failed turn with no physical attempts on record, and
a host grader that raises. `run_bench.py` books a non-zero exit as ERROR, drops
the task from the denominator and then refuses to emit any score at all -- which
is the correct outcome: a broken measurement yields no number.

A Failed turn WITH physical attempts is the opposite case and is graded, as a
FAIL. That is not leniency: the runtime gave up on the LOOP, the model was
nevertheless in front of a provider, and the artifact on disk is the honest
record of what it managed to do. Demoting it to a non-measurement would throw
away the only population that says something about a model.

WHAT `is_model_measurement` MEANS HERE
--------------------------------------
It is NOT copied from the provider config. It requires BOTH a config `wind`
actually opened that names a real provider (`provider_measured_a_model`) AND at
least one turn-scoped PHYSICAL attempt recorded in `model_request_attempts`
(`request_metrics`, which excludes the scripted provider by construction). A live
config with zero attempts is a run that never reached the provider; a scripted
replay with plenty of rows is a run no model answered. Neither may be quoted as
a model number.

THE VERDICT, AND WHOSE FIELD IS WHOSE
-------------------------------------
Emitted keys: `passed`, `reason`, `score_kind`, `artifact` (paths, sha256, byte
counts and the before/after diff), `artifact_changed`, `oracle.version`,
`oracle.checks`, `turn_outcome`, `turn_failed_reason`, `is_model_measurement`,
`provider_note`, `model_note`, `metrics`, `diagnostics`, `binaries`.

There is deliberately NO `answer` key. `runtime_runner` grades the model's prose;
this runner grades a file, so carrying prose would invite a reader to score it,
and the task statement is that no answer grading happens here.

`oracle.checks` is the one field this file does not author and cannot police:
it is whatever `coding_repair.grade` returns, passed through unchanged so the
oracle stays the only judge. The ownership boundary is therefore a CONTRACT --
checks carry verdicts (names and outcomes), never the reference text -- and it is
tested from outside rather than asserted here: `check_coding_runtime.py` plants a
marker in the fixture's oracle file and fails if it reaches stdout, stderr or the
provisioned workspace. A leak through any other spelling would be that guard's
finding to make, not this file's assumption to hide.

Stdlib only, like the harness. `tomllib` needs CPython >= 3.11.

USAGE
-----
The harness pipes a JSON payload on stdin and reads ONE JSON object from this
child's entire stdout. Anything else on stdout turns every task into an ERROR.

    python evaluation/bench/runner/check_coding_runtime.py   # the guard

Env switches honoured, all optional and all inherited from runtime_runner:
`WIND_BENCH_CODING_TASKS_DIR` (REQUIRED here), `WIND_BENCH_SCENARIO`,
`WIND_BENCH_PROVIDER_CONFIG`, `WIND_BENCH_POLICY_CONFIG`.
"""

from __future__ import annotations

import contextlib
import hashlib
import json
import os
import re
import sys
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
for _candidate in (HERE, HERE.parent):
    if str(_candidate) not in sys.path:
        sys.path.insert(0, str(_candidate))

# Imported, never re-implemented. See "WHAT IS REUSED" above.
import runtime_runner as rr  # noqa: E402

try:
    import coding_repair  # noqa: E402
except ImportError as _exc:  # pragma: no cover - the guard reports this
    coding_repair = None
    _CODING_REPAIR_IMPORT_ERROR = f"{type(_exc).__name__}: {_exc}"
else:
    _CODING_REPAIR_IMPORT_ERROR = None

# The absolute root the operator's harness exported into the HOST process. The
# host needs it; the child must not see it (see "THE ORACLE ROOT IS HOST-ONLY").
CODING_TASKS_ENV = "WIND_BENCH_CODING_TASKS_DIR"
CODING_ARTIFACTS_ENV = "WIND_BENCH_CODING_ARTIFACTS_DIR"

# Not `local_deterministic_pass_rate` and not `runtime_path_pass_rate`: the first
# means no model was involved, the second means a text answer was graded against
# a fixture's identifiers. This one says what was actually measured -- repair
# tasks, graded on the artifact on disk.
SCORE_KIND = "coding_repair_pass_rate"

# One exit code for every non-measurement, and it is runtime_runner's constant
# rather than a second literal that could drift from it.
NON_MEASUREMENT_EXIT = rr.NON_MEASUREMENT_EXIT

# Carried so `provision()`'s eager default (`[task["crate"]]`) resolves. The name
# is never looked up: `source_crates` is empty, so no crate is copied.
FAKE_CRATE = "wind-evaluation"

# Directories the artifact snapshot must not walk into: the runtime's own config
# (copied from the repository, so its hashes say nothing about the model), its
# state store and logs (growing, and full of the model's own tool arguments),
# and build/pycache scratch.
EXCLUDED_ROOTS = frozenset({"config", ".wind", ".git", "target", "__pycache__", ".venv"})

# The runtime's own vocabulary for "the provider died under us". Same set
# classify() uses for its BLOCKED_EXTERNAL arm, named here so this file's policy
# can be unit-tested without going through a report.
TERMINAL_EXTERNAL_KINDS = frozenset({"RATE_LIMIT", "SERVICE_UNAVAILABLE", "TIMEOUT", "TRANSPORT"})

# The runtime's budget reasons, verbatim in shape. `runtime_runner.
# empty_budget_failure` matches the same pattern against `read_answer`'s status;
# this runner has no answer text, so the counter check is done here instead.
BUDGET_REASON = (
    r"(tool|model) call budget (?:exhausted without progress|ceiling reached) "
    r"at (\d+)/(\d+) \((?:ceiling|soft limit) (\d+)\)"
)

# The whole legal shape of a task name, in one place. See safe_domain().
DOMAIN_PATTERN = re.compile(r"\A[A-Za-z0-9][A-Za-z0-9._-]*\Z")

def repair_instruction(target: str, domain: str = "") -> str:
    """The repair instruction, naming the path the seed actually landed on.

    A function rather than a constant because the destination is not this file's
    to know: `coding_repair.provision` owns where the seed is copied, and an
    instruction that names a path the workspace does not contain sends the model
    looking for a file that was never provisioned -- which then reads as "the
    agent cannot repair" rather than as a wrong path in a prompt.

    The task name is passed through because the model is entitled to know WHICH
    task it is on: it is a domain identifier the harness already put in the
    payload, not an answer. Nothing from the contract's grading half reaches
    here.

    Read-then-write-then-read-back, deliberately in that order. The first read is
    what gives the runtime's mutation gate (`tools.toml`: `mutation_gate = "auto"`)
    evidence about the file being changed, and the last read is the only way the
    model can know its write landed rather than assume it did.
    """
    which = f" You are working on the coding task named {domain}." if domain else ""
    return (
        f"You repair one broken Python file in this workspace: {target}.{which} "
        "Read it first with the read file tool. Then write the corrected file back "
        "to that same path with the write/edit/patch tool -- do not describe the "
        "repair instead of making it, and do not create a differently named file. "
        "Make the smallest change that fixes the described defect, keep the public "
        "names and the behaviour the rest of the file relies on, and leave no TODO "
        "or placeholder where the fix belongs. Read the file back after writing to "
        "confirm the change landed. You have the read and write file tools only: "
        "there is no shell, no process and no network tool, so do not ask for one. "
        "When the file is repaired, stop calling tools and reply with one short "
        "sentence naming the file you changed."
    )


def log(message: str) -> None:
    """Every diagnostic goes to stderr. stdout carries the verdict and nothing else."""
    print(f"[coding_runtime_runner] {message}", file=sys.stderr, flush=True)


# --------------------------------------------------------------------------
# locating the oracle root, without letting a domain escape it
# --------------------------------------------------------------------------


def tasks_root() -> Path:
    """The absolute tasks root, or a refusal.

    Blank-as-unset, like runtime_runner's two switches: a shell that expanded an
    unset variable is far more likely than an intent to name "the file with no
    name", and treating it as unset fails loudly here rather than quietly
    measuring a default root the operator never chose.

    Absolute is REQUIRED rather than resolved. This process is spawned without a
    `cwd=` by the harness, so a relative path would resolve against whatever
    directory the operator happened to be in, and a benchmark that silently
    graded the wrong fixtures is not a benchmark that can be fixed afterwards.
    """
    raw = (os.environ.get(CODING_TASKS_ENV) or "").strip()
    if not raw:
        raise ValueError(
            f"{CODING_TASKS_ENV} is unset. This runner grades against a host-side oracle "
            f"that only the harness exports; there is no default root and none is guessed."
        )
    root = Path(raw)
    if not root.is_absolute():
        raise ValueError(f"{CODING_TASKS_ENV}={raw!r} is not absolute; refusing to resolve it")
    if not root.is_dir():
        raise FileNotFoundError(f"{CODING_TASKS_ENV} names {root}, which is not a directory")
    return root


def safe_domain(domain: object) -> str:
    """One path segment, or a refusal. No separators, no traversal, no drive.

    `domain` arrives from the harness payload and is the ONLY thing that decides
    which directory the answer key is read from. Concatenating it unchecked is
    the difference between a benchmark and a file-disclosure bug: `../..`,
    `..\\..`, an absolute `C:\\...` and a symlinked task directory all resolve to
    a task this run was never admitted for.

    The allowlist is deliberately narrower than any legal fixture name: lowercase
    and uppercase letters, digits, dot, dash and underscore. A name needing
    anything else is a fixture this runner refuses rather than a name it tries to
    sanitise -- sanitising is how "we cleaned it up" becomes "we accepted it".
    """
    if not isinstance(domain, str):
        raise ValueError(f"domain must be a string, got {type(domain).__name__}")
    name = domain.strip()
    if not name:
        raise ValueError("domain is empty")
    if name in {".", ".."}:
        raise ValueError(f"domain {name!r} is not a task name")
    if any(character in name for character in ("/", "\\", "\x00", ":", "*", "?", '"', "<", ">", "|")):
        raise ValueError(
            f"domain {name!r} contains a path separator or a reserved character; a task name is "
            f"one directory name, never a path"
        )
    # ASCII alphanumerics, dot, dash and underscore, starting with an alphanumeric.
    # `str.isalnum()` is NOT the test: it is true for 'đ' and 'é' too, so a
    # non-ASCII name would pass a hand-written allowlist that reads as ASCII.
    # The leading-character rule is what rules out "." and ".." and any name a
    # shell would read as an option.
    if not DOMAIN_PATTERN.match(name):
        raise ValueError(
            f"domain {name!r} is not a plain task name (ASCII letters, digits, dot, dash, "
            f"underscore, starting with a letter or digit)"
        )
    return name


def resolve_task_dir(root: Path, domain: object) -> Path:
    """The one directory this run may read the answer key from.

    Three refusals, all of them real defects rather than style:

      * the name is not a single safe segment (`safe_domain`);
      * the task directory is itself a symlink or a junction, so a task could be
        swapped for a directory somewhere else entirely between admission and
        grading;
      * the resolved directory is not a DIRECT child of the resolved root, which
        is what catches a symlinked parent component and a root that resolves
        somewhere unexpected.

    Resolved comparisons, never string comparisons: on Windows a junction and
    `..\\` both survive a prefix check on the textual path.
    """
    name = safe_domain(domain)
    root_real = root.resolve()
    candidate = root / name
    if candidate.is_symlink():
        raise ValueError(f"{candidate} is a symlink; a task directory must be a real directory")
    if not candidate.is_dir():
        raise FileNotFoundError(f"no coding task directory at {candidate}")
    resolved = candidate.resolve()
    if resolved.parent != root_real:
        raise ValueError(
            f"{candidate} resolves to {resolved}, which is not a direct child of the tasks root "
            f"{root_real}; refusing to read a fixture from outside the declared root"
        )
    return resolved


def load_contract(task_dir: Path) -> dict:
    """The fixture's contract. HOST-SIDE ONLY.

    `coding_repair` owns this function and owns the file layout; this file does
    not read a single byte of the task directory itself, so there is no second
    parser to disagree with the oracle module and no path by which the answer key
    could reach the child. A raise here is a non-measurement, never a score.
    """
    if coding_repair is None:
        raise ImportError(
            f"coding_repair could not be imported ({_CODING_REPAIR_IMPORT_ERROR}); this runner "
            f"grades with it and has no implementation of its own to fall back on"
        )
    contract = coding_repair.load_contract(task_dir)
    if not isinstance(contract, dict):
        raise ValueError(f"load_contract({task_dir.name}) returned {type(contract).__name__}, not a contract object")
    return contract


def prompt_of(contract: dict, payload: dict) -> str:
    """The prompt handed to the runtime: the fixture's own, never an invention.

    The contract wins over the harness payload because the oracle module is what
    the fixture declares; the payload is the same fixture read by a different
    process, and it exists here only so a contract that carries no prompt at all
    still produces the operator's task text instead of a refusal. Which one was
    used is logged, because the two disagreeing is a fixture bug worth seeing.
    """
    for key in ("prompt", "instruction", "task", "title"):
        value = contract.get(key)
        if isinstance(value, str) and value.strip():
            return value.strip()
    for key in ("prompt", "task"):
        value = payload.get(key)
        if isinstance(value, str) and value.strip():
            log(f"the contract carries no prompt; using the harness payload's {key!r} instead")
            return value.strip()
    raise ValueError("the fixture declares no prompt: there is no task to hand the runtime")


# --------------------------------------------------------------------------
# environment hygiene
# --------------------------------------------------------------------------


@contextlib.contextmanager
def _env_without(names: tuple[str, ...]):
    """Remove `names` for the duration, then restore exactly what was there.

    Restored rather than consumed, in both directions: the operator's shell is
    not this runner's to modify, and the next task in the suite -- or the paid
    run that follows -- reads the same variables.
    """
    saved = {name: os.environ.get(name) for name in names}
    for name in names:
        os.environ.pop(name, None)
    try:
        yield {name: value for name, value in saved.items() if value is not None}
    finally:
        for name, value in saved.items():
            if value is None:
                os.environ.pop(name, None)
            else:
                os.environ[name] = value


def source_qa_hidden():
    """No sourceQA extras in a workspace that has to be writable."""
    return _env_without(("WIND_BENCH_SOURCE_QA",))


def oracle_env_hidden():
    """No oracle root in the environment of the process being measured.

    Around `run_wind` and nowhere else: the host still needs the root for
    `load_contract` and for `grade`, and only the child inherits an environment.
    """
    return _env_without((CODING_TASKS_ENV, CODING_ARTIFACTS_ENV, "WIND_BENCH_SOURCE_QA"))


# --------------------------------------------------------------------------
# provisioning
# --------------------------------------------------------------------------


def write_repair_agent(workspace: Path, target: str, domain: str = "") -> str:
    """Give the measured agent file tools and nothing else.

    A workspace-local `config/agents.toml`, replacing the copy
    `runtime_runner.provision` just made. The repository's own `config/agents.toml`
    is never opened for writing: this is a measurement workspace that is deleted
    after the task, and a benchmark that loosened a shipped agent profile to make
    its own numbers look better would be editing the product under test.

    Two capability names only: `fs.read` and `fs.write`. The shipped `coder`
    profile also holds `process.exec` and `git.read`, and a repair of one file
    needs neither -- a repair scored with a shell available is scored partly on
    whether the model reached for it, which is a different benchmark. The
    instruction cannot grant authority; it says what to do, and the capability
    list is what the runtime enforces.
    """
    instruction = repair_instruction(target, domain)
    agents = workspace / "config" / "agents.toml"
    if not agents.parent.is_dir():
        raise FileNotFoundError(f"{agents.parent} does not exist; provision() must run first")
    # `json.dumps` for the TOML string, not an f-string with a bare quote pair:
    # JSON escaping is a subset of TOML basic-string escaping, so a double quote
    # added to the instruction later produces a valid file instead of a
    # `deny_unknown_fields`-style load failure at run time.
    agents.write_text(
        "# Coding-repair agent for one throwaway measurement workspace.\n"
        "# Written by coding_runtime_runner.py; the repository's own config/agents.toml\n"
        "# is not touched. The instruction states the task; `capabilities` is what the\n"
        "# runtime actually enforces.\n"
        'default = "coder"\n\n'
        "[coder]\n"
        f"instruction = {json.dumps(instruction)}\n"
        'capabilities = ["fs.read", "fs.write"]\n',
        encoding="utf-8",
    )
    # Parsed back rather than trusted. A profile that failed to load would leave
    # the shipped `coder` -- process.exec and all -- in force, and the run would
    # be measured under an agent nobody named.
    with agents.open("rb") as handle:
        parsed = tomllib.load(handle)
    profile = parsed.get("coder") or {}
    if parsed.get("default") != "coder" or profile.get("capabilities") != ["fs.read", "fs.write"]:
        raise ValueError(f"{agents} does not declare the coder profile with fs.read/fs.write only")
    if str(profile.get("instruction") or "") != instruction:
        raise ValueError(f"{agents} lost the repair instruction on the way through TOML")
    return instruction


def repair_target(workspace: Path) -> str:
    """The fixture file the model has to repair, as a workspace-relative path.

    Discovered from the provisioned surface rather than hard-coded, because
    `coding_repair.provision` owns the layout. The instruction has to name a file
    that exists; a wrong path would make a competent model look incompetent, and
    the resulting FAIL would be recorded against the model rather than against
    the prompt.

    A `.py` file wins over anything else, and more than one candidate is named in
    the log rather than being resolved by guesswork: a fixture with two Python
    files is a fixture whose grader knows which one matters, and this file does
    not.
    """
    surface = artifact_surface(workspace)
    if not surface:
        raise FileNotFoundError("the provisioned workspace holds no fixture file to repair")
    python = sorted(path for path in surface if path.endswith(".py"))
    if len(python) == 1:
        return python[0]
    if not python:
        raise FileNotFoundError(
            f"the provisioned workspace holds no .py file to repair: {sorted(surface)}"
        )
    log(f"WARNING: {len(python)} .py file(s) in the workspace; naming {python[0]} -- "
        f"{python} -- and trusting the grader to be about that one")
    return python[0]


def provision_workspace(workspace: Path, repo: Path) -> int:
    """The base runtime config, and nothing else. Returns repository files copied.

    `runtime_runner.provision` must run before the repair agent is written,
    because it overwrites `config/agents.toml` with the repository's own copy. The
    reverse order would be silently undone and the run would be measured against
    the shipped `coder` profile -- which can shell out, and whose instruction does
    not mention this task.

    `index={}` is passed rather than `crate_dirs(repo)` on purpose: no crate is
    copied, so the only thing the index could do is spawn `git ls-files` for a
    lookup that is never made. The `copied == 0` assertion below turns any future
    provision change that DID copy sources into a non-measurement instead of a
    quietly better-informed agent.
    """
    task = {"crate": FAKE_CRATE, "source_crates": []}
    with source_qa_hidden():
        copied = rr.provision(
            workspace,
            repo,
            task,
            rr.scenario(),
            {},
            rr.live_provider_config(),
            rr.benchmark_policy_config(),
        )
    if copied:
        raise ValueError(
            f"provision() copied {copied} repository source file(s) into a repair workspace; a "
            f"repair fixture is one seed file and the model must not be handed the repository "
            f"it was copied out of"
        )
    return copied


def provision_seed(task_dir: Path, workspace: Path) -> int:
    """Copy the seed, via the oracle module, which decides what a seed is."""
    if coding_repair is None:
        raise ImportError(f"coding_repair could not be imported ({_CODING_REPAIR_IMPORT_ERROR})")
    copied = coding_repair.provision(task_dir, workspace)
    if type(copied) is not int or copied < 0:
        raise ValueError(f"coding_repair.provision returned {copied!r}; expected a file count")
    return copied


# --------------------------------------------------------------------------
# the artifact, which is what is actually graded
# --------------------------------------------------------------------------


def _sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for block in iter(lambda: handle.read(131072), b""):
            digest.update(block)
    return digest.hexdigest()


def artifact_surface(workspace: Path) -> dict[str, str]:
    """Every fixture file in the workspace, as `relative posix path -> sha256`.

    `os.walk(followlinks=False)` and an explicit skip of symlinked entries, on
    purpose. `Path.rglob` follows directory symlinks on CPython < 3.13, so a
    cyclic link planted in a workspace would make this function walk forever --
    inside the 600s harness timeout, holding the whole run. A symlinked file is
    skipped too: a hash of a link target is a hash of something the runtime would
    not have written, and it could name a path outside the workspace.
    """
    surface: dict[str, str] = {}
    for directory, subdirs, files in os.walk(workspace, followlinks=False):
        here = Path(directory)
        relative_dir = here.relative_to(workspace).as_posix()
        if relative_dir.split("/", 1)[0] in EXCLUDED_ROOTS:
            subdirs[:] = []
            continue
        subdirs[:] = sorted(
            name
            for name in subdirs
            if not (here / name).is_symlink()
            and name not in EXCLUDED_ROOTS
            and not name.startswith(".wind")
        )
        for name in sorted(files):
            if name.startswith(".wind") or name in EXCLUDED_ROOTS:
                continue
            path = here / name
            if path.is_symlink() or not path.is_file():
                continue
            key = f"{relative_dir}/{name}" if relative_dir != "." else name
            try:
                surface[key] = _sha256(path)
            except OSError:
                # A file the runtime still holds is not a hashable artifact; it
                # is recorded as absent rather than as a hash of partial bytes.
                surface[key] = "UNREADABLE"
    return surface


def artifact_record(workspace: Path, before: dict[str, str]) -> dict:
    """What the agent left behind, and whether it changed anything at all.

    `before` is the surface captured immediately after provisioning, so `changed`
    is a diff against the seed rather than an inspection of the final state. That
    distinction is the whole point: a workspace whose `solution.py` still hashes
    to the seed's hash is a run in which the model wrote nothing, and calling
    that a repair would grade the fixture instead of the model.

    Hashes, not contents. The reference solution is on the host and never in the
    workspace, so there is nothing here to leak -- but a hash is also what makes
    the verdict diffable against another run, which a body of text is not.
    """
    after = artifact_surface(workspace)
    added = sorted(set(after) - set(before))
    removed = sorted(set(before) - set(after))
    modified = sorted(path for path in set(before) & set(after) if before[path] != after[path])
    changed = sorted(set(added) | set(removed) | set(modified))
    files = []
    for path in sorted(after):
        size: int | None
        try:
            size = (workspace / path).stat().st_size
        except OSError:
            size = None
        files.append({"path": path, "sha256": after[path], "bytes": size})
    primary = None
    if len(changed) == 1 and changed[0] in after:
        entry = next(item for item in files if item["path"] == changed[0])
        primary = dict(entry)
    return {
        "changed": changed,
        "added": added,
        "modified": modified,
        "removed": removed,
        "file_count": len(files),
        "files": files,
        "primary": primary,
        "hash_algorithm": "sha256",
    }


# --------------------------------------------------------------------------
# measurement policy, factored out so it can be tested without a provider
# --------------------------------------------------------------------------


def physical_attempts(metrics: dict) -> bool:
    """Did a real provider answer this turn at least once?

    `request_metrics` already excludes the scripted provider by `provider_id` /
    `model_id`, so a scripted replay cannot manufacture this number, and a live
    config that never reached the provider cannot either. Missing telemetry is
    unknown, never zero: `None` (an unreadable state store) is False here, and the
    caller treats False as "no verdict", not as "a miss".
    """
    count = metrics.get("actual_model_request_count")
    return type(count) is int and count > 0


def model_measured_a_model(provider_flag: bool, provider_note: str, metrics: dict) -> tuple[bool, str]:
    """`is_model_measurement`: a real provider AND real attempts. Both.

    The provider question is asked first because it is the one with the better
    diagnosis. Under the shipped `scripted` config the attempt count is zero BY
    CONSTRUCTION, so "no attempts" would be true of every offline run and would
    name a symptom instead of the cause.
    """
    if provider_flag is not True:
        return False, f"the provider config `wind` opened names no real model -- {provider_note}"
    count = metrics.get("actual_model_request_count")
    if type(count) is not int or count <= 0:
        return False, (
            f"NO_PHYSICAL_ATTEMPTS: the config names a real provider but this turn recorded "
            f"actual_model_request_count={count!r} ({metrics.get('usage_source')}); a run that "
            f"never reached the provider is not a measurement about one"
        )
    return True, (
        f"{count} turn-scoped physical attempt(s) against {provider_note}"
    )


def terminal_external_failure(diagnostics: dict) -> str:
    """The provider error kind that ended the turn, or "".

    Same four kinds `classify` treats as BLOCKED_EXTERNAL. Duplicated as a name,
    not as a policy: `classify` decides, and this only exists so the runner's own
    decision can be exercised on a synthetic turn without a subprocess.
    """
    attempts = (diagnostics or {}).get("model_attempts") or []
    if not attempts:
        return ""
    last = attempts[-1] or {}
    if last.get("outcome") == "failure" and last.get("error_kind") in TERMINAL_EXTERNAL_KINDS:
        return str(last.get("error_kind"))
    return ""


def budget_failure_is_an_agent_fail(report: dict, metrics: dict, diagnostics: dict) -> bool:
    """A turn the runtime gave up on, by a model that was actually in the loop.

    Three conditions, all of them needed:

      * the turn ended `Failed` with one of the runtime's own budget reasons --
        not arbitrary model prose containing the word "budget";
      * the report's own counter agrees with that reason, at or past the ceiling;
      * physical attempts were recorded, so there was a model to have a budget.

    A terminal provider failure disqualifies it outright: the model was never
    reached, and a FAIL there would book an outage as a model that could not
    finish.
    """
    outcome = report.get("outcome")
    if not isinstance(outcome, dict) or "Failed" not in outcome:
        return False
    if terminal_external_failure(diagnostics):
        return False
    if not physical_attempts(metrics):
        return False
    reason = str((outcome.get("Failed") or {}).get("reason", ""))
    match = re.fullmatch(BUDGET_REASON, reason)
    if not match:
        return False
    counter = report.get("tool_calls" if match.group(1) == "tool" else "model_calls")
    return type(counter) is int and counter == int(match.group(2)) and counter >= int(match.group(3)) > 0


def persist_candidate(workspace: Path, domain: str, artifact: dict) -> dict | None:
    raw = os.environ.get(CODING_ARTIFACTS_ENV)
    if not raw:
        return None
    root = Path(raw)
    if not root.is_absolute():
        raise ValueError("host candidate evidence root must be absolute")
    target = workspace / "solution.py"
    if target.is_symlink() or not target.is_file():
        return {"status": "MISSING_OR_SYMLINK"}
    if target.stat().st_size > 32768:
        return {"status": "OVERSIZED", "sha256": _sha256(target)}
    data = target.read_bytes()
    digest = hashlib.sha256(data).hexdigest()
    primary = artifact.get("primary") or {}
    if primary.get("sha256") != digest:
        raise ValueError("candidate changed between artifact snapshot and evidence capture")
    folder = root / safe_domain(domain)
    folder.mkdir(parents=True, exist_ok=True)
    destination = folder / "solution.py"
    if destination.is_symlink():
        raise ValueError("candidate evidence destination is a symlink")
    destination.write_bytes(data)
    return {"status": "SAVED", "path": str(destination), "sha256": digest, "bytes": len(data)}


def grading_is_usable(graded: object) -> tuple[bool, str, dict, int]:
    """Validate the oracle module's verdict shape. Fail-closed on anything else.

    The grader is a pure host-side function over a file on disk, so the only ways
    it can be wrong here are: it raised, or it returned something that is not a
    verdict. Both are non-measurements. In particular a missing or non-boolean
    `passed` is NOT read as False -- that would turn "the oracle could not answer"
    into "the model failed", which is the one conversion this file exists to
    refuse.
    """
    if not isinstance(graded, dict):
        raise ValueError(f"coding_repair.grade returned {type(graded).__name__}, not a verdict object")
    passed = graded.get("passed")
    if type(passed) is not bool:
        raise ValueError(f"coding_repair.grade returned passed={passed!r}; a verdict must carry a boolean")
    reason = graded.get("reason")
    if reason is not None and not isinstance(reason, str):
        raise ValueError(f"coding_repair.grade returned reason={type(reason).__name__}, not text")
    checks = graded.get("checks")
    if type(checks) is not int or checks <= 0:
        raise ValueError("host oracle must report a positive hidden check count")
    return passed, str(reason or ""), graded, checks


# --------------------------------------------------------------------------
# the harness entry point
# --------------------------------------------------------------------------


def main() -> int:
    try:
        payload = json.loads(sys.stdin.read() or "{}")
        if not isinstance(payload, dict):
            raise ValueError("the harness payload is not a JSON object")
    except (json.JSONDecodeError, ValueError) as exc:
        log(f"the harness payload is unusable ({exc}); no measurement was attempted")
        return NON_MEASUREMENT_EXIT

    try:
        repo = rr.find_repo_root()
        exe = rr.wind_exe(repo)
        root = tasks_root()
        task_dir = resolve_task_dir(root, payload.get("domain"))
        contract = load_contract(task_dir)
        prompt = prompt_of(contract, payload)
    except (ImportError, ValueError, KeyError, OSError) as exc:
        log(f"REFUSING, and printing nothing: {exc}")
        return NON_MEASUREMENT_EXIT

    domain = safe_domain(payload.get("domain"))
    live = rr.live_provider_config()
    policy = rr.benchmark_policy_config()
    name = rr.scenario()
    workspace = rr.make_workspace()
    try:
        try:
            provision_workspace(workspace, repo)
            seeded = provision_seed(task_dir, workspace)
        except Exception as exc:  # noqa: BLE001 - same boundary argument as the grader call
            log(f"REFUSING, and printing nothing: could not provision the workspace: {exc}")
            return NON_MEASUREMENT_EXIT
        if seeded == 0:
            log(f"REFUSING, and printing nothing: {task_dir.name} provisioned no seed file to repair")
            return NON_MEASUREMENT_EXIT
        try:
            target = repair_target(workspace)
            write_repair_agent(workspace, target, domain)
        except (ValueError, OSError) as exc:
            log(f"REFUSING, and printing nothing: {exc}")
            return NON_MEASUREMENT_EXIT
        before = artifact_surface(workspace)
        if not before:
            log("REFUSING, and printing nothing: the provisioned workspace holds no fixture file")
            return NON_MEASUREMENT_EXIT
        # The file name, never its contents, for the same reason runtime_runner
        # logs the provider config by name: a log line is not where a key lives.
        log(
            f"{domain}: scenario={name} workspace={workspace} seeded={seeded} file(s) "
            f"repair_target={target} "
            f"provider_config={'live:' + live.name if live else 'scripted (repo config)'}"
        )
        if policy:
            log(f"policy={policy.name} (benchmark policy; NOT the shipped config/policy.toml)")

        # The child inherits this process's environment, so the oracle root comes
        # out of it for the duration of the spawn and goes back in afterwards --
        # in a finally, so an exception here does not leave the paid run that
        # follows without the variable it needs.
        with oracle_env_hidden():
            rc, stdout, stderr, timed_out = rr.run_wind(exe, workspace, prompt)

        report = rr.parse_stdout(stdout)
        turn_id = str(report.get("turn_id") or "") if isinstance(report, dict) else ""
        diagnostics = rr.turn_diagnostics(workspace, turn_id) if turn_id else {}
        # Retained on stderr, which the harness extracts separately on the ERROR
        # path. Without it a refused run is a row with an exit code and no cause.
        print("WIND_BENCH_DIAGNOSTICS=" + json.dumps(diagnostics), file=sys.stderr)
        measured, reason = rr.classify(rc, report, stderr, timed_out, diagnostics=diagnostics)
        if not measured:
            log(f"NOT A MEASUREMENT -- {reason}")
            return NON_MEASUREMENT_EXIT
        if reason:
            log(f"measuring a turn that did not complete -- {reason}")

        graded_report = rr.read_report(stdout)
        arm = rr.outcome_arm(graded_report)
        metrics = rr.request_metrics(workspace, graded_report["turn_id"])
        provider_flag, provider_note = rr.provider_measured_a_model(workspace)
        measured_by_a_model, model_note = model_measured_a_model(provider_flag, provider_note, metrics)
        artifact = artifact_record(workspace, before)
        log(
            f"turn {graded_report['turn_id']}: {arm}; artifact changed={artifact['changed'] or '[]'}; "
            f"is_model_measurement={measured_by_a_model} -- {model_note}"
        )

        failed = "Failed" in (graded_report.get("outcome") or {})
        if failed:
            external = terminal_external_failure(diagnostics)
            if external:
                log(f"NOT A MEASUREMENT -- BLOCKED_EXTERNAL: terminal provider failure {external}")
                return NON_MEASUREMENT_EXIT
            if not physical_attempts(metrics):
                log(
                    "NOT A MEASUREMENT -- NO_PHYSICAL_ATTEMPTS: the turn failed with "
                    f"actual_model_request_count={metrics.get('actual_model_request_count')!r}, so "
                    f"there is no evidence a model was ever in the loop. A FAIL here would book a "
                    f"crash as an agent that gave up."
                )
                return NON_MEASUREMENT_EXIT
            budget = budget_failure_is_an_agent_fail(graded_report, metrics, diagnostics)
            log(
                "measuring an agent budget failure"
                if budget
                else "measuring a Failed turn that ran a real model; the artifact is the record"
            )

        if coding_repair is None:
            log(f"REFUSING, and printing nothing: {_CODING_REPAIR_IMPORT_ERROR}")
            return NON_MEASUREMENT_EXIT
        try:
            passed, why, _raw, checks = grading_is_usable(coding_repair.grade(task_dir, workspace))
            candidate_evidence = persist_candidate(workspace, domain, artifact)
        except Exception as exc:  # noqa: BLE001 - deliberately broad, see below
            # `coding_repair.grade` is code this file does not own, called at a
            # boundary where a crash and a refusal must have the same effect: the
            # harness books a non-zero exit as an ERROR and drops the task from the
            # denominator, so an uncaught exception would ALSO be a non-measurement
            # -- just one that prints a traceback into a place no human reads. A
            # grader that cannot answer is never a FAIL.
            log(
                f"REFUSING, and printing nothing: the host grader did not return a verdict "
                f"({type(exc).__name__}: {exc}). A grader that cannot answer is not a FAIL."
            )
            return NON_MEASUREMENT_EXIT

        if not artifact["changed"]:
            why = f"the workspace is byte-identical to the provisioned seed; {why}"
        passed, why, failed_on_purpose = rr.not_a_solve(graded_report, passed, why)
        log(f"{'PASS' if passed else 'FAIL'} -- {why}")
        log(f"         oracle checks={json.dumps(checks, ensure_ascii=True)[:200]}")
        return rr.emit(
            {
                "passed": passed,
                "reason": why,
                # No `answer` key. The model's prose is not the deliverable and is
                # not graded, so carrying it would invite a reader to score it.
                "graded": "file_artifact",
                "score_kind": SCORE_KIND,
                "task_id": payload.get("task_id") if isinstance(payload.get("task_id"), str) else None,
                "domain": domain,
                "artifact": artifact,
                "artifact_changed": bool(artifact["changed"]),
                "oracle": {
                    "version": str(getattr(coding_repair, "VERSION", "UNKNOWN")),
                    "checks": checks,
                },
                "turn_outcome": arm,
                "turn_failed_reason": (
                    str(graded_report["outcome"]["Failed"].get("reason", ""))
                    if failed_on_purpose
                    else None
                ),
                # Derived from the config `wind` opened AND the attempts it
                # actually recorded. Never a literal.
                "is_model_measurement": measured_by_a_model,
                "provider_note": provider_note,
                "model_note": model_note,
                "metrics": {
                    **metrics,
                    "duration_ms": graded_report.get("duration_ms"),
                    "tool_calls": graded_report.get("tool_calls"),
                    "model_calls": graded_report.get("model_calls"),
                    "mutations": graded_report.get("mutations"),
                    # A blocked mutation is the single most likely reason a
                    # correct repair leaves an unchanged workspace, so it is
                    # carried rather than left to be inferred from a hash.
                    "blocked_mutations": graded_report.get("blocked_mutations"),
                },
                "diagnostics": diagnostics,
                "candidate_evidence": candidate_evidence,
                "binaries": [rr.binary_record(exe)],
            }
        )
    finally:
        rr.cleanup(workspace)


if __name__ == "__main__":
    sys.exit(main())
