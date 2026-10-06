#!/usr/bin/env python3
"""Task admission: decide VALID / INVALID_TASK / BLOCKED_EXTERNAL before measuring.

WHY THIS FILE EXISTS
--------------------
`load_tasks()` (run_bench.py) raises `LoadFailure` on the FIRST bad fixture and
`main()` turns that into a single run-level `EXIT_LOAD_FAILED`. One malformed
task.toml therefore kills the 32 good ones -- there is no way to say "this one
question is broken, the other 32 are still answerable". This module supplies that
missing axis. It runs BEFORE `load_tasks`, on raw filesystem candidates, and
hands down only the admitted subset.

THE ASYMMETRY -- WHY HARNESS_FAILURE IS NOT A FOURTH PEER STATE
--------------------------------------------------------------
The roadmap (docs/roadmap/WIND_AGENT_V2.md:246-248) lists three non-VALID
states and says none of them enters the denominator. That is right for two of
them and dangerous for the third:

  INVALID_TASK    a property of the FIXTURE. Excluding it removes a bad
                  question; the remaining questions are untouched.
  BLOCKED_EXTERNAL a property of the ENVIRONMENT, provable before the run.
                  Excluding it removes a question nobody could have answered.
  HARNESS_FAILURE a property of THE INSTRUMENT DECIDING ADMISSION. If the
                  classifier is broken its verdict is unreliable for every
                  task -- including the 32 it did not notice. Excluding the one
                  it noticed and publishing a rate over the rest yields a
                  number that looks healthy and rests on a classifier nobody
                  can trust.

So HARNESS_FAILURE is RUN-LEVEL and FATAL here. It refuses the run; it never
removes a task from the population. That is the single decision that keeps this
module from manufacturing the survivorship bias it exists to prevent, and it is
why `excluded_counts()` can never contain the key.

TWO PROMISES THIS MODULE KEEPS
------------------------------
1. `admit()` NEVER RAISES. A classifier that can crash cannot be trusted to
   classify, so every failure mode -- including a bug in this file -- maps to a
   state. An exception escaping `classify_*` is treated as HARNESS_FAILURE, not
   as an excuse to skip a task.
2. ABSENT `[requirements]` MEANS NOT BLOCKED. Not "blocked by default". Zero of
   the 33 fixtures in evaluation/tasks declare any external dependency, so
   absent-means-blocked would empty the denominator and publish a rate over a
   population nobody chose.

SCOPE BOUNDARY AGAINST `oracle_checks()`
----------------------------------------
Admission decides whether a fixture is STRUCTURALLY WELL FORMED to be asked.
It does not decide whether the fixture COHERES with its oracle. Specifically,
`[fixture].crate` missing or empty is INVALID_TASK here, while a present crate
that does not resolve is left to `U3.fixture_crate_resolves` -- that is a
coherence question about real work, not a malformed question, and stealing it
here would exclude tasks the oracle is supposed to judge.

Stdlib only. tomllib needs CPython 3.11+ (this repo runs 3.11.15).
"""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import sys
import tomllib
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Protocol

__all__ = [
    "VALID",
    "INVALID_TASK",
    "BLOCKED_EXTERNAL",
    "HARNESS_FAILURE",
    "EXCLUDABLE_STATES",
    "Reason",
    "AdmissionResult",
    "discover_task_dirs",
    "admit",
    "classify_invalid",
    "classify_blocked",
    "classify_harness",
    "make_probe",
    "stage_admitted",
]

# --- the four states -------------------------------------------------------

VALID = "VALID"
INVALID_TASK = "INVALID_TASK"
BLOCKED_EXTERNAL = "BLOCKED_EXTERNAL"
HARNESS_FAILURE = "HARNESS_FAILURE"

# The states that may REMOVE a task from the measured population. HARNESS_FAILURE
# is deliberately absent from this tuple: it is not a filter, it is a refusal.
EXCLUDABLE_STATES = (INVALID_TASK, BLOCKED_EXTERNAL)


class LoadFailureLike(Protocol):
    """Structural stand-in for `run_bench.LoadFailure`.

    Deliberately NOT imported from run_bench: run_bench imports this module, so
    importing it back would be circular. `classify_harness` only ever needs an
    exception's message, and matching structurally keeps this module importable
    standalone -- which is what lets it be unit-tested without spawning anything.
    """

    def __str__(self) -> str: ...


