#!/usr/bin/env python3
"""Prove run_bench.py's coding-repair family wiring, in BOTH directions.

WHAT THIS GUARD OWNS
--------------------
`run_bench.py` grew a second task family. This file is the evidence that the
flag actually selects the family, that a population from the wrong family is
REFUSED rather than graded by the other family's oracle contract, that the
behavioural preflight gates the agent suite before any money is spent, that
exactly one family's environment variable reaches a child runner, and that the
report says which family produced it.

`runner/check_coding_runtime.py` proves the ADAPTER (that a repair fixture
reaches the runtime and the artifact on disk is what gets graded). Nothing here
proves a model can repair anything. Every run below is model-free.

WHY THE HARNESS IS RUN FROM A STAGED COPY
-----------------------------------------
`coding_repair.py` is owned by another worker and does not exist yet. The
harness therefore imports it by name, and the honest way to test the WIRING
without depending on a file that is not here is to run a byte copy of
`run_bench.py` beside a STUB `coding_repair.py`. Putting the stub on PYTHONPATH
instead would not work: once the real module lands it would win, and every
assertion here would silently start describing different code -- a guard that
changes what it tests the day somebody else's file appears is not a guard. The
copy is the repo's own bytes; the same pattern `check_split_contract.py` uses
for a patched harness.

The stub is parameterised by ONE environment variable carrying a JSON spec
(`WIND_BENCH_GUARD_CODING_SPEC`), so every refusal below is a different value of
one knob rather than a different file. It implements the contract the harness
depends on -- `VERSION`, `coherence(entry)`, `preflight(entries, repo, log_dir)`
-- and nothing else.

WHAT IS ASSERTED, AND IN WHICH DIRECTION
----------------------------------------
A guard that only ever refuses is indistinguishable from a guard that refuses
everything, so each refusal has a healthy counterpart measured in the same run:

  coding family, 6 coherence rows        -> exit 0, coherence 1.0
  coding family, 2 rows                  -> exit 3, agent NEVER invoked
  coding family, ok="yes" (a string)     -> exit 3, agent NEVER invoked
  coding family, coherence raises        -> exit 3, agent NEVER invoked
  coding family, preflight passes        -> exit 0, behavioural evidence recorded
  coding family, preflight partial       -> exit 3, agent NEVER invoked
  coding family, preflight raises        -> exit 3, agent NEVER invoked
  coding family, preflight zero cases    -> exit 3, agent NEVER invoked
  coding family over evaluation/tasks/   -> exit 2, agent NEVER invoked
  source-qa family over the coding tree  -> exit 2, agent NEVER invoked
  empty corpus                           -> exit 7, agent NEVER invoked
  no --task-family at all                -> source-qa, byte-unchanged default

The `domain` names in the synthetic coding corpus are deliberately three
domains that DO have a branch in the frozen source-QA chain (`kernel`, `router`,
`memory`). If the family dispatch ever ran that chain over a coding fixture, the
`[inputs]`/`[scenarios]` it compares would be missing, the run would drop below
1.0, and the healthy case above would go red. The skip is proved by a green run,
not asserted in a comment.

Run: python evaluation/bench/runner/check_coding_harness.py
"""

from __future__ import annotations

import contextlib
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
# HERE is <repo>/evaluation/bench/runner; three levels up is the repo root.
REPO = HERE.parent.parent.parent
BENCH = HERE.parent
sys.path.insert(0, str(BENCH))

import run_bench  # noqa: E402 - path is set immediately above

FAILURES: list[str] = []
SCRATCH: list[Path] = []

# The files a staged harness needs beside it. `run_bench.py` imports all three
# by name; without them the copy would fail at import and every check below
# would be reporting a broken staging rather than the wiring.
SIBLINGS = ("run_bench.py", "admission.py", "manifest.py", "source_qa.py")

# The stub's answer-contract version. Asserted into the report by the healthy
# cases, so "the report tracks the family version" is read back off an artifact
# rather than off a function.
STUB_VERSION = "coding-repair-guard-stub-v1"
SPEC_ENV = "WIND_BENCH_GUARD_CODING_SPEC"

# A string that exists ONLY inside the coding oracle and nowhere else. If it
# reaches a runner's stdin, the answer key leaked, and the guard says so by
# name rather than by a diff nobody reads.
SENTINEL = "ORACLE_ONLY_SENTINEL_4f19ab"

