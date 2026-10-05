#!/usr/bin/env python3
"""Prove runtime_runner.py can drive the real runtime, before a number is quoted.

WHY THIS FILE EXISTS
--------------------
`runtime_runner.py` drives `target/debug/wind.exe` -- a real subprocess, a real
state store, a real turn loop. Until something executes it end to end, the file
has implementation and zero evidence, which is the gap the roadmap's own
Definition of Done names: IMPLEMENTED is not WIRED is not TESTED.

It cannot be tested by mocking. A mock provider cannot tell you that the runtime
leaves a 330 KB `-wal` beside its database, that `outcome` is a bare string on
a cancelled turn, or that two runs in one workspace collide on `ordinal`. Those
are properties of the runtime, and the only way to learn them is to run it.

WHAT THIS DELIBERATELY CANNOT DO
---------------------------------
It cannot produce a benchmark score. The scripted provider answers
"Hello from WindAgent" to every prompt, so every graded run FAILS by
construction. That is correct here: what is under test is the instrument, and a
scripted model that scored well would be evidence of nothing. The scoring path
is exercised in both directions by checks 17 and 18 instead, against synthetic
answers.

THE CHECKS, GROUPED BY THE FAILURE EACH ONE CLOSES
--------------------------------------------------
Grouped by the failure each one closes. A check that cannot fail is not a
check, so each is written to have an obvious broken world in which it goes red.

The numbering below was a hand-counted index and had gone stale -- it claimed 28
checks for a suite of 56, then sent an auditor to line 21 to read about
contamination while the contamination checks sat at 40+. An index that lies
about its own size is worse than none, so the groups are named instead of
numbered, and `python check_runtime_runner.py` prints the true total:

  locating            the repo and the binary, and WHICH build produced a number
  ground truth        the fixture, not answers_in(), decides what is asked
  provisioning        config present before a process is spawned; sources copied
                      because hard_deny_outside_workspace forbids reading the repo
  refusal             an unprovisioned workspace yields NO verdict and NO stdout
  healthy             a real run produces a real report and a real answer
  polymorphism        `outcome` is a bare string on a cancelled turn
  absence             the answer is NOT on stdout; the -wal makes mode=ro required
  grading             a real miss is 0, an ideal answer is 1, no ground truth is
                      neither, a PARTIAL answer fails -- and a DENIAL fails, which
                      the first version got wrong and scored as PASS
  contamination       turn_id scoping is load-bearing, and a Failed turn that
                      used tools is still not a measurement
  measurement flag    `is_model_measurement` is DERIVED from the provider config
                      `wind` opened, in both directions, and fails closed on an
                      unreadable one
  encoding            pure-ASCII stdout survives a cp1252-defaulting interpreter
  hygiene             one JSON object and nothing else; no edit to run_bench.py;
                      no network and no credential in the child environment

TWO HAZARDS DEMONSTRATED RATHER THAN ASSERTED
---------------------------------------------
The contamination check does not say "scoping is safer". It runs two turns in
ONE workspace and shows the unscoped read returning the FIRST turn's answer
while the scoped read returns NO_TEXT_BLOCK for the second -- same database,
same row kind, two different answers. A guard that has only seen the green path
cannot tell a working check from an unwired one.

The `run_bench.py` check hashes it before and after the whole suite. This file
drives a real binary against real fixtures; the harness it feeds is not under
test, so it must come out byte-identical.

TWO GUARDS THAT WERE TAUTOLOGIES, AND WHAT CHANGED
--------------------------------------------------
An adversarial mutation pass over the earlier version found eight checks that
could not fail. Two mattered:

  * `main()`'s exit code was asserted as `code == rr.NON_MEASUREMENT_EXIT` --
    an observed value compared against the module's own constant, so setting the
    constant to 0 made the assertion match itself. It now reads a pinned
    literal 3, with a second check asserting the constant still agrees, so
    mutating either one alone turns the suite red.

  * `is_model_measurement` was a hardcoded `True` in the runner and is FALSE for
    the `scripted` provider this repo ships. A hardcoded flag is not a
    measurement; it is a constant that happens to look like one. It is now
    derived, and asserted in four directions including the honest-True one, so
    "always False" is as visible as the bug it replaced.

The lesson generalises past this file: a guard that reads its expectation out
of the module under test is not checking that module.

THE ORDERING HAZARD THAT WAS ACTUALLY FOUND
-------------------------------------------
The first draft of check 21 ordered the unscoped read by `rowid DESC` and
expected the first run's answer. It does not get it: `rowid DESC` returns the
LAST row written, which belongs to run 2, so the read agreed with the scoped
one and the check passed for the wrong reason -- it would have passed whether or
not the code scoped by turn_id.

The collision is real but on a different axis. `ordinal` RESTARTS at 0 in every
turn (measured: both turns have an assistant row at ordinal 2), so a read keyed
on ordinal alone matches rows from both turns, and `ORDER BY ordinal ASC`
returns run 1's text. That is the read the check uses now. The original check
was measuring a coincidence; this one measures the defect.

Run: python evaluation/bench/runner/check_runtime_runner.py
"""

from __future__ import annotations

import hashlib
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(HERE))

import runtime_runner as rr  # noqa: E402

FAILURES: list[str] = []
WORKSPACES: list[Path] = []

# The two answers every scenario-independent grading check is built from. The
# scripted provider really does emit this string, so it is not invented.
SCRIPTED_ANSWER = "Hello from WindAgent"

RUN_BENCH = HERE.parent / "run_bench.py"


def check(label: str, condition: bool, detail: str = "") -> None:
    print(f"  [{'ok  ' if condition else 'FAIL'}] {label}" + (f" -- {detail}" if detail else ""))
    if not condition:
        FAILURES.append(label)