@dataclass(frozen=True)
class Reason:
    """One admission decision, carrying the evidence that produced it.

    `detail` is not decoration. An exclusion a reader cannot interrogate is an
    exclusion they have to take on faith, and the whole point of reporting raw
    counts is that a reader can check them.
    """

    state: str
    domain: str
    detail: str
    task_id: str | None = None

    def as_dict(self) -> dict[str, Any]:
        return {
            "state": self.state,
            "domain": self.domain,
            "task_id": self.task_id,
            "detail": self.detail,
        }

    def __str__(self) -> str:
        who = self.task_id or self.domain
        return f"{self.state}[{self.domain}] {who}: {self.detail}"


# --- discovery -------------------------------------------------------------


def discover_task_dirs(tasks_dir: Path) -> list[Path]:
    """Every candidate task directory, sorted.

    Mirrors `load_tasks`'s own glob (`*/task.toml`, run_bench.py:297`) exactly. If
    discovery and loading disagreed about what a candidate is, admission would
    be deciding about a different population than the one that gets measured --
    the exclusion counts would then describe tasks nobody loaded, which is the
    same class of lie as a wrong denominator.

    A missing or empty tasks_dir yields `[]` here rather than raising. Emptiness
    is `NO_VALID_TASKS`' business to report; discovery only counts.
    """
    tasks_dir = Path(tasks_dir)
    if not tasks_dir.is_dir():
        return []
    return sorted(p.parent for p in tasks_dir.glob("*/task.toml"))


# --- probes for BLOCKED_EXTERNAL ------------------------------------------


def make_probe(env: Mapping[str, str], repo_root: Path) -> Callable[[str, str], bool]:
    """Build the default requirement probe: is this declared dependency present?

    Three requirement kinds, matching what a fixture can meaningfully assert
    about the outside world:

      binary  an executable resolvable on PATH, or at a repo-relative path
      env     a named environment variable with a non-empty value
      path    a repo-relative path that exists

    All three are probed BEFORE any measurement runs. Nothing here may consult an
    agent result, a provider response, or a wall-clock outcome: a dependency
    discovered to be missing *after* seeing the score is a denominator laundered
    by hindsight, and the excluded task is always the inconvenient one.
    """

    def probe(kind: str, value: str) -> bool:
        if kind == "binary":
            return bool(shutil.which(value)) or (repo_root / value).is_file()
        if kind == "env":
            return bool(env.get(value))
        if kind == "path":
            return (repo_root / value).exists()
        # An unknown requirement kind is NOT satisfied. Silently treating an
        # unrecognised key as met would let a typo read as a satisfied
        # dependency; fail-closed means the task is blocked and says why.
        return False

    return probe


def _iter_requirements(task: Mapping[str, Any]) -> list[dict[str, Any]]:
    """Accept both `[requirements]` as a table and `[[requirements]]` as a list.

    Zero fixtures declare either today, so this shape is chosen for authoring
    convenience rather than to match an existing corpus -- which is exactly why
    the absent case is pinned by a test rather than left to a default.
    """
    raw = task.get("requirements")
    if raw is None:
        return []
    if isinstance(raw, Mapping):
        return [dict(raw)]
    if isinstance(raw, Sequence) and not isinstance(raw, (str, bytes)):
        # Preserve malformed entries so they cannot disappear from admission.
        return [dict(item) if isinstance(item, Mapping) else {"__malformed__": item}
                for item in raw]
    # Present but not the declared shape. Returned as-is so classify_blocked can
    # reject it by name rather than reading a malformed table as "no requirements".
    return [{"__malformed__": raw}]


def classify_blocked(
    task: dict[str, Any],
    env: Mapping[str, str],
    probe: Callable[[str, str], bool],
) -> Reason | None:
    """BLOCKED_EXTERNAL if the task declares a dependency that is not met.

    Returns None for VALID. A task that declares nothing is VALID here -- see
    the module docstring; absent is not blocked.
    """
    domain = str(task.get("domain") or "<unknown>")
    task_id = task.get("task_id")
    for req in _iter_requirements(task):
        if "__malformed__" in req:
            return Reason(
                BLOCKED_EXTERNAL,
                domain,
                "[requirements] must be a table or a list of tables, got "
                f"{type(req['__malformed__']).__name__}",
                task_id,
            )
        for kind, value in req.items():
            if not isinstance(value, str) or not value:
                return Reason(
                    BLOCKED_EXTERNAL,
                    domain,
                    f"requirement {kind!r} must be a non-empty string, got {value!r}",
                    task_id,
                )
            if not probe(kind, value):
                return Reason(
                    BLOCKED_EXTERNAL,
                    domain,
                    f"declared requirement {kind}={value!r} is not present in this environment",
                    task_id,
                )
    return None