CANARY = '''#!/usr/bin/env python3
"""Counts its own invocations and records what it was handed. No network."""
import json, os, sys

payload = json.loads(sys.stdin.read() or "{}")
record = {
    "task_id": payload.get("task_id"),
    "keys": sorted(payload) if isinstance(payload, dict) else None,
    "prompt": payload.get("prompt") if isinstance(payload, dict) else None,
    "coding_dir": os.environ.get("WIND_BENCH_CODING_TASKS_DIR"),
    "source_qa": os.environ.get("WIND_BENCH_SOURCE_QA"),
}
with open(os.environ["CANARY_LOG"], "a", encoding="utf-8") as fh:
    fh.write(json.dumps(record, sort_keys=True) + "\\n")
json.dump({"passed": True, "score_kind": "synthetic_canary",
           "is_model_measurement": False}, sys.stdout)
'''

# The sibling-module stand-in. Deliberately tiny and deliberately dumb: it has
# no idea what a repair task is, and every check it answers is a question about
# the HARNESS (how many rows came back, did a bad row get recorded as a pass,
# did a failed preflight stop the agent), not about coding.
STUB = '''"""StAND-IN for coding_repair.py, written by check_coding_harness.py."""
import json
import os
from pathlib import Path

VERSION = {version!r}
_SPEC = json.loads(os.environ.get({spec_env!r}) or "{{}}")


def coherence(entry):
    if _SPEC.get("coherence_raises"):
        raise RuntimeError(_SPEC.get("message", "synthetic coherence failure"))
    shape = _SPEC.get("row_shape", "bool")
    if shape == "not_a_list":
        return "coherence returned prose"
    if shape == "short":
        return [("CHK.only", True, "one row is below the family floor")]
    if shape == "huge":
        count = int(_SPEC.get("rows", 0))
    else:
        count = int(_SPEC.get("rows", 6))
    ok = True if shape == "bool" else _SPEC.get("row_ok", "yes")
    return [
        (f"CHK.coding_{{i + 1:02d}}", ok, f"synthetic row {{i + 1}} for {{entry['task_id']}}")
        for i in range(count)
    ]


def preflight(entries, repo, log_dir):
    if _SPEC.get("preflight_raises"):
        raise RuntimeError(_SPEC.get("message", "synthetic preflight failure"))
    Path(log_dir).mkdir(parents=True, exist_ok=True)
    total = len(entries)
    passed = total
    mode = _SPEC.get("preflight", "pass")
    if mode == "partial":
        passed = max(0, total - 1)
    rows = [{{"task_id": e["task_id"], "passed": e["task_id"] in
              {{entry["task_id"] for entry in entries[:passed]}}}} for e in entries]
    if mode == "empty_rows":
        rows = []
    elif mode == "zero_cases":
        rows = [{{"task_id": e["task_id"], "cases": [], "passed": True}} for e in entries]
    elif mode == "short_total":
        total, passed, rows = 0, 0, []
    return {{"executed": _SPEC.get("executed", True), "version": VERSION,
             "tasks_total": total, "tasks_passed": passed, "per_task": rows}}
'''


def check(label: str, condition: bool, detail: str = "") -> None:
    print(f"  [{'ok  ' if condition else 'FAIL'}] {label}" + (f" -- {detail}" if detail else ""))
    if not condition:
        FAILURES.append(label)


def scratch(prefix: str = "wind-coding-harness-") -> Path:
    made = Path(tempfile.mkdtemp(prefix=prefix))
    SCRATCH.append(made)
    return made


# --------------------------------------------------------------------------
# the synthetic coding corpus
# --------------------------------------------------------------------------
#
# Three fixtures so all three splits are non-empty (the loader refuses an empty
# one), and three domain names that DO have a branch in the frozen source-QA
# chain -- see the module docstring for why that is the proof the chain is
# skipped rather than asserted.


CODING_FIXTURES = (
    ("kernel", "WA90-CODING-KERNEL-01", "DEVELOPMENT"),
    ("router", "WA90-CODING-ROUTER-01", "REGRESSION"),
    ("memory", "WA90-CODING-MEMORY-01", "HOLDOUT"),
)

PROMPT = (
    "The seeded Python file in this task's workspace has one behavioural defect. "
    "Repair it in place; the public names and call sites stay as they are."
)