def digest(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def scratch() -> Path:
    """A scratch workspace registered for cleanup, even if a check raises."""
    made = rr.make_workspace()
    WORKSPACES.append(made)
    return made


def run_main(domain: str, workspace: Path, provisioned: bool = True) -> tuple:
    """Drive runtime_runner.main() in-process. Returns (exit, stdout_bytes, stderr).

    main() is called rather than run_wind() so the whole path is covered: the
    refusal, the grading and the single stdout write all happen inside it.

    `provisioned=False` makes main() skip provisioning and hand the runtime the
    bare workspace, which is how the NOT_CONFIGURED refusal is reached from
    inside main() rather than only through run_wind(). provision() is stubbed
    rather than bypassed because provision() has its own checks above; what is
    under test here is main()'s handling of a refused run, not the copy loop.

    `WIND_BENCH_PROVIDER_CONFIG` is cleared for the duration and restored after.
    Without that, running this guard on the machine where a live baseline is
    being measured would install the PAID config into every workspace below --
    silently voiding the assertions that the provider is `scripted` and has no
    endpoint, and putting network calls inside a guard whose own section header
    reads "no network". A guard whose result depends on the caller's shell is
    not a guard.

    `WIND_BENCH_POLICY_CONFIG` is cleared for the same reason, and it is not a
    lesser case. The benchmark policy turns mutation into ALLOW, so inheriting it
    would leave every workspace below running under a policy no check in this
    file expects -- and the checks that assert the shipped policy is in force
    would be asserting nothing at all while reading as though they were.
    """
    payload = json.dumps({"task_id": f"CHK-{domain}", "domain": domain, "prompt": "", "model": "", "provider": ""})
    original_stdin, out, err = sys.stdin, io.StringIO(), io.StringIO()
    real_out, real_err = sys.stdout, sys.stderr
    saved_make, saved_provision = rr.make_workspace, rr.provision
    saved_env = os.environ.get(rr.SCENARIO_ENV)
    saved_live = os.environ.get(rr.PROVIDER_CONFIG_ENV)
    saved_policy = os.environ.get(rr.POLICY_CONFIG_ENV)
    sys.stdin = io.StringIO(payload)
    sys.stdout, sys.stderr = out, err
    os.environ.pop(rr.PROVIDER_CONFIG_ENV, None)
    os.environ.pop(rr.POLICY_CONFIG_ENV, None)
    rr.make_workspace = lambda: workspace
    if not provisioned:
        rr.provision = lambda *a, **k: 0
    try:
        code = rr.main()
    except SystemExit as exc:
        code = exc.code if isinstance(exc.code, int) else 1
    finally:
        sys.stdout, sys.stderr = real_out, real_err
        sys.stdin = original_stdin
        rr.make_workspace, rr.provision = saved_make, saved_provision
        if saved_env is None:
            os.environ.pop(rr.SCENARIO_ENV, None)
        else:
            os.environ[rr.SCENARIO_ENV] = saved_env
        if saved_live is None:
            os.environ.pop(rr.PROVIDER_CONFIG_ENV, None)
        else:
            os.environ[rr.PROVIDER_CONFIG_ENV] = saved_live
        if saved_policy is None:
            os.environ.pop(rr.POLICY_CONFIG_ENV, None)
        else:
            os.environ[rr.POLICY_CONFIG_ENV] = saved_policy
    # The bytes main() WROTE, before any test-side decoding. Re-encoding
    # getvalue() with the test's own utf-8 default would hide a non-ASCII write.
    return code, out.getvalue().encode("utf-8", errors="surrogateescape"), err.getvalue()


def main() -> int:
    before = digest(RUN_BENCH)

    # -- 1: the repository is found from this file, not from the cwd --------
    print("\nlocating the repository and the binary")
    repo = rr.find_repo_root()
    check(
        "find_repo_root() resolves to a dir holding BOTH marker files",
        (repo / "evaluation" / "bench" / "run_bench.py").is_file()
        and (repo / "apps" / "cli" / "Cargo.toml").is_file(),
        str(repo),
    )
    exe = rr.wind_exe(repo)
    stat = exe.stat()
    check(
        "wind_exe() finds the binary and records its real size and mtime_ns",
        stat.st_size > 0 and stat.st_mtime_ns > 0,
        f"{exe.name}: {stat.st_size} bytes, mtime_ns={stat.st_mtime_ns}",
    )
    record = rr.binary_record(exe)
    check(
        "the binary record carries (size, mtime_ns) so a rebuild invalidates agreement",
        record["size"] == stat.st_size and record["mtime_ns"] == stat.st_mtime_ns
        and record["target"] == "wind",
        f"target={record['target']} size={record['size']}",
    )
    # Asserted by CALLING it against a repo with no target/, not by reading its
    # docstring. A docstring check passes unchanged if someone rewrites the
    # function body to fall back to a reimplementation.
    empty_repo = Path(tempfile.mkdtemp(prefix="wind-no-binary-"))
    try:
        rr.wind_exe(empty_repo)
        refused, detail = False, "wind_exe() returned a path in a repo with no target/"
    except FileNotFoundError as exc:
        refused, detail = True, f"FileNotFoundError: {str(exc)[:70]}"
    finally:
        shutil.rmtree(empty_repo, ignore_errors=True)
    check(
        "an absent binary is REFUSED, not replaced by a Python reimplementation",
        refused,
        detail,
    )

    # -- 2: ground truth comes from the fixture, not from answers_in() ------
    print("\nground truth is the fixture's `expected`, not answers_in()")
    session = rr.load_task(repo, "session")
    check(
        "asked_for(session) is EXACTLY ['SnapshotLoad::Valid']",
        session["asked"] == ["SnapshotLoad::Valid"],
        f"got {session['asked']}",
    )
    check(
        "...and NOT 'self.seen.contains', which answers_in() also harvests",
        "self.seen.contains" not in session["asked"],
        "answers_in(session) returns 3 strings where the fixture asks for 1",
    )

    sys.path.insert(0, str(HERE))
    from audit_oracle_grounding import answers_in  # noqa: PLC0415

    import tomllib  # noqa: PLC0415

    with open(repo / "evaluation" / "tasks" / "security" / "task.toml", "rb") as handle:
        security_toml = tomllib.load(handle)
    with open(repo / "evaluation" / "tasks" / "security" / "oracle.json", encoding="utf-8") as handle:
        security_oracle = json.load(handle)
    over = answers_in(security_toml) | answers_in(security_oracle)
    security = rr.load_task(repo, "security")
    check(
        "asked_for(security) is the 2 the fixture declares, not the 9 answers_in harvests",
        len(security["asked"]) == 2 and len(over) == 9,
        f"asked={security['asked']}; answers_in={len(over)}",
    )
    # The under-harvest half of the same defect. Without this the over-harvest
    # case alone would leave the impression that `expected` is simply a subset
    # and `answers_in` is the more thorough source. It is not: for `memory`,
    # answers_in returns 1 where the fixture asks for 3, so a runner that used
    # it would PASS an answer naming only one of the three.
    memory = rr.load_task(repo, "memory")
    check(
        "asked_for(memory) is 3, where answers_in() returns only 1 (under-harvest)",
        len(memory["asked"]) == 3,
        f"asked={memory['asked']} -- answers_in misses DEPRECATED and REVOKED",
    )

    empty_expected = 0
    for domain_dir in sorted((repo / "evaluation" / "tasks").iterdir()):
        if not (domain_dir / "task.toml").is_file():
            continue
        with open(domain_dir / "task.toml", "rb") as handle:
            doc = tomllib.load(handle)
        declares = any(
            isinstance(sc, dict) and isinstance(sc.get("expected"), str) and sc["expected"].strip()
            for sc in (doc.get("scenarios") or {}).values()
        )
        if declares and not rr.asked_for(doc):
            empty_expected += 1
    check(
        "asked_for() never returns empty for a fixture that declares an expected",
        empty_expected == 0,
        f"{empty_expected} fixture(s) declare an expected but yielded nothing",
    )

    ungradeable = [
        d.name
        for d in sorted((repo / "evaluation" / "tasks").iterdir())
        if (d / "task.toml").is_file() and rr.load_task(repo, d.name)["ungradeable"]
    ]
    check(
        "fixtures with no expected are marked ungradeable rather than scored 0",
        set(ungradeable) == {"evolution", "unity", "unreal"},
        f"ungradeable={ungradeable}",
    )

    # -- 3: provisioning --------------------------------------------------
    print("\nprovisioning a workspace the runtime will accept")
    index = rr.crate_dirs(repo)
    ws = scratch()
    try:
        copied = rr.provision(ws, repo, session, rr.DEFAULT_SCENARIO, index)
        copied_detail = f"{copied} source file(s)"
        copied_ok = True
    except Exception as exc:  # noqa: BLE001 - the failure IS the assertion
        # A provision() that raises takes the suite down with it and reports
        # nothing. Caught here so the rest of the run still executes and this
        # line goes red with the cause attached.
        copied, copied_ok = -1, False
        copied_detail = f"provision() raised {type(exc).__name__}: {str(exc)[:80]}"
    check(
        "provision() yields config/wind.toml and config/providers.toml",
        copied_ok
        and (ws / "config" / "wind.toml").is_file()
        and (ws / "config" / "providers.toml").is_file(),
        copied_detail if not copied_ok else f"{len(list((ws / 'config').iterdir()))} config file(s)",
    )
    check(
        "provision() copies the task crate's .rs subtree into the workspace",
        copied > 0 and (ws / "agent" / "session" / "wind-session").is_dir(),
        f"{copied} .rs file(s) under {session['crate']}",
    )
    check(
        "no file under evaluation/ is copied, so the answer key stays unreachable",
        not (ws / "evaluation").exists(),
        "hard_deny_outside_workspace (config/policy.toml:9) forbids reading the repo anyway",
    )
    check(
        "the scenario in the provisioned config is the one that was asked for",
        'scenario = "text-basic"' in (ws / "config" / "providers.toml").read_text(encoding="utf-8"),
        "a comment-preserving substitution, not a toml re-serialisation",
    )
    retarget = scratch()
    (retarget / "config").mkdir(parents=True, exist_ok=True)
    for name in ("providers.toml", "wind.toml"):
        shutil.copy2(ws / "config" / name, retarget / "config" / name)
    try:
        rr.set_scenario(retarget, "text-empty")
        detail = 'scenario = "text-empty" in the rewritten providers.toml'
        ok = 'scenario = "text-empty"' in (retarget / "config" / "providers.toml").read_text(encoding="utf-8")
    except Exception as exc:  # noqa: BLE001 - the failure IS the assertion
        ok, detail = False, f"set_scenario raised {type(exc).__name__}: {exc}"
    check("set_scenario() retargets the provider and keeps the config's comments", ok, detail)

    # provision() must actually CALL set_scenario, not merely have it available.
    # Checked with a NON-default scenario, because the repository's own
    # config/providers.toml already says text-basic: asserting that one would
    # pass whether or not provision() retargeted anything at all.
    ws_alt = scratch()
    try:
        rr.provision(ws_alt, repo, session, "text-empty", index)
        alt_ok = 'scenario = "text-empty"' in (ws_alt / "config" / "providers.toml").read_text(encoding="utf-8")
        alt_detail = "provision(scenario='text-empty') wrote that scenario"
    except Exception as exc:  # noqa: BLE001 - the failure IS the assertion
        alt_ok, alt_detail = False, f"provision() raised {type(exc).__name__}: {str(exc)[:70]}"
    check(
        "provision() applies the REQUESTED scenario, not the one already in the repo config",
        alt_ok,
        alt_detail + " -- the repo's default is text-basic, so only this can catch a no-op",
    )

    # -- 4: an unprovisioned workspace is a refusal, not a zero ----------
    print("\n0-empty is not 0-real")
    bare = scratch()
    rc, stdout_text, stderr_text, _ = rr.run_wind(exe, bare, "hello")
    bare_report = rr.parse_stdout(stdout_text)
    check(
        "run_wind() against an unprovisioned workspace returns rc 2 and NOT_CONFIGURED",
        rc == rr.EXIT_INVALID and bare_report is not None
        and bare_report.get("status") == rr.STATUS_NOT_CONFIGURED,
        f"rc={rc}; status={(bare_report or {}).get('status')}",
    )
    measured, reason = rr.classify(rc, bare_report, stderr_text, False)
    check(
        "classify() names that NOT_CONFIGURED and refuses to grade it",
        (not measured) and reason.startswith("NOT_CONFIGURED"),
        f"measured={measured}; reason={reason[:70]!r}",
    )

    code, out_bytes, err_refused = run_main("session", scratch(), provisioned=False)
    # The exit code is spelled as a LITERAL on purpose. An earlier version of
    # this line read `code == rr.NON_MEASUREMENT_EXIT`, i.e. compared an
    # OBSERVED value against the same module's own constant: set the constant
    # to 0 and the assertion matched itself, leaving the suite green with the
    # one behaviour this file exists to protect broken. Measured, not
    # hypothetical -- the adversarial pass found it by mutation.
    #
    # Which exit code is correct is a property of run_bench.py, which books
    # every non-zero exit as an ERROR (run_bench.py:1575-1585), so a distinct
    # code is how a refusal stays distinguishable from a crash. That makes it a
    # contract worth pinning here, and pinning a contract means writing the
    # number down rather than reading it back from the module under test.
    check(
        "main() on an unprovisioned workspace exits NON_MEASUREMENT_EXIT with ZERO stdout bytes",
        code == 3 and out_bytes == b"",
        f"exit={code} (pinned literal 3); {len(out_bytes)} byte(s) on stdout; "
        f"stderr says {'NOT A MEASUREMENT' in err_refused}",
    )
    # And the anti-tautology check: if the constant and the observed exit ever
    # diverge, the suite must say so rather than silently tracking along.
    check(
        "the pinned literal agrees with the constant, so a mutation of either shows up",
        rr.NON_MEASUREMENT_EXIT == 3 and code == rr.NON_MEASUREMENT_EXIT,
        f"constant={rr.NON_MEASUREMENT_EXIT}; observed={code}; "
        "if these ever differ, the line above is not tautological -- if the "
        "constant alone moved, the guard above caught it",
    )

    # -- 5: the healthy path, against the real binary --------------------
    print("\nhealthy path (real binary -> state store -> host-side grading)")
    ws_ok = scratch()
    rr.provision(ws_ok, repo, session, rr.DEFAULT_SCENARIO, index)
    rc_ok, out_ok, err_ok, _ = rr.run_wind(exe, ws_ok, session["prompt"])
    report_ok = rr.parse_stdout(out_ok)
    check(
        "run_wind() against a provisioned workspace returns rc 0 and stdout parses as JSON",
        rc_ok == 0 and report_ok is not None,
        f"rc={rc_ok}; stderr tail={err_ok.strip().splitlines()[-1][:70] if err_ok.strip() else ''!r}",
    )
    expected_keys = {
        "turn_id", "outcome", "model_calls", "tool_calls", "duration_ms", "mutations",
        "verification_runs", "context_tokens", "blocked_mutations", "duplicate_calls",
        "duration_ms", "loop_signals", "repairs", "stale_evidence_blocks",
        "verification_cache_hits",
    }
    present = set(report_ok or {})
    check(
        "the report carries every machine-readable key the runtime emits",
        expected_keys <= present,
        f"{len(present)} key(s); missing={sorted(expected_keys - present) or 'none'}",
    )
    check(
        "the outcome is the Completed OBJECT arm, not a bare string",
        isinstance((report_ok or {}).get("outcome"), dict) and "Completed" in report_ok["outcome"],
        f"outcome={str((report_ok or {}).get('outcome'))[:80]}",
    )

    check(
        "the answer text is ABSENT from stdout (tooling.rs returns the report first)",
        SCRIPTED_ANSWER not in out_ok,
        f"searched {len(out_ok)} bytes of stdout for {SCRIPTED_ANSWER!r}",
    )
    log_files = list((ws_ok / ".wind" / "runtime" / "logs").glob("*.jsonl")) if (ws_ok / ".wind" / "runtime" / "logs").is_dir() else []
    in_logs = any(SCRIPTED_ANSWER in f.read_text(encoding="utf-8", errors="replace") for f in log_files)
    check(
        "the answer text is ALSO absent from .wind/runtime/logs/*.jsonl",
        not in_logs,
        f"{len(log_files)} log file(s) searched; found={in_logs}",
    )

    wal = ws_ok / ".wind" / "state" / "wind.db-wal"
    check(
        "the state DB has a live -wal sidecar, so mode=ro is required",
        wal.is_file() and wal.stat().st_size > 0,
        f"{wal.name}: {wal.stat().st_size if wal.is_file() else 0} bytes",
    )
    check(
        "db_uri() opens mode=ro and never immutable=1",
        "mode=ro" in rr.db_uri(ws_ok) and "immutable" not in rr.db_uri(ws_ok),
        f"uri=...{rr.db_uri(ws_ok).split('?')[-1]}",
    )

    answer, status = rr.read_answer(ws_ok, report_ok["turn_id"])
    check(
        f"read_answer(ws, turn_id_from_stdout) returns the scripted answer verbatim",
        (answer, status) == (SCRIPTED_ANSWER, rr.OK),
        f"status={status}; answer={answer!r}",
    )
    check(
        "an unknown turn_id yields NO_ASSISTANT_ROW, not a stale answer",
        rr.read_answer(ws_ok, "trn_does_not_exist")[1] == rr.NO_ASSISTANT_ROW,
        "scoping is what separates 'no answer' from 'someone else's answer'",
    )

    # -- 6: the polymorphic outcome --------------------------------------
    print("\noutcome is polymorphic and must be type-checked")
    cancelled = scratch()
    rr.provision(cancelled, repo, session, rr.DEFAULT_SCENARIO, index)
    rc_cancel, out_cancel, _, _ = rr.run_wind(
        exe, cancelled, session["prompt"]
    )
    # `--cancel-after-ms` is the real path that produces a bare string; rather
    # than reach for it here (which needs a second argv branch), drive the one
    # that was measured: the runtime emitted this shape at rc 12.
    bare_outcome = json.dumps(
        {**report_ok, "outcome": rr.OUTCOME_CANCELLED, "turn_id": "trn_x"}
    )
    try:
        rr.read_report(bare_outcome)
        raised, detail = False, "read_report() returned instead of raising"
    except rr.MalformedReport as exc:
        # Assert the MESSAGE, not merely that something was raised. Without
        # this, deleting the `isinstance(outcome, dict)` guard leaves a
        # DIFFERENT guard behind -- "carries no Completed or Failed arm" still
        # rejects the string -- and the suite stays green while the specific
        # type check that exists to stop a `TypeError` on the next line is gone.
        detail = f"MalformedReport: {str(exc)[:90]}"
        raised = "is str" in detail
        if not raised:
            detail = f"raised, but not with the TYPE diagnosis: {detail}"
    check(
        "read_report() REJECTS a bare-string outcome by RAISING, naming the type",
        raised,
        detail,
    )
    measured_cancel, reason_cancel = rr.classify(
        rr.EXIT_CANCELLED, json.loads(bare_outcome), "", False
    )
    check(
        "classify() names that CANCELLED rather than subscripting a string",
        (not measured_cancel) and reason_cancel.startswith("CANCELLED"),
        f"reason={reason_cancel[:70]!r}",
    )
    if rc_cancel != 0:
        print(f"       (the cancelled-probe run exited {rc_cancel}; the shape above is the measured one)")

    # -- 7: grading, in BOTH directions ----------------------------------
    print("\nthe model does not grade itself")
    asked = session["asked"]
    passed_miss, reason_miss = rr.grade(SCRIPTED_ANSWER, asked)
    check(
        "a real model miss scores FALSE, not true (the scripted answer names nothing)",
        passed_miss is False,
        f"reason={reason_miss!r}",
    )
    passed_ideal, reason_ideal = rr.grade("The loader returns SnapshotLoad::Valid", asked)
    check(
        "an ideal answer CAN score true -- the guard is not vacuous",
        passed_ideal is True and passed_ideal is not passed_miss,
        f"reason={reason_ideal!r}",
    )
    passed_bare, _ = rr.grade("Valid", asked)
    check(
        "the bare variant name counts, since the prompt asks for the value not the path",
        passed_bare is True,
        "'Valid' accepted alongside 'SnapshotLoad::Valid'",
    )
    passed_empty, reason_empty = rr.grade(SCRIPTED_ANSWER, [])
    check(
        "an empty ground truth is UNGRADEABLE and is NEVER a pass",
        passed_empty is False and reason_empty.startswith("UNGRADEABLE"),
        f"reason={reason_empty!r}",
    )
    # The all-or-nothing rule: the `skills` fixture names seven, so naming six
    # must fail. A runner that accepted any one of them would let a model pass
    # by naming the easiest.
    passed_partial, reason_partial = rr.grade(
        "SnapshotLoad::Valid", ["SnapshotLoad::Valid", "SnapshotLoad::Rejected"]
    )
    check(
        "a partial answer fails: ALL of `asked` is required",
        passed_partial is False and "did not name" in reason_partial,
        f"reason={reason_partial!r}",
    )

    # A DENIAL is not a naming. The previous grader flattened both sides to
    # [a-z0-9] and tested `substring in string`, so it scored all of these as
    # PASSES -- measured, not predicted:
    #     "The value is not SnapshotLoad::Valid, I am not sure."   -> PASS
    #     "I do not know; it is not INVALID."                       -> PASS
    # A grader that cannot tell naming from denying inflates every score it
    # touches. Each line below is a real false pass, so a regression to the
    # old behaviour turns this check red rather than restoring a better score.
    denials = [
        ("The value is not SnapshotLoad::Valid, I am not sure.", ["SnapshotLoad::Valid"]),
        ("I do not know; it is not INVALID.", ["INVALID"]),
        ("Not SnapshotLoad::Valid.", ["SnapshotLoad::Valid"]),
        ("It is blocked, not running.", ["running"]),
    ]
    denial_failures = [
        (text, rr.grade(text, wanted)[0]) for text, wanted in denials
    ]
    check(
        "an answer that DENIES an identifier scores false, not true",
        not any(got for _, got in denial_failures),
        "; ".join(f"{got} <- {text[:44]!r}" for text, got in denial_failures if got),
    )
    # The substring bug had a second face: `bounded` inside "The loop terminates
    # and is bounded." matched `expected = "bounded"`. A token match with
    # boundaries is what rules that out.
    substring_passed, _ = rr.grade("The loop terminates and is bounded.", ["boundedness"])
    check(
        "a match is a whole TOKEN, not a substring of a longer word",
        substring_passed is False,
        "'bounded' must not satisfy `boundedness`",
    )
    # And the negation clause must not run away: a stray "not" far from the
    # token cannot veto a correct answer, or the fix trades one wrong score for
    # another.
    scoped_ok, scoped_why = rr.grade("Not applicable here. The status is Valid.", ["Valid"])
    check(
        "a negation OUTSIDE the token's own clause does not veto a correct answer",
        scoped_ok is True,
        f"reason={scoped_why!r} -- the window is clause-scoped and capped",
    )

    # Grading a Failed turn is new (classify() used to refuse them outright), and
    # it opens exactly one way to inflate the score: a turn the runtime declared
    # Failed whose leftover text happens to contain the expected value. Both
    # directions are checked, because the fix and its over-correction are one line
    # apart in not_a_solve().
    completed = {"outcome": {"Completed": {"reason": "ok"}}}
    failed = {"outcome": {"Failed": {"reason": "tool call budget exhausted without progress"}}}
    kept_ok, kept_why, completed_is_failed = rr.not_a_solve(completed, True, "matched")
    check(
        "a PASS on a Completed turn is untouched",
        kept_ok is True and kept_why == "matched" and completed_is_failed is False,
        f"-> (passed={kept_ok}, why={kept_why!r}, failed={completed_is_failed}); the rule is "
        f"about Failed turns only",
    )
    demoted, demoted_why, failed_is_failed = rr.not_a_solve(failed, True, "matched")
    check(
        "a PASS on a Failed turn is DEMOTED -- leftover text is not a solve",
        demoted is False and failed_is_failed is True,
        f"-> (passed={demoted}, failed={failed_is_failed})",
    )
    check(
        "...and the demotion names BOTH facts, so the FAIL is explicable",
        "budget exhausted" in demoted_why and "matched" in demoted_why,
        f"why={demoted_why[:110]!r} -- a reader must be able to say why the answer was right "
        f"and the task was still not solved",
    )
    already_bad, _, _ = rr.not_a_solve(failed, False, "no match")
    check(
        "a FAIL on a Failed turn is left exactly as graded",
        already_bad is False,
        "the rule must not rewrite the reason of a turn that was never going to pass",
    )

    # -- 8: contamination -- turn_id scoping is load-bearing -------------
    print("\nturn_id scoping is load-bearing, demonstrated on one database")
    ws_two = scratch()
    rr.provision(ws_two, repo, session, "text-basic", index)
    rc_1, out_1, _, _ = rr.run_wind(exe, ws_two, session["prompt"])
    turn_1 = (rr.parse_stdout(out_1) or {}).get("turn_id")
    rr.set_scenario(ws_two, "text-empty")
    rc_2, out_2, _, _ = rr.run_wind(exe, ws_two, session["prompt"])
    report_2 = rr.parse_stdout(out_2)
    turn_2 = (report_2 or {}).get("turn_id")
    check(
        "the second run in the same workspace fails: rc 70 with a Failed outcome",
        rc_2 == 70 and "Failed" in (report_2 or {}).get("outcome", {}),
        f"rc={rc_2}; outcome={str((report_2 or {}).get('outcome'))[:70]}",
    )
    measured_2, reason_2 = rr.classify(rc_2, report_2, "", False)
    check(
        "a Failed turn is GRADED, not refused: classify() defers to read_answer",
        measured_2 and reason_2.startswith("OUTCOME_FAILED_GRADED"),
        f"reason={reason_2[:80]!r} -- the outcome alone must not decide this; only the "
        f"presence of assistant text does",
    )

    unscoped_answer, unscoped_status = rr.read_answer_unscoped(ws_two)
    scoped_answer, scoped_status = rr.read_answer(ws_two, turn_2)
    check(
        "an UNSCOPED read returns the FIRST run's answer for the SECOND run",
        unscoped_answer == SCRIPTED_ANSWER and unscoped_status == rr.OK,
        f"unscoped -> {unscoped_answer!r}",
    )
    check(
        "the SAME database, scoped to run 2's turn_id, returns NO_TEXT_BLOCK",
        scoped_answer is None and scoped_status == rr.NO_TEXT_BLOCK,
        f"scoped -> status={scoped_status}, answer={scoped_answer!r}",
    )
    check(
        "...so scoping CHANGES the answer on the same rows -- it is not cosmetic",
        unscoped_answer != scoped_answer and turn_1 != turn_2,
        f"turn_1={turn_1} turn_2={turn_2}; ordinal restarts at 0 per turn, so an "
        f"ordinal-keyed read matches both",
    )
    # `ordinal` restarts at 0 in every turn, which is the whole hazard. Proved
    # directly rather than inferred from the two answers above.
    import sqlite3  # noqa: PLC0415

    connection = sqlite3.connect(rr.db_uri(ws_two), uri=True)
    colliding = connection.execute(
        "SELECT COUNT(DISTINCT turn_id) FROM turn_messages WHERE role='assistant' AND ordinal=2"
    ).fetchone()[0]
    connection.close()
    check(
        "ordinal 2 really is held by rows from BOTH turns (the collision is structural)",
        colliding == 2,
        f"{colliding} distinct turn_id(s) hold an assistant row at ordinal=2",
    )

    # Both sides of the Failed-turn rule, on the SAME failed turn as above.
#
# Turn 2 is the `text-empty` scenario: outcome Failed, and -- as the
# NO_TEXT_BLOCK check already proved on this very turn -- no assistant text. So
# this one turn is the fixture for the whole rule, whichever way the rule goes:
#
#   Failed + text present   -> graded (usually FAIL), counted in coverage
#   Failed + text absent    -> NON_MEASUREMENT, leaves the denominator
#
# The second half is the one that used to be asserted by classify() and is not
# any more. It is now main()'s `status != OK` branch, so it is exercised through
# main() rather than through a unit call -- a guard that only calls classify()
# would pass even if main() graded empty text, which is the failure this guard
# exists to catch.
    failed_with_tools = {**report_2, "tool_calls": 7}
    measured_ft, reason_ft = rr.classify(70, failed_with_tools, "", False)
    check(
        "tool_calls > 0 does NOT make a Failed turn a non-measurement",
        measured_ft and reason_ft.startswith("OUTCOME_FAILED_GRADED"),
        f"tool_calls=7; reason={reason_ft[:70]!r} -- how far the agent got is not the "
        f"question; whether it left text to grade is",
    )
    check(
        "...and the turn that actually has no text is still refused, by read_answer",
        scoped_status == rr.NO_TEXT_BLOCK and scoped_answer is None,
        f"turn {turn_2}: status={scoped_status}, answer={scoped_answer!r} -- "
        f"grading this would be a verdict about nothing the model said",
    )

    # A FRESH text-empty turn, on its own workspace, to show the two halves are
    # still each other's counterparts after the OUTCOME_FAILED arm was widened
    # to grade. Reusing turn_2 above would confound this with the two-run
    # workspace's own bookkeeping.
    ws_failed = scratch()
    rr.provision(ws_failed, repo, session, "text-empty", index)
    rr.run_wind(exe, ws_failed, session["prompt"])
    empty_report = rr.parse_stdout(rr.run_wind(exe, ws_failed, session["prompt"])[1]) or {}
    empty_measured, _ = rr.classify(70, empty_report, "", False)
    empty_answer, empty_status = rr.read_answer(ws_failed, (empty_report or {}).get("turn_id"))
    check(
        "the split holds on a fresh text-empty turn: classify says grade, read_answer says no",
        empty_measured and empty_status == rr.NO_TEXT_BLOCK and empty_answer is None,
        f"classify={empty_measured}; read_answer status={empty_status!r} -- "
        f"this is the pair that keeps coverage honest",
    )

    # ... and the same split THROUGH main(), which is where the two above are
    # only half of the story. The pair of unit calls proves classify() and
    # read_answer() each do their own half; it cannot prove main() consults the
    # second one. main() holds the `if status != OK:` gate, and a turn that ends
    # with no text to grade is exactly the case a "grade failed turns" fix
    # over-corrects into grading.
    #
    # This check exists because a mutation proved that hole was real. Replacing
    # that gate with `if False:` -- grading every Failed turn regardless of
    # whether it said anything -- left all four checks above green, because
    # none of them ever entered main(). The fix worked; the guard did not, and a
    # guard that cannot see the code path it claims to cover is a comment with
    # asserts in it.
    #
    # SCENARIO_ENV is set rather than passed: main() reads the scenario from the
    # environment by design (that is how run_p15_baseline drives it), and
    # run_main() restores whatever was there before, so the caller's own value
    # survives. Provisioning stays real, because the scenario is what makes
    # provision() write the text-empty provider.
    saved_scenario = os.environ.get(rr.SCENARIO_ENV)
    os.environ[rr.SCENARIO_ENV] = "text-empty"
    try:
        empty_code, empty_out, empty_err = run_main("session", scratch())
        empty_raised = ""
    except Exception as exc:  # noqa: BLE001 - the raise IS the failure
        # A guard that dies with a traceback reports nothing else, so a crash
        # inside main() has to be a failed CHECK, not a dead suite. This branch
        # is not hypothetical: removing the `if status != OK:` gate makes
        # grade() receive None and raise AttributeError, which is exactly the
        # regression this check exists to name.
        empty_code, empty_out, empty_err = -1, b"", ""
        empty_raised = f"{type(exc).__name__}: {exc}"
    finally:
        if saved_scenario is None:
            os.environ.pop(rr.SCENARIO_ENV, None)
        else:
            os.environ[rr.SCENARIO_ENV] = saved_scenario
    empty_text = empty_out.decode("utf-8", errors="replace")
    empty_detail = (
        f"exit={empty_code} (want {rr.NON_MEASUREMENT_EXIT}); "
        f"stdout={empty_text[:120]!r}; "
        f"stderr mentions NO_TEXT_BLOCK={'NO_TEXT_BLOCK' in empty_err}"
    )
    if empty_raised:
        empty_detail = f"main() raised {empty_raised}; " + empty_detail
    check(
        "main() on a text-empty turn exits NON_MEASUREMENT with NOTHING on stdout",
        not empty_raised and empty_code == rr.NON_MEASUREMENT_EXIT and empty_out == b"",
        empty_detail + " -- a verdict here would grade a turn that said nothing, and "
        "would put it in coverage as though the model had answered",
    )

    # Our own kill and wind's own failure share an exit code (124 is ours,
    # 70 is wind's). Only the timed_out flag separates them, so it needs a
    # check of its own: if it were ignored, a run this process killed would be
    # reported with whatever reason happened to match, and the reader would go
    # looking for a runtime bug on a machine that was merely slow.
    measured_to, reason_to = rr.classify(124, None, "", timed_out=True)
    check(
        "a run THIS runner killed is named HARNESS_TIMEOUT, not a runtime fault",
        (not measured_to) and reason_to.startswith("HARNESS_TIMEOUT"),
        f"rc=124 + timed_out=True -> {reason_to[:70]!r}",
    )
    measured_notimeout, reason_notimeout = rr.classify(124, None, "", timed_out=False)
    check(
        "...and the same rc WITHOUT the flag is NOT called a timeout",
        (not measured_notimeout) and not reason_notimeout.startswith("HARNESS_TIMEOUT"),
        f"rc=124 alone -> {reason_notimeout[:70]!r}; the flag, not the code, decides",
    )

    # -- 9: stdout encoding ----------------------------------------------
    print("\nstdout must survive a cp1252-defaulting interpreter")
    vietnamese = {"reason": "không năm được SnapshotLoad::Valid: \U0001f30d",
                  "passed": True}
    original_stdout = sys.stdout
    sys.stdout = io.TextIOWrapper(io.BytesIO(), encoding="cp1252", errors="strict")
    try:
        rr.emit(vietnamese)
        emitted = sys.stdout.buffer.getvalue() if hasattr(sys.stdout, "buffer") else b""
        if not emitted:
            emitted = sys.stdout.detach().getvalue()
        emitted_error = ""
    except UnicodeEncodeError as exc:
        emitted, emitted_error = b"", f"UnicodeEncodeError: {exc}"
    finally:
        try:
            sys.stdout.detach()
        except Exception:  # noqa: BLE001 - detaching a TextIOWrapper is best-effort
            pass
        sys.stdout = original_stdout
    check(
        "emit() produces pure-ASCII stdout for a verdict carrying Vietnamese diacritics",
        emitted_error == "" and emitted.decode("ascii", errors="strict") == json.dumps(vietnamese, ensure_ascii=True),
        emitted_error or f"{len(emitted)} ASCII byte(s)",
    )
    cp = subprocess.run(
        [sys.executable, "-X", "utf8=0", "-c",
         "import json,sys; sys.stdout.write(str(json.loads(sys.stdin.buffer.read())['passed']))"],
        input=emitted, capture_output=True,
    )
    check(
        "that stdout parses with json.loads on a cp1252-defaulting child interpreter",
        cp.returncode == 0 and cp.stdout.strip() == b"True",
        f"child rc={cp.returncode}; stdout={cp.stdout.strip()!r}; "
        f"locale encoding={subprocess.run([sys.executable, '-c', 'import locale;print(locale.getpreferredencoding(False))'], capture_output=True, text=True).stdout.strip()}",
    )

    # -- 10: one JSON object and nothing else ----------------------------
    print("\nexactly one JSON object on stdout")
    ws_final = scratch()
    rr.provision(ws_final, repo, session, rr.DEFAULT_SCENARIO, index)
    code, out_bytes, err_final = run_main("session", ws_final)
    text = out_bytes.decode("ascii", errors="replace")
    check(
        "main() returns 0 and prints exactly one JSON object, no prefix or suffix",
        code == 0 and text.startswith("{") and text.endswith("}") and text.count('"score_kind"') == 1,
        f"exit={code}; {len(out_bytes)} byte(s); {text[:90]!r}",
    )
    parsed = json.loads(text)
    check(
        "the verdict declares the right score_kind -- NOT local_deterministic_pass_rate",
        parsed.get("score_kind") == "runtime_path_pass_rate",
        "local_deterministic_pass_rate means 'no model was involved'; naming it would "
        "relabel a model measurement as a plumbing test",
    )
    check(
        "the verdict records the binary that produced it",
        bool(parsed.get("binaries")) and parsed["binaries"][0]["target"] == "wind",
        f"binaries={parsed.get('binaries')}",
    )
    check(
        "main() on the scripted answer reports passed=false, because it names nothing",
        parsed.get("passed") is False,
        f"reason={parsed.get('reason')!r} -- correct here: the scripted provider is not a model",
    )

    # -- 11: hygiene ------------------------------------------------------
    print("\nno network, no credential, no edit to the harness")
    # Read from `ws`, which still exists: main() cleans up the workspace it was
    # handed, so ws_final's config is gone by the time this line runs.
    providers_text = (ws / "config" / "providers.toml").read_text(encoding="utf-8")
    check(
        "the provisioned provider is the scripted one, which has no endpoint to dial",
        'provider = "scripted"' in providers_text and 'protocol = "scripted"' in providers_text,
        "config/providers.toml names provider=scripted, protocol=scripted -- "
        "the offline provider, so a completed run implies no network call",
    )
    present_keys = sorted(k for k in os.environ if k.endswith("_API_KEY"))
    child_env = {k: v for k, v in os.environ.items() if not k.endswith("_API_KEY")}
    # Same reason as in run_main(): a live provider config inherited here would
    # install a real endpoint into a probe whose whole job is to show there is
    # none. Stripped for the child, NOT popped from the parent -- the caller's
    # shell is not this guard's to modify.
    inherited_live = child_env.pop(rr.PROVIDER_CONFIG_ENV, None)
    inherited_policy = child_env.pop(rr.POLICY_CONFIG_ENV, None)
    probe = subprocess.run(
        [sys.executable, str(HERE / "runtime_runner.py")],
        input=json.dumps({"task_id": "T", "domain": "session"}),
        capture_output=True, text=True, env=child_env, timeout=rr.WIND_TIMEOUT_S,
    )
    check(
        "the runner completes with NO *_API_KEY in the child environment",
        probe.returncode == 0 and probe.stdout.strip().startswith("{"),
        f"rc={probe.returncode}; stripped from the child: "
        f"{sorted(present_keys + ([rr.PROVIDER_CONFIG_ENV] if inherited_live else []) + ([rr.POLICY_CONFIG_ENV] if inherited_policy else [])) or 'none were set'}",
    )
    # The full end-to-end invocation, as the harness would make it: a JSON
    # payload on stdin, one JSON object on stdout, exit 0. run_main() above
    # already covers the in-process path; this covers the process boundary and
    # the console-encoding path that StringIO cannot.
    end_to_end = json.loads(probe.stdout)
    check(
        "the runner works as a SUBPROCESS exactly as the harness invokes it",
        probe.returncode == 0
        and set(end_to_end) >= {"passed", "reason", "score_kind", "is_model_measurement", "binaries"}
        and end_to_end["score_kind"] == "runtime_path_pass_rate",
        f"keys={sorted(end_to_end)}; score_kind={end_to_end.get('score_kind')!r}",
    )

    # -- 12: the live-provider switch ---------------------------------------
    # The guard clears PROVIDER_CONFIG_ENV on every path that reaches main(),
    # so a live provider config in the caller's shell cannot make the checks
    # above assert something they did not measure. That neutralisation is only
    # worth anything if the switch is real, so it is tested in both directions
    # below rather than asserted in prose.
    print("\nthe live-provider switch")
    saved_switch = os.environ.get(rr.PROVIDER_CONFIG_ENV)
    try:
        os.environ.pop(rr.PROVIDER_CONFIG_ENV, None)
        check(
            f"live_provider_config() is None when {rr.PROVIDER_CONFIG_ENV} is unset",
            rr.live_provider_config() is None,
            "the default is the repo's own scripted config, so an offline guard stays offline",
        )
        os.environ[rr.PROVIDER_CONFIG_ENV] = "   "
        check(
            "a blank value is treated as unset, not as a path named by whitespace",
            rr.live_provider_config() is None,
            f"got {rr.live_provider_config()!r} -- shell-expanded empty vars must not fail the run",
        )
        os.environ[rr.PROVIDER_CONFIG_ENV] = str(ws / "config" / "providers.toml")
        check(
            "a real path selects that file for provision() to install",
            rr.live_provider_config() == ws / "config" / "providers.toml",
            f"live_provider_config()={rr.live_provider_config()}",
        )
        # provision() must install it OVER the copied repo config. Assert it with a
        # config that is NOT the scripted one: handing provision() the scripted
        # file and checking the output matches would pass even if the copy never
        # happened and the repo config was left in place.
        live_src = scratch() / "live-providers.toml"
        live_src.write_text(
            'config_version = 1\ndefault_instance = "probe"\n\n[agent]\n'
            'model = "probe/one"\n\n[[instance]]\nid = "probe"\nprovider = "probe"\n'
            'protocol = "openrouter"\nendpoint = "https://example.invalid/v1"\n'
            'credential_ref = "env://PROBE_KEY"\nmodel = "probe/one"\n',
            encoding="utf-8",
        )
        live_ws = scratch()
        rr.provision(live_ws, repo, session, rr.DEFAULT_SCENARIO, index, live_src)
        installed = (live_ws / "config" / "providers.toml").read_text(encoding="utf-8")
        scripted_marker = 'provider = "scripted"'
        probe_marker = 'provider = "probe"'
        check(
            "provision(..., live) installs that config OVER the repo's scripted one",
            installed == live_src.read_text(encoding="utf-8")
            and scripted_marker not in installed
            and probe_marker in installed,
            f"installed {len(installed)} chars; still names scripted={scripted_marker in installed}, "
            f"names probe={probe_marker in installed}, "
            f"byte-identical to the source={installed == live_src.read_text(encoding='utf-8')} -- "
            f"a copy that did not overwrite would leave the scripted provider in place",
        )
        check(
            "the credential stays a REFERENCE in the installed config, never a value",
            "env://PROBE_KEY" in installed and "credential_ref" in installed,
            "the path is the only thing this switch carries; the secret lives in the env it names",
        )
        check(
            "the live config is a file, and the default path still yields the scripted one",
            rr.live_provider_config().is_file()
            and 'provider = "scripted"' in (ws / "config" / "providers.toml").read_text(encoding="utf-8"),
            "provision() with no live config leaves config/providers.toml untouched",
        )
        os.environ[rr.PROVIDER_CONFIG_ENV] = str(ws / "does-not-exist.toml")
        raised = ""
        try:
            rr.provision(scratch(), repo, session, rr.DEFAULT_SCENARIO, index, rr.live_provider_config())
        except FileNotFoundError as exc:
            raised = str(exc)
        check(
            "a live config that does not exist REFUSES instead of silently falling back",
            "live provider config not found" in raised,
            f"raised FileNotFoundError: {raised[:80]!r}" if raised
            else "provision() accepted a missing live config -- that is a silent fallback to a "
                 "scripted score under a run that was labelled live",
        )
    finally:
        if saved_switch is None:
            os.environ.pop(rr.PROVIDER_CONFIG_ENV, None)
        else:
            os.environ[rr.PROVIDER_CONFIG_ENV] = saved_switch
    check(
        f"{rr.PROVIDER_CONFIG_ENV} is restored in the parent shell, not consumed",
        os.environ.get(rr.PROVIDER_CONFIG_ENV) == saved_switch,
        f"was {'set' if inherited_live else 'unset'}; now "
        f"{'set' if os.environ.get(rr.PROVIDER_CONFIG_ENV) else 'unset'} -- a guard that eats the "
        f"caller's environment breaks the live run that is next",
    )

    # -- 13: the benchmark-policy switch -------------------------------------
    # Same two directions as the provider switch, because the failure this closes
    # is the same one: a switch that is asserted to exist but never exercised
    # would let a benchmark policy leak into these workspaces and void every check
    # above without failing a single one.
    print("\nthe benchmark-policy switch")
    saved_policy_switch = os.environ.get(rr.POLICY_CONFIG_ENV)
    try:
        os.environ.pop(rr.POLICY_CONFIG_ENV, None)
        check(
            f"benchmark_policy_config() is None when {rr.POLICY_CONFIG_ENV} is unset",
            rr.benchmark_policy_config() is None,
            "the default is the shipped config/policy.toml, so an offline guard runs the policy a user would",
        )
        os.environ[rr.POLICY_CONFIG_ENV] = "   "
        check(
            "a blank policy value is treated as unset",
            rr.benchmark_policy_config() is None,
            f"got {rr.benchmark_policy_config()!r} -- same shell-expansion case as the provider switch",
        )

        # The real file the benchmark ships. Asserted on its PARSED content below,
        # not here: this header comment of the policy file explains that the
        # shipped policy asks, so a substring search here reads its own
        # documentation and calls a correct file wrong.
        bench_policy = repo / "config" / "policy.bench.toml"
        shipped = (repo / "config" / "policy.toml").read_text(encoding="utf-8")
        bench_text = bench_policy.read_text(encoding="utf-8") if bench_policy.is_file() else ""
        check(
            "the benchmark policy file the run identity names actually exists",
            bench_policy.is_file(),
            f"{bench_policy} -- the identity records this path and its sha256, so a missing file "
            f"means the recorded digest belongs to nothing",
        )
        # Everything below asserts on PARSED values, never on raw text.
        #
        # This file's own header comment explains that the shipped policy sets
        # `default_mutation = "ASK"` -- and a substring search over the file then
        # finds that sentence and reports the benchmark policy as still asking.
        # That is not a hypothetical: the first version of this check did exactly
        # that and went red on a correct file. Comments are not configuration, and
        # the runtime never sees them -- serde reads the parsed TOML, so a check
        # that greps bytes is checking something the runtime does not check.
        try:
            import tomllib  # noqa: PLC0415

            parsed_bench = tomllib.loads(bench_text)
            parsed_shipped = tomllib.loads(shipped)
        except Exception as exc:  # noqa: BLE001 - any parse failure is the finding
            parsed_bench = parsed_shipped = None
            check(
                "both policy files parse as TOML",
                False,
                f"{type(exc).__name__}: {exc}",
            )

        if parsed_bench is not None and parsed_shipped is not None:
            # `PolicyConfig` is `#[serde(deny_unknown_fields)]`, so a key the
            # struct does not have makes the WHOLE file fail to load -- which
            # refuses every task at provision time, on a paid run, thirty times
            # over. Compared against the shipped file's keys so the check goes
            # stale only if the struct changes, and then says so.
            unknown = sorted(set(parsed_bench) - set(parsed_shipped))
            check(
                "every top-level key in the benchmark policy is one the shipped file also uses",
                not unknown,
                f"unknown keys={unknown or 'none'}; benchmark={sorted(parsed_bench)} -- an "
                f"unrecognised key is REFUSED by deny_unknown_fields, so this would break every task",
            )
            check(
                "the benchmark policy parses into the shape the runtime expects",
                parsed_bench.get("version") == 1
                and parsed_bench.get("default_mutation") == "ALLOW"
                and isinstance(parsed_bench.get("rules"), list),
                f"version={parsed_bench.get('version')}, "
                f"default_mutation={parsed_bench.get('default_mutation')!r}, "
                f"{len(parsed_bench.get('rules') or [])} rule(s)",
            )
            check(
                "the shipped policy still sets default_mutation = ASK -- not loosened here",
                parsed_shipped.get("default_mutation") == "ASK",
                f"shipped default_mutation={parsed_shipped.get('default_mutation')!r} -- this is "
                f"what a real user runs with; relaxing it for a benchmark relaxes it for everyone",
            )
            hard_denies = (
                "hard_deny_outside_workspace",
                "hard_deny_sandbox_unavailable",
            )
            lost = [k for k in hard_denies if parsed_bench.get(k) is not parsed_shipped.get(k)]
            check(
                "every hard deny is preserved, by parsed value rather than by text",
                not lost and parsed_bench.get("default_external") == "DENY",
                f"hard denies shipped={ {k: parsed_shipped.get(k) for k in hard_denies} }, "
                f"benchmark={ {k: parsed_bench.get(k) for k in hard_denies} }, "
                f"default_external={parsed_bench.get('default_external')!r} -- an unattended run "
                f"is not a reason to relax these",
            )
            # The `ask.process` rule was REMOVED rather than rewritten, because a
            # rule named `ask.process` that decides ALLOW is a lie in a file
            # readers trust. Asserting its absence keeps a later edit from
            # "restoring" it and silently re-asking for every process call.
            rule_ids = {r.get("rule_id") for r in parsed_bench.get("rules") or []}
            check(
                "no rule named ask.process survives to permit what it says it asks",
                "ask.process" not in rule_ids,
                f"rule_ids={sorted(x for x in rule_ids if x)} -- the decision it made is now the "
                f"default_mutation above, which is where a rule matching nothing belongs",
            )

        os.environ[rr.POLICY_CONFIG_ENV] = str(bench_policy)
        check(
            "a real path selects that file for provision() to install",
            rr.benchmark_policy_config() == bench_policy,
            f"benchmark_policy_config()={rr.benchmark_policy_config()}",
        )
        pol_ws = scratch()
        rr.provision(pol_ws, repo, session, rr.DEFAULT_SCENARIO, index, None, bench_policy)
        installed_policy = (pol_ws / "config" / "policy.toml").read_text(encoding="utf-8")
        # Compared on PARSED content, not on bytes and not on a substring. Byte
        # equality would pass even if the copy silently failed and the shipped
        # policy happened to be byte-identical, and a substring test finds the
        # benchmark file's own comment explaining that the SHIPPED policy asks.
        try:
            import tomllib  # noqa: PLC0415

            parsed_installed = tomllib.loads(installed_policy)
        except Exception:  # noqa: BLE001
            parsed_installed = None
        check(
            "provision(..., policy) installs the BENCHMARK policy, over the shipped one",
            parsed_installed is not None
            and parsed_installed.get("default_mutation") == "ALLOW"
            and installed_policy == bench_text,
            f"installed default_mutation="
            f"{(parsed_installed or {}).get('default_mutation')!r} (shipped says "
            f"{(parsed_shipped or {}).get('default_mutation')!r}); byte-identical to the source="
            f"{installed_policy == bench_text} -- a copy that did not overwrite would leave the "
            f"shipped policy in force under a run labelled benchmark-policy",
        )
        default_ws = scratch()
        rr.provision(default_ws, repo, session, rr.DEFAULT_SCENARIO, index)
        default_policy = (default_ws / "config" / "policy.toml").read_text(encoding="utf-8")
        check(
            "...and provision() with NO policy leaves the shipped policy in force",
            default_policy == shipped
            and (parsed_shipped or {}).get("default_mutation") == "ASK",
            f"byte-identical to config/policy.toml={default_policy == shipped}; "
            f"default_mutation={(parsed_shipped or {}).get('default_mutation')!r} -- the override "
            f"is opt-in, so nothing outside a benchmark run inherits it",
        )
        os.environ[rr.POLICY_CONFIG_ENV] = str(ws / "does-not-exist.toml")
        raised_policy = ""
        try:
            rr.provision(
                scratch(), repo, session, rr.DEFAULT_SCENARIO, index, None,
                rr.benchmark_policy_config(),
            )
        except FileNotFoundError as exc:
            raised_policy = str(exc)
        check(
            "a benchmark policy that does not exist REFUSES instead of falling back",
            "benchmark policy not found" in raised_policy,
            f"raised: {raised_policy[:80]!r}" if raised_policy
            else "provision() accepted a missing policy -- a silent fallback to the shipped "
                 "policy under a run that was labelled benchmark-policy",
        )
    finally:
        if saved_policy_switch is None:
            os.environ.pop(rr.POLICY_CONFIG_ENV, None)
        else:
            os.environ[rr.POLICY_CONFIG_ENV] = saved_policy_switch
    check(
        f"{rr.POLICY_CONFIG_ENV} is restored in the parent shell, not consumed",
        os.environ.get(rr.POLICY_CONFIG_ENV) == saved_policy_switch,
        f"was {'set' if saved_policy_switch else 'unset'}; now "
        f"{'set' if os.environ.get(rr.POLICY_CONFIG_ENV) else 'unset'} -- consuming it would break "
        f"the very benchmark run this switch exists for",
    )

    # -- the flag that decides whether any of this may be quoted ------------
    # `is_model_measurement` used to be a hardcoded True at runtime_runner.py
    # and it was FALSE for every run this runner can make: config/providers.toml
    # ships `agent.model = "scripted/main"` with `provider = "scripted"`, a
    # provider that replays a canned string. Claiming otherwise is precisely the
    # failure run_bench.py:1994-2012 exists to prevent -- a reader who trusts
    # the flag would quote a scripted replay as evidence about a model.
    #
    # Asserted on the REAL provisioned workspace, because that is the config
    # `wind` actually opened, and asserted in both directions below so the check
    # cannot pass on an unconditional `False` either.
    is_model, provider_note = rr.provider_measured_a_model(ws_ok)
    check(
        "the emitted flag is False for the scripted provider this repo ships",
        is_model is False and "scripted" in provider_note,
        f"is_model_measurement={is_model}; note={provider_note[:90]}",
    )
    # The line above would ALSO pass if the function simply failed to parse the
    # config and returned False anyway -- it did, until the `id` vs `model`
    # match was fixed. So assert the REASON names a provider, not an absence.
    check(
        "the False verdict is reached by RECOGNISING scripted, not by failing to parse",
        "UNDECIDED" not in provider_note and "provider='scripted'" in provider_note,
        f"note={provider_note[:110]!r} -- 'UNDECIDED' would mean the config shape changed",
    )
    # And prove the two failure modes are genuinely distinguished.
    undecided_cfg = scratch()
    (undecided_cfg / "config").mkdir(parents=True, exist_ok=True)
    (undecided_cfg / "config" / "providers.toml").write_text(
        'config_version = 1\n\n[agent]\nmodel = "mystery/one"\n\n'
        '[[instance]]\nid = "other"\nprovider = "scripted"\nmodel = "scripted/x"\n',
        encoding="utf-8",
    )
    undecided_flag, undecided_note = rr.provider_measured_a_model(undecided_cfg)
    check(
        "an UNRESOLVABLE config is reported as UNDECIDED, distinct from 'it was scripted'",
        undecided_flag is False and "UNDECIDED" in undecided_note,
        f"note={undecided_note[:100]!r}",
    )
    check(
        "the real run's verdict carries the DERIVED flag, not a hardcoded True",
        end_to_end.get("is_model_measurement") is False
        and isinstance(end_to_end.get("provider_note"), str),
        f"emitted is_model_measurement={end_to_end.get('is_model_measurement')!r}; "
        f"provider_note={str(end_to_end.get('provider_note'))[:70]!r}",
    )
    # The other direction: a config naming a real provider must yield True, or
    # the fix is just "always False" and it would suppress honest measurements
    # as surely as the old bug inflated them.
    live_cfg = scratch()
    (live_cfg / "config").mkdir(parents=True, exist_ok=True)
    (live_cfg / "config" / "providers.toml").write_text(
        'config_version = 1\n\n[agent]\nmodel = "openrouter/x"\n\n'
        '[[instance]]\nid = "x"\nprovider = "openrouter"\nprotocol = "openai"\n'
        'model = "openrouter/x"\nscenario = "text-basic"\n',
        encoding="utf-8",
    )
    live_flag, live_note = rr.provider_measured_a_model(live_cfg)
    check(
        "a config naming a REAL provider yields True (the fix is not 'always False')",
        live_flag is True and "openrouter" in live_note,
        f"is_model_measurement={live_flag}; note={live_note[:80]}",
    )
    # Fail-closed: an unreadable config is not evidence of a model.
    missing_cfg = scratch()
    missing_flag, missing_note = rr.provider_measured_a_model(missing_cfg)
    check(
        "an ABSENT provider config yields False, not an optimistic True",
        missing_flag is False and "unreadable" in missing_note,
        f"note={missing_note[:80]}",
    )
    # And the shipped repo config itself, read straight off disk.
    repo_flag, repo_note = rr.provider_measured_a_model(repo)
    check(
        "the repository's own config/providers.toml says scripted, so it is NOT a model",
        repo_flag is False and "scripted" in repo_note,
        f"note={repo_note[:90]}",
    )

    after = digest(RUN_BENCH)
    check(
        "run_bench.py is byte-identical to its state before this suite ran",
        before == after,
        f"sha256 {before[:16]}... unchanged" if before == after else f"{before[:16]} != {after[:16]}",
    )

    print()
    for workspace in WORKSPACES:
        rr.cleanup(workspace)
    if FAILURES:
        print(f"FAILED: {len(FAILURES)} check(s) -- " + "; ".join(FAILURES))
        return 1
    print("ok: the runtime runner drives the real binary, reads the answer out of the")
    print("    runtime's own state store, and refuses every non-measurement.")
    print("    NOTE: this proves the INSTRUMENT works. It cannot produce a capability")
    print("          score -- the scripted provider answers the same string to every")
    print("          prompt, so every graded run above fails BY CONSTRUCTION.")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    finally:
        for workspace in WORKSPACES:
            shutil.rmtree(workspace, ignore_errors=True)