# --- INVALID_TASK ----------------------------------------------------------


def _load_task_doc(task_dir: Path) -> tuple[dict[str, Any] | None, Reason | None]:
    """Parse one candidate. Returns (task, None) or (None, Reason)."""
    toml_path = task_dir / "task.toml"
    try:
        task = tomllib.loads(toml_path.read_bytes().decode("utf-8"))
    except (OSError, UnicodeDecodeError, tomllib.TOMLDecodeError) as exc:
        return None, Reason(
            INVALID_TASK,
            task_dir.name,
            f"unreadable task.toml ({exc.__class__.__name__}: {exc})",
        )
    if not isinstance(task, dict):
        return None, Reason(INVALID_TASK, task_dir.name, "task.toml is not a table")
    return task, None


def classify_invalid(task_dir: Path, repo_root: Path) -> Reason | None:
    """INVALID_TASK if the fixture is malformed, else None.

    Every reason here is one of the conditions `load_tasks` already treats as
    fatal (run_bench.py:272-290 unparseable, :207 oracle undeclared, :210 oracle
    missing, :214 oracle unreadable, :218 wrong schema_version). No new failure
    vocabulary is invented: admission reclassifies the loader's existing arms per
    task instead of letting the first one end the run.

    `repo_root` is accepted for signature stability and future fixture-relative
    checks; it is deliberately UNUSED for the current rules, because every
    criterion below is decidable from the task directory alone. A rule that
    needed the whole tree would make admission depend on repository state that a
    stale checkout can change, and a task would then be excludable for reasons
    unrelated to the question being asked.
    """
    task_dir = Path(task_dir)
    domain = task_dir.name

    task, reason = _load_task_doc(task_dir)
    if reason is not None:
        return reason

    assert task is not None

    task_id = task.get("task_id")
    if not isinstance(task_id, str) or not task_id:
        return Reason(
            INVALID_TASK, domain, "task_id is missing or empty: the task cannot be named, "
            "so it cannot appear in any denominator", task_id if isinstance(task_id, str) else None
        )

    if task.get("schema_version") != 1:
        return Reason(
            INVALID_TASK, domain, f"schema_version must be 1, got {task.get('schema_version')!r}", task_id
        )

    fixture = task.get("fixture")
    if not isinstance(fixture, Mapping):
        return Reason(INVALID_TASK, domain, "[fixture] table is missing", task_id)

    crate = fixture.get("crate")
    if not isinstance(crate, str) or not crate:
        # Structural only. A crate that is PRESENT but does not resolve is left to
        # U3.fixture_crate_resolves -- see the scope boundary in the docstring.
        return Reason(INVALID_TASK, domain, "[fixture].crate is missing or empty", task_id)

    oracle_name = fixture.get("oracle")
    if not isinstance(oracle_name, str) or not oracle_name:
        return Reason(INVALID_TASK, domain, "[fixture].oracle is not declared", task_id)
    oracle_path = task_dir / oracle_name
    if not oracle_path.is_file():
        return Reason(
            INVALID_TASK, domain, f"declared oracle {oracle_name!r} does not exist", task_id
        )
    try:
        oracle = json.loads(oracle_path.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
        return Reason(
            INVALID_TASK, domain, f"unreadable oracle ({exc.__class__.__name__}: {exc})", task_id
        )
    if not isinstance(oracle, dict):
        return Reason(INVALID_TASK, domain, "oracle.json is not a JSON object", task_id)

    return None


# --- HARNESS_FAILURE -------------------------------------------------------


def classify_harness(exc: LoadFailureLike, admitted_dir: Path) -> Reason:
    """Always returns a Reason. Never returns None, and never excludes.

    The signature takes any exception-shaped object on purpose: this module must
    not import run_bench (run_bench imports this module). run_bench's own
    `LoadFailure` satisfies LoadFailureLike structurally.

    `admitted_dir` is the directory that WAS admitted and then failed to load.
    That combination is the proof this is a harness failure rather than a bad
    task: a fixture admission already cleared is one the classifier vouched for,
    so a loader that cannot read a vouched-for fixture is the loader being
    broken, not the question.
    """
    return Reason(
        HARNESS_FAILURE,
        Path(admitted_dir).name,
        f"an ADMITTED fixture failed to load ({exc}); admission already ruled it valid, "
        f"so the instrument is at fault, not the task",
    )


# --- the result ------------------------------------------------------------


@dataclass
class AdmissionResult:
    """The frozen partition of a discovered population.

    Invariant: `len(admitted) + len(excluded) == len(discovered)`, always. The
    harness failure list sits OUTSIDE that partition on purpose -- a harness
    failure does not move a task between buckets, it refuses the run.

    Immutability is enforced by construction, not by a flag. `admitted` and
    `excluded` are PROPERTIES returning tuples; the mutable lists live behind
    underscore names used only by `admit()` and by `admitted_entries()`. An
    earlier revision set a `_sealed` boolean and returned the live list, which
    enforced nothing: `result.admitted.append(p)` succeeded and silently grew the
    measured population after admission had already been reported. A guard that
    can be defeated by the obvious line of code is a comment.
    """

    tasks_dir: Path
    discovered: int
    _admitted: list[Path] = field(default_factory=list)
    _excluded: list[Reason] = field(default_factory=list)
    harness_failures: list[Reason] = field(default_factory=list)
    _sealed: bool = False

    # -- read-only views: the admitted list is never rebuilt mid-run --------

    @property
    def admitted(self) -> tuple[Path, ...]:
        """Tuple view. Rebuilding the population after admission is not possible."""
        return tuple(self._admitted)

    @property
    def excluded(self) -> tuple[Reason, ...]:
        return tuple(self._excluded)

    @property
    def admitted_dirs(self) -> tuple[Path, ...]:
        return tuple(self._admitted)

    @property
    def excluded_reasons(self) -> tuple[Reason, ...]:
        return tuple(self._excluded)

    def freeze(self) -> "AdmissionResult":
        """Seal the partition. Computed once, consumed by every later stage.

        If the admitted list could be rebuilt between the oracle stage and the
        agent stage, the oracle would validate one population and the agent would
        measure another -- and neither number would describe a real run.
        """
        self._sealed = True
        return self

    @property
    def sealed(self) -> bool:
        return self._sealed

    # -- the counts ---------------------------------------------------------

    def excluded_counts(self) -> dict[str, int]:
        """Per-state exclusion counts. HARNESS_FAILURE can never appear here.

        Only EXCLUDABLE_STATES are counted, and the dict is pre-seeded with both
        keys at 0 so an absent state is visible as a measured zero rather than
        inferred from a missing key.
        """
        counts = {state: 0 for state in EXCLUDABLE_STATES}
        for reason in self.excluded:
            if reason.state in counts:
                counts[reason.state] += 1
            else:
                # Unreachable via admit(); would mean a non-excludable state had
                # been smuggled into the exclusion list. Surfaced, not absorbed.
                raise AssertionError(
                    f"non-excludable state {reason.state!r} found in the exclusion list; "
                    f"only {EXCLUDABLE_STATES} may remove a task from the population"
                )
        return counts

    def excluded_task_ids(self) -> tuple[str, ...]:
        """Ids of excluded tasks, for the selfcheck's no-leak assertion.

        Unnamed tasks fall back to their directory name so the leak check still
        has something to assert against: "excluded" that cannot be named cannot be
        proven absent from a population either.
        """
        return tuple(r.task_id or r.domain for r in self.excluded)

    def assert_partition(self, total: int) -> None:
        """Raise unless admitted + excluded == total. The only leak detector.

        Stated as an assertion rather than a warning because a warning is a
        comment. This is what catches a later refactor that reintroduces an
        excluded task into a denominator, and the existing harness has already
        been bitten by exactly that shape (run_bench.py:1749-1760 asserts the
        agent side of the same rule for the same reason).
        """
        admitted = len(self.admitted)
        excluded = len(self.excluded)
        if admitted + excluded != total:
            raise AssertionError(
                f"admission partition is broken: {admitted} admitted + {excluded} excluded "
                f"!= {total} discovered. A task in neither bucket is one that no stage can "
                f"account for; a task in both is one that could reach a denominator it was "
                f"excluded from."
            )
        if self.discovered != total:
            raise AssertionError(
                f"AdmissionResult.discovered is {self.discovered} but the caller counted "
                f"{total} candidates"
            )

    def digest(self) -> str:
        """Identity of the DECISION, not just the admitted set.

        Covers excluded states too, deliberately. Two runs can agree on every
        admitted fixture and still have excluded different tasks for different
        reasons; comparing only the admitted set would call those two runs equal
        when their populations were not. This is the check_run_agreement.py trap --
        "same score, different cause" -- moved to the population layer.
        """
        material = "\n".join(
            ["ADMITTED:" + p.name for p in sorted(self.admitted, key=lambda x: x.name)]
            + [
                f"EXCLUDED:{r.state}:{r.domain}:{r.task_id or ''}"
                for r in sorted(
                    self.excluded, key=lambda x: (x.state, x.domain, x.task_id or "")
                )
            ]
        )
        return "sha256:" + hashlib.sha256(material.encode("utf-8")).hexdigest()

    # -- downstream consumption --------------------------------------------

    def admitted_entries(self, tasks_dir: Path | None = None) -> list[dict[str, Any]]:
        """Load ONLY the admitted fixtures, mirroring load_tasks' entry shape.

        This is the seam that makes exclusion mechanical rather than
        conventional: an excluded task is never returned, so there is no code
        path by which it could reach a runner, produce a verdict, land in
        `provider_calls_made`, or become `passed += int(ok)`.

        A fixture that was admitted and then fails to load is NOT skipped. It is
        recorded as HARNESS_FAILURE, because admission vouched for it and a
        loader that cannot read a vouched-for fixture is the instrument
        breaking. Skipping it here would reintroduce precisely the survivorship
        bias this module exists to prevent, one layer down.
        """
        tasks_dir = Path(tasks_dir) if tasks_dir is not None else self.tasks_dir
        entries: list[dict[str, Any]] = []
        for task_dir in self._admitted:
            toml_path = task_dir / "task.toml"
            try:
                raw = toml_path.read_bytes()
                task = tomllib.loads(raw.decode("utf-8"))
                oracle_name = (task.get("fixture") or {}).get("oracle")
                oracle_path = task_dir / oracle_name
                oracle = json.loads(oracle_path.read_text(encoding="utf-8"))
            except Exception as exc:  # noqa: BLE001 - any failure here is the loader's fault
                self._record_harness_failure(classify_harness(exc, task_dir))
                continue
            entries.append(
                {
                    "domain": task_dir.name,
                    "dir": task_dir,
                    "task": task,
                    "oracle": oracle,
                    "task_toml_path": toml_path,
                    "oracle_path": oracle_path,
                    "task_id": task.get("task_id"),
                    # Carried through UNVALIDATED on purpose. Admission answers
                    # "is this fixture a well-formed question"; it does not own
                    # the split vocabulary, which the benchmark owns (P1.2), and a
                    # field admission invented rules for would quietly move a
                    # policy decision into a structural classifier. The caller
                    # validates it and fails closed.
                    "split": task.get("split"),
                    "task_digest": _sha256_file(toml_path),
                    "oracle_digest": _sha256_file(oracle_path),
                }
            )
        return entries

    def _record_harness_failure(self, reason: Reason) -> None:
        # harness_failures is deliberately NOT frozen: the run has to be able to
        # collect further evidence of the instrument breaking (from
        # admitted_entries, or from the caller) in order to refuse. It is outside
        # the admitted/excluded partition, so it can never move a task between
        # buckets or change a denominator.
        self.harness_failures.append(reason)

    def add_harness_failure(self, reason: Reason) -> None:
        """Record a failure of the instrument itself (caller-supplied).

        Used for conditions admission can only learn about later, such as a
        LoadFailure raised inside the harness's own load_tasks rather than here.
        """
        self._record_harness_failure(reason)

    def render_exclusions(self) -> str:
        """Human-readable exclusion block. Evidence must reach stdout.

        Counts that live only in the JSON are silence: the report would say 32/33
        with the third task quietly dropped, which is worse than a refusal
        because it looks like a result.
        """
        counts = self.excluded_counts()
        lines = [
            f"tasks_discovered : {self.discovered}",
            f"tasks_admitted   : {len(self.admitted)}",
            f"tasks_excluded   : {sum(counts.values())} "
            f"(INVALID_TASK={counts[INVALID_TASK]} BLOCKED_EXTERNAL={counts[BLOCKED_EXTERNAL]})",
        ]
        for reason in self.excluded:
            lines.append(f"  excluded {reason}")
        for failure in self.harness_failures:
            lines.append(f"  HARNESS_FAILURE {failure}")
        return "\n".join(lines)


def _sha256_file(path: Path) -> str:
    return "sha256:" + hashlib.sha256(Path(path).read_bytes()).hexdigest()


# --- the classifier --------------------------------------------------------


def admit(
    dirs: list[Path], repo_root: Path, crate_index: dict[str, str],
    invalid_classifier: Callable[[Path, Path], Reason | None] | None = None,
) -> AdmissionResult:
    """Partition candidates into admitted and excluded. NEVER RAISES.

    `crate_index` is consulted for exactly one thing: whether the index itself
    resolved. An empty index means U3.fixture_crate_resolves will fail for every
    task for reasons that have nothing to do with any task, so it is a
    HARNESS_FAILURE rather than 33 simultaneous INVALID_TASKs -- excluding all 33
    would produce a plausible-looking empty run instead of an obvious refusal.

    An exception escaping a classifier is likewise HARNESS_FAILURE, never a skip.
    """
    repo_root = Path(repo_root)
    tasks_dir = Path(dirs[0]).parent if dirs else Path(".")
    result = AdmissionResult(tasks_dir=tasks_dir, discovered=len(dirs))

    if dirs and not crate_index:
        result.harness_failures.append(
            Reason(
                HARNESS_FAILURE,
                "<repo>",
                "the crate index resolved to zero crates, so U3.fixture_crate_resolves would "
                "fail for every task for reasons unrelated to any task; refusing the run is "
                "honest, excluding all of them would look like an empty-but-passing suite",
            )
        )

    for task_dir in dirs:
        task_dir = Path(task_dir)
        try:
            invalid = (invalid_classifier or classify_invalid)(task_dir, repo_root)
        except Exception as exc:  # noqa: BLE001 - a classifier bug is a harness failure
            result.harness_failures.append(
                classify_harness(exc, task_dir)
            )
            continue

        if invalid is not None:
            result._excluded.append(invalid)
            continue

        try:
            task, _ = _load_task_doc(task_dir)
            assert task is not None
            blocked = classify_blocked(task, os.environ, make_probe(os.environ, repo_root))
        except Exception as exc:  # noqa: BLE001 - a classifier bug is a harness failure
            result.harness_failures.append(classify_harness(exc, task_dir))
            continue

        if blocked is not None:
            result._excluded.append(blocked)
            continue

        result._admitted.append(task_dir)

    # A classifier failure leaves a task unclassified. The entire run is fatal;
    # do not turn that diagnosed failure into an escaping partition exception.
    if not result.harness_failures:
        result.assert_partition(len(dirs))
    return result.freeze()


def stage_admitted(tasks_dir: Path, result: AdmissionResult, dest: Path) -> Path:
    """Materialise ONLY the admitted fixtures under `dest`, for load_tasks().

    Exists so the integration patch to run_bench.py can stay a CALL-SITE change:
    `load_tasks` globs `*/task.toml` (run_bench.py:297) and takes no filter, so
    without staging there is no way to hand it a subset. Copying keeps the patch
    to two lines and keeps `load_tasks` byte-identical.

    Hardlinks when the filesystem allows it (fast, byte-identical, and the
    digests `task_set_digest` hashes are unchanged by the move); falls back to a
    real copy. Either way the CONTENT of every admitted fixture is preserved, so
    a staged run measures exactly what the admitted set contains.
    """
    dest = Path(dest)
    dest.mkdir(parents=True, exist_ok=True)
    try:
        for task_dir in result.admitted_dirs:
            shutil.copytree(task_dir, dest / task_dir.name, copy_function=os.link)
    except OSError:
        # Windows hardlink restrictions (cross-volume, or a filesystem without
        # link support) land here. A copy is slower but semantically identical.
        for task_dir in result.admitted_dirs:
            target = dest / task_dir.name
            if target.exists():
                shutil.rmtree(target)
            shutil.copytree(task_dir, target)
    return dest


if __name__ == "__main__":  # pragma: no cover - manual inspection aid
    here = Path(__file__).resolve().parent
    tasks_dir = here.parent / "tasks"
    repo_root = here.parent.parent

    def _crate_index(root: Path) -> dict[str, str]:
        index: dict[str, str] = {}
        for manifest in root.rglob("Cargo.toml"):
            if "target" in manifest.parts or ".git" in manifest.parts:
                continue
            try:
                data = tomllib.loads(manifest.read_text(encoding="utf-8"))
            except (OSError, UnicodeDecodeError, tomllib.TOMLDecodeError):
                continue
            package = data.get("package")
            if isinstance(package, dict) and isinstance(package.get("name"), str):
                index.setdefault(package["name"], manifest.name)
        return index

    res = admit(discover_task_dirs(tasks_dir), repo_root, _crate_index(repo_root))
    print(res.render_exclusions())
    print(f"digest: {res.digest()}")
    sys.exit(0 if not res.harness_failures else 6)