def build_coding_corpus(root: Path) -> Path:
    """A coding-repair corpus in the documented bench shape.

    `schema_version`, `task_id`, `domain`, `split`, `kind = "coding-repair"`,
    `[fixture].crate = "wind-evaluation"` and `[fixture].oracle = "oracle.json"`
    are the fields the loader, admission and the family binding read. The
    `[fixture].crate` name resolves in the real crate index, so the universal
    `U3.fixture_crate_resolves` check is live here rather than passing by
    accident.
    """
    root.mkdir(parents=True, exist_ok=True)
    for domain, task_id, split in CODING_FIXTURES:
        folder = root / domain
        folder.mkdir()
        (folder / "task.toml").write_text(
            "schema_version = 1\n"
            f'split = "{split}"\n'
            f'task_id = "{task_id}"\n'
            f'domain = "{domain}"\n'
            'kind = "coding-repair"\n'
            f'title = "repair the seeded clamp"\n'
            f'prompt = "{PROMPT}"\n'
            "\n[fixture]\n"
            'crate = "wind-evaluation"\n'
            'oracle = "oracle.json"\n',
            encoding="utf-8",
        )
        (folder / "oracle.json").write_text(
            json.dumps(
                {
                    "task_id": task_id,
                    "oracle_kind": "coding_repair_verifier",
                    "sentinel": SENTINEL,
                    "cases": [{"name": "clamps_below_range", "expected": "returns the low bound"}],
                },
                indent=2,
            ),
            encoding="utf-8",
        )
        (folder / "solution.py").write_text(
            "def clamp(value, low, high):\n    return value\n", encoding="utf-8"
        )
    return root


def stage_harness(work: Path, spec: dict[str, Any]) -> Path:
    """A byte copy of the harness beside a stub oracle contract."""
    bench = work / "bench"
    bench.mkdir(parents=True)
    for name in SIBLINGS:
        shutil.copy2(BENCH / name, bench / name)
    (bench / "coding_repair.py").write_text(
        STUB.format(version=STUB_VERSION, spec_env=SPEC_ENV), encoding="utf-8"
    )
    # The spec is carried in the ENVIRONMENT rather than compiled into the stub,
    # so one stub file expresses every scenario below.
    os.environ[SPEC_ENV] = json.dumps(spec)
    return bench / "run_bench.py"


def run_harness(harness: Path, out: Path, *, tasks_dir: Path | None = None,
                extra: list[str] | None = None, canary_log: Path | None = None,
                env: dict[str, str] | None = None) -> tuple[int, str, dict]:
    """Invoke the harness as a child, exactly the way CI does.

    The canary is WRITTEN HERE, next to its log, rather than by the caller: an
    `--agent-cmd` pointing at a file nobody created produces a WinError 2 that
    reads like a broken agent arm instead of a broken test, and every refusal
    below would then pass for the wrong reason.
    """
    child_env = dict(os.environ)
    # A placeholder, never the operator's real key: the canary sends no packets,
    # and a real credential here would turn a wiring guard into a paid run.
    child_env["KIRAAI_API_KEY"] = "guard-sends-no-packets"
    child_env["PYTHONIOENCODING"] = "utf-8"
    argv = [sys.executable, str(harness), "--repo-root", str(REPO), "--out", str(out)]
    if tasks_dir is not None:
        argv += ["--tasks-dir", str(tasks_dir)]
    if canary_log is not None:
        canary_log.parent.mkdir(parents=True, exist_ok=True)
        canary_log.write_text("", encoding="utf-8")
        (canary_log.parent / "canary_agent.py").write_text(CANARY, encoding="utf-8")
        child_env["CANARY_LOG"] = str(canary_log)
        argv += ["--agent-cmd", f"{sys.executable} {canary_log.parent / 'canary_agent.py'}"]
    argv += extra or []
    child_env.update(env or {})
    proc = subprocess.run(argv, capture_output=True, text=True, encoding="utf-8",
                          env=child_env, timeout=900)
    report: dict = {}
    if out.is_file():
        try:
            report = json.loads(out.read_text(encoding="utf-8"))
        except json.JSONDecodeError:
            report = {}
    return proc.returncode, proc.stdout + proc.stderr, report


def canary_records(log: Path) -> list[dict]:
    if not log.is_file():
        return []
    return [
        json.loads(line)
        for line in log.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]


def gate_ids(report: dict) -> set[str]:
    return {
        str(record.get("id"))
        for row in (report.get("oracle") or {}).get("per_task") or []
        for record in row.get("checks") or []
        if record.get("severity") == run_bench.CHECK_GATE
    }


# --------------------------------------------------------------------------
# unit layer: the rules, without a subprocess
# --------------------------------------------------------------------------


def check_units(coding_entry: dict[str, Any], source_entry: dict[str, Any]) -> None:
    print("\nthe rules, unit level")

    # Lazy import. `sys.modules[...] = None` makes a real `import` raise
    # ImportError, so this exercises the loader's own refusal rather than a
    # patched one.
    with patch.dict(sys.modules, {"coding_repair": None}):
        module, why = run_bench.load_coding_repair()
    check(
        "an absent coding_repair module is a refusal with a reason, not an AttributeError later",
        module is None and bool(why),
        f"module={module!r} why={why!r}",
    )
    with patch.object(run_bench, "load_coding_repair", return_value=(None, "synthetic: absent")):
        buf = io.StringIO()
        with contextlib.redirect_stderr(buf):
            code = run_bench.main(["--no-arm", "--task-family", "coding-repair",
                                   "--out", str(scratch() / "refused.json")])
    check(
        "a coding run whose oracle contract is missing is refused before admission",
        code == run_bench.EXIT_LOAD_FAILED and "coding_repair.py" in buf.getvalue(),
        f"exit={code}; {buf.getvalue().strip()[:90]!r}",
    )

    # The classifier wiring. Reading its expectation out of the module under test
    # would be a tautology, so the four cells are spelled out here.
    cells = {
        (run_bench.TASK_FAMILY_SOURCE_QA, True): run_bench.source_qa.classify_invalid,
        (run_bench.TASK_FAMILY_SOURCE_QA, False): None,
        (run_bench.TASK_FAMILY_CODING_REPAIR, True): None,
        (run_bench.TASK_FAMILY_CODING_REPAIR, False): None,
    }
    wired = all(run_bench.admission_classifier(family, behavioral) is want
                for (family, behavioral), want in cells.items())
    check(
        "source_qa.classify_invalid is wired to source-qa behavioural mode and nothing else",
        wired,
        "; ".join(
            f"{family}/{'behavioral' if behavioral else 'no-flag'}="
            f"{getattr(run_bench.admission_classifier(family, behavioral), '__name__', None)}"
            for family, behavioral in cells
        ),
    )

    # The family binding, both directions, on entries built by hand.
    try:
        run_bench.validate_task_family([source_entry], run_bench.TASK_FAMILY_SOURCE_QA)
        source_ok = True
        source_why = "accepted a source-QA fixture with no kind"
    except run_bench.TaskFamilyMismatch as exc:
        source_ok, source_why = False, str(exc)[:90]
    try:
        run_bench.validate_task_family([source_entry], run_bench.TASK_FAMILY_CODING_REPAIR)
        coding_over_source = True
        coding_why = "accepted a fixture that declares no kind under the coding family"
    except run_bench.TaskFamilyMismatch as exc:
        coding_over_source, coding_why = False, exc.args[0][:90]
    try:
        run_bench.validate_task_family([coding_entry], run_bench.TASK_FAMILY_SOURCE_QA)
        source_over_coding = True
        source_why2 = "accepted a coding fixture under the source-qa family"
    except run_bench.TaskFamilyMismatch as exc:
        source_over_coding, source_why2 = False, exc.args[0][:90]
    coding_ok = (run_bench.validate_task_family([coding_entry], run_bench.TASK_FAMILY_CODING_REPAIR)
                 == run_bench.CODING_TASK_KIND)
    check("a source-QA fixture is admissible under its own family", source_ok, source_why)
    check("a coding fixture is admissible under its own family", coding_ok,
          f"kind={run_bench.CODING_TASK_KIND!r}")
    check("the coding family REFUSES a fixture that declares no kind", not coding_over_source,
          coding_why)
    check("the source-qa family REFUSES a coding fixture", not source_over_coding, source_why2)

    # The preflight gate, including the bool-is-an-int trap.
    good = {"executed": True, "tasks_total": 3, "tasks_passed": 3,
            "per_task": [{"task_id": t} for t in ("a", "b", "c")]}
    refusals = {
        "executed false": {**good, "executed": False},
        "partial pass": {**good, "tasks_passed": 2},
        "wrong total": {**good, "tasks_total": 2},
        "bool total": {**good, "tasks_total": True},
        "string total": {**good, "tasks_total": "3"},
        "no rows": {**good, "per_task": []},
        "empty row": {**good, "per_task": [{"a": 1}, {"a": 2}, {"a": 3}]},
        "zero cases": {**good, "per_task": [{"cases": []}] * 3},
        "not a dict": {**good, "per_task": ["nope"] * 3},
    }
    wrong = [name for name, block in refusals.items()
             if run_bench.coding_preflight_authorises(block, 3)]
    check(
        "a preflight that did not run, ran short, or reported zero cases refuses",
        not wrong,
        f"wrongly accepted: {wrong}" if wrong else
        f"{len(refusals)} refusal shape(s) and one healthy shape, same function",
    )
    check("a complete preflight authorises (the guard is not blanket-refusing)",
          run_bench.coding_preflight_authorises(good, 3))

    # The payload. An extra key is a leak by construction; oracle content in the
    # prompt is a leak for the coding family.
    payload = run_bench.agent_payload(coding_entry, None, None)
    check("the payload is exactly the five declared fields",
          tuple(sorted(payload)) == tuple(sorted(run_bench.MODEL_PAYLOAD_FIELDS)),
          f"keys={sorted(payload)}")
    check("a payload carrying an oracle key is refused",
          bool(run_bench.payload_leaks({**payload, "oracle": {}}, coding_entry)))
    check("a healthy payload leaks nothing", not run_bench.payload_leaks(payload, coding_entry))
    leaky = {**payload, "prompt": f"{PROMPT} {SENTINEL}"}
    found = run_bench.payload_leaks(leaky, coding_entry)
    check("oracle content inside a coding prompt is refused",
          any(SENTINEL in problem for problem in found), f"{found}")
    check("a source-QA prompt is judged by key set, not by substring matching",
          not run_bench.payload_leaks(leaky, source_entry),
          "the source-QA prompt IS the question; that judgement belongs to "
          "source_qa.INVALID, not to a substring scan")


# --------------------------------------------------------------------------
# integration layer: the real harness, in a child process
# --------------------------------------------------------------------------


def check_default_family_preserved() -> None:
    print("\nthe default source-qa path is unchanged")
    work = scratch()
    out = work / "default.json"
    code, printed, report = run_harness(BENCH / "run_bench.py", out, extra=["--no-arm"])
    population = report.get("population") or {}
    oracle = report.get("oracle") or {}
    check(
        "no --task-family at all measures the source-qa family over evaluation/tasks",
        code == run_bench.EXIT_OK
        and population.get("task_family") == run_bench.TASK_FAMILY_SOURCE_QA
        and population.get("task_kind") is None
        and oracle.get("task_family") == run_bench.TASK_FAMILY_SOURCE_QA
        and oracle.get("family_version") == run_bench.source_qa.VERSION
        and population.get("tasks_loaded") == 33
        and oracle.get("rate") == 1.0,
        f"exit={code}; family={population.get('task_family')!r} kind={population.get('task_kind')!r} "
        f"version={oracle.get('family_version')!r} loaded={population.get('tasks_loaded')} "
        f"rate={oracle.get('rate')}",
    )
    check(
        "the default path loads the historical corpus and no behavioural classifier",
        "admission classifier: admission.classify_invalid (structural only)" in printed
        and "WIND_BENCH_SOURCE_QA" not in printed,
        "no behavioural oracle was asked for, so no disposition table runs",
    )
    check(
        "the historical source-QA gate total is unchanged by the family plumbing",
        len(gate_ids(report)) >= 20 and report["oracle"]["gate_checks"]["total"] >= 255,
        f"{report['oracle']['gate_checks']['passed']}/{report['oracle']['gate_checks']['total']} "
        f"gate checks over {len(gate_ids(report))} distinct ids",
    )
    # The flag is a real choice, not a spelling that happens to be accepted.
    refused = subprocess.run(
        [sys.executable, str(BENCH / "run_bench.py"), "--no-arm", "--task-family", "coding"],
        capture_output=True, text=True, encoding="utf-8", cwd=str(REPO), timeout=300,
    )
    check(
        "an unknown family name is refused by the CLI",
        refused.returncode == 2 and "invalid choice" in (refused.stdout + refused.stderr),
        f"exit={refused.returncode}",
    )


def check_coding_healthy(work: Path) -> None:
    print("\nthe coding family, healthy path (and its environment, payload and report)")
    corpus = build_coding_corpus(work / "tasks-coding")
    bench = stage_harness(work, {"rows": 6, "row_shape": "bool"})
    log = work / "canary-healthy.log"
    out = work / "coding-healthy.json"
    code, printed, report = run_harness(bench, out, tasks_dir=corpus, canary_log=log,
                                        extra=["--arm", "chk", "--mode", "A", "--task-family", "coding-repair"])
    records = canary_records(log)
    ids = gate_ids(report)
    check(
        "a healthy coding run exits 0 with coherence 1.0 over three fixtures",
        code == run_bench.EXIT_OK and (report.get("oracle") or {}).get("rate") == 1.0
        and (report.get("population") or {}).get("tasks_loaded") == 3,
        f"exit={code}; rate={(report.get('oracle') or {}).get('rate')}; "
        f"loaded={(report.get('population') or {}).get('tasks_loaded')}",
    )
    check(
        "the frozen source-QA domain chain did NOT grade the coding fixtures",
        not ({"KN1.spawn_verdict", "RT1.fallback_verdict", "M1.contradiction"} & ids)
        and all(f"CHK.coding_{n:02d}" in ids for n in range(1, 7)),
        f"source-QA chain ids present="
        f"{sorted(i for i in ids if i[:3] in {'KN1', 'RT1', 'M1.'} or i[:1] in 'KRM' and i[1:2] == '.')}; "
        f"family rows={sorted(i for i in ids if i.startswith('CHK.'))}",
    )
    check(
        "the universal identity/crate checks still run for the coding family",
        {"U1.task_id_matches", "U2.oracle_kind_declared", "U3.fixture_crate_resolves"} <= ids,
        f"universal ids present={sorted(i for i in ids if i.startswith('U'))}",
    )
    check(
        "both gate floors are recorded (the per-family one and the historical one)",
        {"CF1.family_check_floor", "F1.gate_floor"} <= ids,
        f"floors present={sorted(i for i in ids if i.endswith('gate_floor') or 'floor' in i)}",
    )
    check(
        "the report names the family and the family's own contract version",
        (report.get("population") or {}).get("task_family") == run_bench.TASK_FAMILY_CODING_REPAIR
        and (report.get("population") or {}).get("task_kind") == run_bench.CODING_TASK_KIND
        and (report.get("oracle") or {}).get("family_version") == STUB_VERSION,
        f"family={(report.get('population') or {}).get('task_family')!r} "
        f"kind={(report.get('population') or {}).get('task_kind')!r} "
        f"version={(report.get('oracle') or {}).get('family_version')!r}",
    )
    check(
        "the coding family hands the adapter the ABSOLUTE host task folder",
        len(records) == 3
        and all(r["coding_dir"] == str(corpus.resolve()) for r in records)
        and all(r["source_qa"] is None for r in records),
        f"{len(records)} invocation(s); coding_dir={sorted({r['coding_dir'] for r in records})}; "
        f"source_qa={sorted({str(r['source_qa']) for r in records})}",
    )
    check(
        "the runner is handed five fields and nothing from the oracle",
        len(records) == 3
        and all(tuple(r["keys"]) == tuple(sorted(run_bench.MODEL_PAYLOAD_FIELDS)) for r in records)
        and all(SENTINEL not in (r["prompt"] or "") for r in records),
        f"keys={sorted({tuple(r['keys']) for r in records})}; "
        f"sentinel_in_prompt={any(SENTINEL in (r['prompt'] or '') for r in records)}",
    )
    check(
        "the source-QA admission disposition table is NOT used for the coding corpus",
        "admission classifier: admission.classify_invalid (structural only)" in printed
        and report["admission"]["excluded_counts"]["INVALID_TASK"] == 0,
        f"excluded={report['admission']['excluded_counts']}",
    )


def check_coding_refusals(work: Path) -> None:
    print("\nthe coding family, refusals (agent must never be invoked in any of them)")
    corpus = build_coding_corpus(work / "tasks-refusal")
    cases = [
        ("fewer coherence rows than the family floor", {"rows": 2}, 3, "CF1.family_check_floor"),
        ("a non-boolean verdict coerced into a pass", {"rows": 6, "row_shape": "string"},
         3, "CRX.malformed_row.0"),
        ("coherence raising instead of answering", {"coherence_raises": True}, 3,
         "CR0.oracle_contract_available"),
        ("more rows than the family contract is bounded to",
         {"row_shape": "huge", "rows": run_bench.MAX_FAMILY_COHERENCE_CHECKS + 1}, 3, "CF0.row_bound"),
        ("a behavioural preflight that passed fewer tasks than it ran",
         {"rows": 6, "preflight": "partial"}, 3, None),
        ("a behavioural preflight that raised",
         {"rows": 6, "preflight_raises": True}, 3, None),
        ("a preflight reporting zero cases per task",
         {"rows": 6, "preflight": "zero_cases"}, 3, None),
        ("a preflight that examined nothing at all",
         {"rows": 6, "preflight": "short_total"}, 3, None),
        ("a preflight that never executed",
         {"rows": 6, "executed": False}, 3, None),
    ]
    for index, (label, spec, want_exit, want_check) in enumerate(cases):
        bench = stage_harness(work / f"case{index}", spec)
        log = work / f"canary-{index}.log"
        out = work / f"refusal-{index}.json"
        extra = ["--arm", "chk", "--mode", "A", "--task-family", "coding-repair"]
        behavioural_case = (
            "preflight" in spec or "executed" in spec or bool(spec.get("preflight_raises"))
        )
        if behavioural_case:
            extra.append("--behavioral-oracle")
        code, printed, report = run_harness(bench, out, tasks_dir=corpus, canary_log=log,
                                            extra=extra)
        invoked = len(canary_records(log))
        detail = (f"exit={code} (want {want_exit}); canary invoked {invoked}x; "
                  f"verdict={(report.get('verdict') or {}).get('code')!r}")
        ok = code == want_exit and invoked == 0
        if want_check is not None and ok:
            ok = want_check in gate_ids(report)
            detail += f"; {want_check!r} recorded={want_check in gate_ids(report)}"
        check(f"{label} -> exit {want_exit} and the agent is never invoked", ok, detail)
        if behavioural_case:
            behavioral = (report.get("oracle") or {}).get("behavioral") or {}
            check(
                "  ...and the preflight verdict is recorded in the artifact, never omitted",
                isinstance(behavioral, dict)
                and behavioral.get("version") == STUB_VERSION
                and (report.get("agent") or {}).get("provider_calls_made") == 0,
                f"behavioral={ {k: behavioral.get(k) for k in ('executed', 'version', 'tasks_total', 'tasks_passed')} }",
            )


def check_coding_healthy_preflight(work: Path) -> None:
    print("\nthe coding family with a behavioural preflight that passes (healthy direction)")
    corpus = build_coding_corpus(work / "tasks-preflight")
    bench = stage_harness(work, {"rows": 6, "preflight": "pass"})
    log = work / "canary-preflight.log"
    out = work / "coding-preflight.json"
    code, printed, report = run_harness(
        bench, out, tasks_dir=corpus, canary_log=log,
        extra=["--arm", "chk", "--mode", "A", "--task-family", "coding-repair", "--behavioral-oracle"],
    )
    behavioral = (report.get("oracle") or {}).get("behavioral") or {}
    check(
        "a passing preflight authorises the run and is recorded with the population it covered",
        code == run_bench.EXIT_OK
        and behavioral.get("executed") is True
        and behavioral.get("version") == STUB_VERSION
        and behavioral.get("tasks_total") == 3
        and behavioral.get("tasks_passed") == 3
        and len(canary_records(log)) == 3,
        f"exit={code}; behavioural={ {k: behavioral.get(k) for k in ('executed', 'version', 'tasks_total', 'tasks_passed')} }; "
        f"canary={len(canary_records(log))}x",
    )
    check(
        "a coding run exports the coding selector and NOT the source-QA one",
        all(r["source_qa"] is None for r in canary_records(log)),
        f"source_qa seen by the runner={sorted({str(r['source_qa']) for r in canary_records(log)})}",
    )


def check_family_mismatch(work: Path) -> None:
    print("\nthe family flag is fail-closed against the corpus, in both directions")
    coding = build_coding_corpus(work / "tasks-mismatch")
    source_tasks = REPO / "evaluation" / "tasks"

    over_source = stage_harness(work / "over-source", {"rows": 6})
    log = work / "canary-mismatch-source.log"
    out = work / "mismatch-source.json"
    code, printed, _ = run_harness(
        over_source, out, tasks_dir=source_tasks, canary_log=log,
        extra=["--arm", "chk", "--mode", "A", "--task-family", "coding-repair"],
    )
    check(
        "--task-family coding-repair over evaluation/tasks/ is REFUSED",
        code == run_bench.EXIT_LOAD_FAILED
        and len(canary_records(log)) == 0
        and "do not belong to the requested family" in printed,
        f"exit={code}; canary={len(canary_records(log))}x; "
        f"{next((ln.strip() for ln in printed.splitlines() if 'do not belong' in ln), '<no line>')[:100]}",
    )

    over_coding = stage_harness(work / "over-coding", {"rows": 6})
    log2 = work / "canary-mismatch-coding.log"
    out2 = work / "mismatch-coding.json"
    code2, printed2, _ = run_harness(
        over_coding, out2, tasks_dir=coding, canary_log=log2,
        extra=["--arm", "chk", "--mode", "A", "--task-family", "source-qa"],
    )
    check(
        "--task-family source-qa over the coding corpus is REFUSED too",
        code2 == run_bench.EXIT_LOAD_FAILED
        and len(canary_records(log2)) == 0
        and "do not belong to the requested family" in printed2,
        f"exit={code2}; canary={len(canary_records(log2))}x -- the symmetry is the point: "
        f"one direction alone would leave the coding corpus gradeable as source-QA",
    )

    empty = work / "tasks-empty"
    empty.mkdir(parents=True, exist_ok=True)
    out3 = work / "empty.json"
    code3, printed3, _ = run_harness(
        stage_harness(work / "empty", {"rows": 6}), out3, tasks_dir=empty,
        extra=["--no-arm", "--task-family", "coding-repair"],
    )
    check(
        "an empty corpus is NO_VALID_TASKS, never an empty-but-passing run",
        code3 == run_bench.EXIT_NO_VALID_TASKS and "NO_VALID_TASKS" in printed3,
        f"exit={code3}",
    )


def check_source_qa_env_preserved(work: Path) -> None:
    print("\nthe source-QA family leaves its own environment variable alone")
    bench = stage_harness(work, {"rows": 6})
    log = work / "canary-env.log"
    out = work / "source-qa-env.json"
    code, _printed, _report = run_harness(
        bench, out, canary_log=log, extra=["--arm", "chk", "--mode", "A"],
        env={"WIND_BENCH_SOURCE_QA": "1", "WIND_BENCH_CODING_TASKS_DIR": str(work)},
    )
    records = canary_records(log)
    check(
        "an inherited source-QA selector survives, and a stale coding selector is cleared",
        code == run_bench.EXIT_OK and len(records) == 33
        and all(r["source_qa"] == "1" for r in records)
        and all(r["coding_dir"] is None for r in records),
        f"exit={code}; {len(records)} invocation(s); "
        f"source_qa={sorted({str(r['source_qa']) for r in records})}; "
        f"coding_dir={sorted({str(r['coding_dir']) for r in records})}",
    )


# --------------------------------------------------------------------------
# main
# --------------------------------------------------------------------------


def hand_built_entries() -> tuple[dict[str, Any], dict[str, Any]]:
    source = {
        "task_id": "WA00-SOURCE-01", "domain": "kernel",
        "task": {"task_id": "WA00-SOURCE-01", "domain": "kernel"},
        "oracle": {"task_id": "WA00-SOURCE-01"},
    }
    coding = {
        "task_id": "WA00-CODING-01", "domain": "kernel",
        "task": {"task_id": "WA00-CODING-01", "domain": "kernel",
                 "kind": run_bench.CODING_TASK_KIND},
        "oracle": {"task_id": "WA00-CODING-01", "sentinel": SENTINEL},
    }
    return coding, source


def main() -> int:
    for stream in (sys.stdout, sys.stderr):
        with contextlib.suppress(AttributeError, OSError):
            stream.reconfigure(encoding="utf-8", errors="replace")
    print(f"repo    : {REPO}")
    print(f"harness : {BENCH / 'run_bench.py'}")
    print("model-free: the agent is a canary that counts its invocations\n")

    coding_entry, source_entry = hand_built_entries()
    try:
        check_units(coding_entry, source_entry)
        check_default_family_preserved()
        work = scratch()
        check_coding_healthy(work)
        check_coding_healthy_preflight(scratch())
        check_coding_refusals(scratch())
        check_family_mismatch(scratch())
        check_source_qa_env_preserved(scratch())
    finally:
        os.environ.pop(SPEC_ENV, None)
        for made in SCRATCH:
            shutil.rmtree(made, ignore_errors=True)

    print()
    if FAILURES:
        print(f"FAILED: {len(FAILURES)} check(s)")
        for failure in FAILURES:
            print(f"  - {failure}")
        return 1
    print("ok: the coding family selects, refuses and gates -- and the source-qa default is intact")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
