#!/usr/bin/env python3
"""Classify the Windows sandbox capability from a real cargo test transcript.

WHY THIS FILE EXISTS
--------------------
The CI job `ci-sandbox-capability` used to decide the sandbox verdict by
grepping its own log for one string: no `POLICY_DENIED` meant "available",
any `POLICY_DENIED` meant "sandbox unavailable". Both readings are wrong, and
wrong in opposite directions:

* Absence of the marker was read as proof of availability. A build that failed,
  a cargo that never ran, a truncated log, an empty log, a run that selected
  zero tests, a run whose tests were disabled -- every one of those also lacks
  the marker, and every one of them was reported as a working sandbox.
* Presence of the marker was read as proof of unavailability. `POLICY_DENIED`
  (`core/kernel/wind-kernel/src/error.rs:175`) is the *generic* policy denial
  code. `hard.deny.outside_workspace`
  (`runtime/security/wind-security/src/policy/engine.rs:65`) is a different
  hard constraint than sandbox provisioning. Neither says anything about whether
  this host can confine a process, so a red job was reported as a host that
  lacks AppContainer.

So this file does not grep for a verdict string at all. It reads the transcript
of one real command:

    cargo test -p wind-adapters --locked --test windows_sandbox -- --test-threads=1

and reports AVAILABLE only when all six named confinement tests in
`infrastructure/adapters/wind-adapters/tests/windows_sandbox.rs` are individually
reported `ok`, the transcript carries a complete `test result:` line with zero
failures, and cargo exited 0. Everything else -- missing log, empty log,
malformed transcript, incomplete transcript, crashed run, zero selected tests, a
nonzero exit, a required test that is missing/ignored/failed -- is UNKNOWN, and
the process exits non-zero. A generic denial marker makes the verdict REFUSED:
the run was denied for a reason that does not answer the sandbox question.
UNAVAILABLE is reserved for a marker that names the sandbox specifically, and it
still keeps the failed evidence and exits non-zero, so a host that cannot
confine a process is never reported as a green capability.

WHAT "COMPLETE" MEANS HERE
--------------------------
The six required tests are the only thing that proves the capability, so the
classifier insists on per-test `... ok` lines, not on aggregate counts: a
transcript can report `ok` while a required test was never listed at all. The
`appcontainer_profile_reuse_survives_concurrent_processes` test re-executes the
test binary 12 times (`tests/windows_sandbox.rs:287-302`) with inherited stderr,
so a genuine transcript contains extra `running 1 test` and `test result: ok. 1
passed` lines from the children. Those are counted, not treated as a second
suite, and the helper `appcontainer_child_launch` may appear both as `ignored`
(parent) and `ok` (children) -- it is the one ignored test allowed.

Stdlib only, no cargo, no network: it classifies a log that already exists.

Run: python scripts/check-sandbox-evidence.py --log LOG --exit-code N --out JSON
                                     [--summary MD]
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import re
import sys
from typing import Any

SCHEMA_VERSION = 1
CAPABILITY = "windows_appcontainer_sandbox"
CAPABILITY_SOURCE = "infrastructure/adapters/wind-adapters/tests/windows_sandbox.rs"
COMMAND = "cargo test -p wind-adapters --locked --test windows_sandbox -- --test-threads=1"

AVAILABLE = "AVAILABLE"
UNAVAILABLE = "UNAVAILABLE"
REFUSED = "REFUSED"
UNKNOWN = "UNKNOWN"

# (regex, source file:line, quoted exact text). Every entry except the last is
# quoted from a product file this repository contains; the last one was seen in
# a real transcript and its product source was not located, so it says so
# instead of inventing a citation. `scripts/test-sandbox-evidence.py` re-reads
# the Rust sources and fails if any cited file has moved.
SANDBOX_UNAVAILABLE_MARKERS: tuple[tuple[str, str, str], ...] = (
    (
        r"\bSANDBOX_UNAVAILABLE\b",
        "core/kernel/wind-kernel/src/error.rs:179",
        "SANDBOX_UNAVAILABLE",
    ),
    (
        r"sandbox\.not_enforced",
        "core/kernel/wind-kernel/src/error.rs:323",
        "sandbox.not_enforced",
    ),
    (
        r"hard\.deny\.sandbox_unavailable",
        "runtime/security/wind-security/src/policy/engine.rs:83",
        "hard.deny.sandbox_unavailable",
    ),
    (
        r"is unavailable for this operation",
        "runtime/security/wind-security/src/policy/engine.rs:85",
        "sandbox profile {profile} is unavailable for this operation; ...",
    ),
    (
        r"process isolation is required but AppContainer is unavailable",
        "runtime/security/wind-security/src/sandbox/preflight.rs:247",
        "process isolation is required but AppContainer is unavailable",
    ),
    (
        r"network isolation is required but unavailable on this host",
        "runtime/security/wind-security/src/sandbox/preflight.rs:235",
        "network isolation is required but unavailable on this host",
    ),
    (
        r"OS network isolation is unavailable on this host",
        "runtime/security/wind-security/src/sandbox/preflight.rs:195",
        "OS network isolation is unavailable on this host",
    ),
    (
        r"sandbox profile [a-z-]+ is unsupported: ",
        "runtime/security/wind-security/src/sandbox/error.rs:7",
        "sandbox profile {profile} is unsupported: {reason}",
    ),
    (
        r"sandbox profile unsupported: ",
        "infrastructure/platform/wind-platform/src/error.rs:17",
        "sandbox profile unsupported: {0}",
    ),
    (
        r"AppContainer profile \S+ is unavailable \(create hr=",
        "infrastructure/platform/wind-platform/src/os/windows/sandbox.rs:137",
        "AppContainer profile {name} is unavailable (create hr=..., derive hr=...)",
    ),
    (
        r"cannot derive the AppContainer SID",
        "infrastructure/platform/wind-platform/src/os/windows/sandbox.rs:85",
        "cannot derive the AppContainer SID for {name} (hr=...)",
    ),
    (
        r"sandbox profile \S+ is unavailable",
        "unverified-source-observed-in-transcript",
        "sandbox profile workspace-write is unavailable",
    ),
)

# Generic denials. These answer a different question than "can this host confine
# a process", so they can neither produce AVAILABLE nor UNAVAILABLE.
DENIAL_MARKERS: tuple[tuple[str, str, str], ...] = (
    (
        r"\bPOLICY_DENIED\b",
        "core/kernel/wind-kernel/src/error.rs:175",
        "POLICY_DENIED",
    ),
    (
        r"\bpolicy\.denied\b",
        "core/kernel/wind-kernel/src/error.rs:321",
        "policy.denied",
    ),
    (
        r"hard\.deny\.outside_workspace",
        "runtime/security/wind-security/src/policy/engine.rs:65",
        "hard.deny.outside_workspace",
    ),
    (
        r"outside the workspace scope",
        "runtime/security/wind-security/src/policy/engine.rs:68",
        "operation describes resources outside the workspace scope (...)",
    ),
    (
        r"\bPATH_OUTSIDE_WORKSPACE\b",
        "core/kernel/wind-kernel/src/error.rs:174",
        "PATH_OUTSIDE_WORKSPACE",
    ),
    (
        r"\bAPPROVAL_(?:DENIED|EXPIRED|MISMATCH)\b",
        "core/kernel/wind-kernel/src/error.rs:176-178",
        "APPROVAL_DENIED / APPROVAL_EXPIRED / APPROVAL_MISMATCH",
    ),
)

# The run never got as far as measuring the capability.
BUILD_FAILURE_MARKERS: tuple[tuple[str, str, str], ...] = (
    (r"could not compile", "cargo", "error: could not compile `wind-adapters`"),
    (r"no test target named", "cargo", "error: no test target named `windows_sandbox`"),
    (r"error\[E\d+\]", "rustc", "error[E0433]: failed to resolve: use of undeclared crate"),
    (r"failed to run custom build command", "cargo", "error: failed to run custom build command"),
    (r"error: linker", "rustc/linker", "error: linker `link.exe` not found"),
)

# The six real confinement tests, with the line each `fn` starts on. A
# transcript that does not name all six and report each one `ok` has not
# measured the capability.
REQUIRED_TESTS: tuple[tuple[str, int], ...] = (
    ("appcontainer_confines_writes_to_the_workspace", 98),
    ("read_only_profile_denies_workspace_writes", 131),
    ("appcontainer_denies_network_egress", 156),
    ("appcontainer_token_has_no_network_capability_sids", 184),
    ("sandbox_plan_never_falls_back_to_unrestricted", 241),
    ("appcontainer_profile_reuse_survives_concurrent_processes", 282),
)

# `#[ignore = "helper invoked only by ..."]` at tests/windows_sandbox.rs:313.
# One ignored test is allowed, and this is the one.
ALLOWED_IGNORED: tuple[tuple[str, int], ...] = (("appcontainer_child_launch", 314),)

RESULT_RE = re.compile(
    r"test result:\s*(?P<status>ok|FAILED)\.\s*"
    r"(?P<passed>\d+)\s+passed;\s*"
    r"(?P<failed>\d+)\s+failed;\s*"
    r"(?P<ignored>\d+)\s+ignored"
    r"(?:;\s*(?P<measured>\d+)\s+measured)?"
    r"(?:;\s*(?P<filtered>\d+)\s+filtered out)?"
)
RUNNING_RE = re.compile(r"^running (?P<count>\d+) tests?\s*$", re.MULTILINE)
TEST_LINE_RE = re.compile(
    r"^test (?P<name>\S+) \.\.\. (?P<outcome>ok|FAILED|ignored)(?P<tail>.*)$",
    re.MULTILINE,
)
FAILURES_HEADER = "failures:"


def required_test_names() -> list[str]:
    return [name for name, _ in REQUIRED_TESTS]


def allowed_ignored_names() -> list[str]:
    return [name for name, _ in ALLOWED_IGNORED]


def scan_markers(text: str, markers: tuple[tuple[str, str, str], ...]) -> list[dict[str, Any]]:
    """Return every marker present in `text`, with where it is defined."""
    found: list[dict[str, Any]] = []
    for pattern, source, quoted in markers:
        hits = len(re.findall(pattern, text))
        if hits:
            found.append({"marker": quoted, "source": source, "occurrences": hits})
    return found


def parse_failures_block(text: str) -> list[str]:
    """libtest lists failed test names indented under a `failures:` header.

    The blank line after the header is part of libtest's real output, so blank
    lines are skipped rather than treated as the end of the list. A non-blank
    line that is not indented ends it -- which is also what stops the captured
    `---- <name> stdout ----` section above the name list from being harvested.
    """
    names: list[str] = []
    lines = text.splitlines()
    for index, line in enumerate(lines):
        if line.strip() != FAILURES_HEADER:
            continue
        collected = False
        for candidate in lines[index + 1 :]:
            if not candidate.strip():
                if collected:
                    # libtest closes the name list with a blank line.
                    break
                continue
            if candidate.startswith("    "):
                names.append(candidate.strip())
                collected = True
            else:
                break
    return names


def classify(text: str | None, exit_code: int | None, log_meta: dict[str, Any]) -> dict[str, Any]:
    """Return the evidence report. Never raises on bad input; never says AVAILABLE."""
    checks: list[dict[str, Any]] = []

    def check(name: str, ok: bool, detail: str) -> bool:
        checks.append({"name": name, "ok": bool(ok), "detail": detail})
        return bool(ok)

    body = text or ""
    results = [
        {
            "status": match.group("status"),
            "passed": int(match.group("passed")),
            "failed": int(match.group("failed")),
            "ignored": int(match.group("ignored")),
            "measured": int(match.group("measured") or 0),
            "filtered_out": int(match.group("filtered") or 0),
        }
        for match in RESULT_RE.finditer(body)
    ]
    running = [int(match.group("count")) for match in RUNNING_RE.finditer(body)]
    outcomes: dict[str, set[str]] = {}
    for match in TEST_LINE_RE.finditer(body):
        outcomes.setdefault(match.group("name"), set()).add(match.group("outcome"))
    failures_block = parse_failures_block(body)

    denied = scan_markers(body, DENIAL_MARKERS)
    unavailable = scan_markers(body, SANDBOX_UNAVAILABLE_MARKERS)
    build_failures = scan_markers(body, BUILD_FAILURE_MARKERS)

    required = required_test_names()
    allowed_ignored = set(allowed_ignored_names())
    required_passed = [name for name in required if "ok" in outcomes.get(name, set())]
    required_missing = [name for name in required if not outcomes.get(name)]
    required_failed = [
        name for name in required if "FAILED" in outcomes.get(name, set())
    ]
    required_ignored = [
        name for name in required if "ignored" in outcomes.get(name, set())
    ]
    ignored_tests = sorted(name for name, seen in outcomes.items() if "ignored" in seen)
    unexpected_ignored = [name for name in ignored_tests if name not in allowed_ignored]

    total_passed = sum(row["passed"] for row in results)
    total_failed = sum(row["failed"] for row in results)
    failed_result_lines = [row for row in results if row["status"] != "ok" or row["failed"] > 0]
    last_result = results[-1] if results else None

    log_present = bool(log_meta.get("present"))
    log_non_empty = log_present and bool(body.strip())
    exit_known = exit_code is not None
    exit_zero = exit_code == 0

    check("log_present", log_present, log_meta.get("read_error") or "log was read")
    check("log_non_empty", log_non_empty, f"{len(body)} character(s) in the transcript")
    check("exit_code_known", exit_known, f"cargo exit code: {exit_code}")
    check("exit_code_zero", exit_zero, f"cargo exit code: {exit_code}")
    check(
        "cargo_completed",
        bool(results),
        f"{len(results)} `test result:` line(s); a run that produced none never reported a result",
    )
    check(
        "no_failed_result_line",
        bool(results) and not failed_result_lines,
        f"{len(failed_result_lines)} result line(s) reported FAILED or a nonzero failure count",
    )
    check(
        "required_tests_selected",
        any(count >= len(required) for count in running)
        and last_result is not None
        and last_result["passed"] >= len(required),
        f"running counts {running or 'none'}; last result passed="
        f"{last_result['passed'] if last_result else 'none'}",
    )
    check(
        "required_tests_passed",
        not required_missing and not required_failed and not required_ignored,
        f"passed {len(required_passed)}/{len(required)}; missing={required_missing}; "
        f"failed={required_failed}; ignored={required_ignored}",
    )
    check(
        "only_helper_ignored",
        not unexpected_ignored,
        f"ignored={ignored_tests or 'none'}; allowed={sorted(allowed_ignored)}; "
        f"unexpected={unexpected_ignored}",
    )
    check(
        "no_policy_denial_marker",
        not denied,
        "denial markers: "
        + (", ".join(f"{item['marker']} ({item['source']})" for item in denied) or "none"),
    )
    check(
        "no_sandbox_unavailable_marker",
        not unavailable,
        "sandbox-unavailable markers: "
        + (", ".join(item["marker"] for item in unavailable) or "none"),
    )
    check(
        "no_build_failure_marker",
        not build_failures,
        "build markers: " + (", ".join(item["marker"] for item in build_failures) or "none"),
    )

    available = all(entry["ok"] for entry in checks)
    failure_evidence = {
        "exit_code": exit_code,
        "result_lines": results,
        "failed_tests": sorted({*required_failed, *failures_block}),
        "unexpected_ignored": unexpected_ignored,
        "required_missing": required_missing,
    }
    has_failure_evidence = (
        (not exit_zero) or total_failed > 0 or bool(required_failed) or bool(failures_block)
    )

    reason_codes: list[str] = []
    if not log_present:
        reason_codes.append("log_missing")
    elif not log_non_empty:
        reason_codes.append("log_empty")
    if not results:
        reason_codes.append("no_test_result_line")
    if total_failed > 0 or failed_result_lines:
        reason_codes.append("tests_failed")
    if running and max(running) < len(required):
        reason_codes.append("required_tests_not_selected")
    if required_missing:
        reason_codes.append("required_test_missing")
    if required_failed:
        reason_codes.append("required_test_failed")
    if required_ignored:
        reason_codes.append("required_test_ignored")
    if unexpected_ignored:
        reason_codes.append("unexpected_ignored_test")
    if build_failures:
        reason_codes.append("cargo_build_failure")
    if not exit_known:
        reason_codes.append("exit_code_unknown")
    elif not exit_zero:
        reason_codes.append("cargo_exit_nonzero")

    if available:
        status = AVAILABLE
    elif denied:
        # A generic denial does not answer whether this host can confine a
        # process. It is not evidence of availability and not evidence of
        # sandbox unavailability either.
        status = REFUSED
        reason_codes.append("policy_denied_marker")
    elif unavailable and has_failure_evidence:
        status = UNAVAILABLE
        reason_codes.append("sandbox_unavailable_marker")
    else:
        status = UNKNOWN
        if unavailable:
            reason_codes.append("sandbox_marker_without_failure")
        reason_codes.append("capability_not_established")

    return {
        "schema_version": SCHEMA_VERSION,
        "capability": CAPABILITY,
        "capability_source": CAPABILITY_SOURCE,
        "command": COMMAND,
        "status": status,
        "available": status == AVAILABLE,
        "reason_codes": sorted(set(reason_codes)),
        "log": log_meta,
        "exit_code": exit_code,
        "required_tests": required,
        "allowed_ignored_tests": sorted(allowed_ignored),
        "observed": {
            "required_passed": required_passed,
            "required_missing": required_missing,
            "required_failed": required_failed,
            "required_ignored": required_ignored,
            "ignored_tests": ignored_tests,
            "unexpected_ignored": unexpected_ignored,
            "failures_block": failures_block,
            "running_counts": running,
            "result_lines": results,
            "last_result_line": last_result,
            "total_passed": total_passed,
            "total_failed": total_failed,
        },
        "markers": {
            "policy_denied": denied,
            "sandbox_unavailable": unavailable,
            "build_failure": build_failures,
        },
        "failure_evidence": failure_evidence,
        "checks": checks,
        "classifier_exit_code": 0 if status == AVAILABLE else 1,
        "notes": [
            "AVAILABLE requires every named confinement test to be reported ok, a "
            "complete result line with zero failures, and cargo exit code 0.",
            "This classifier reports only what the captured transcript contains; it "
            "claims nothing about any run it was not given.",
        ],
    }


def render_summary(report: dict[str, Any]) -> str:
    log = report["log"]
    lines = [
        "## Sandbox capability (P0.8)",
        "",
        f"**status: {report['status']}** (classifier exit code {report['classifier_exit_code']})",
        "",
        f"- command: `{report['command']}`",
        f"- log: `{log['path']}`"
        + (
            f" (sha256 `{log['sha256']}`, {log['bytes']} bytes)"
            if log.get("present")
            else " (**not readable**)"
        ),
        f"- cargo exit code: {report['exit_code']}",
        f"- required tests passed: {len(report['observed']['required_passed'])}"
        f"/{len(report['required_tests'])}",
        f"- ignored: {', '.join(report['observed']['ignored_tests']) or 'none'}",
        "- reasons: " + (", ".join(f"`{code}`" for code in report["reason_codes"]) or "none"),
        "",
    ]
    failed_checks = [entry for entry in report["checks"] if not entry["ok"]]
    if failed_checks:
        lines.append("Failed checks:")
        lines.append("")
        for entry in failed_checks:
            lines.append(f"- `{entry['name']}`: {entry['detail']}")
        lines.append("")
    if report["status"] != AVAILABLE:
        lines.append(
            "The classifier exits non-zero unless every named confinement test is "
            "reported passed with cargo exit code 0, so this job cannot turn a "
            "failed run green."
        )
    return "\n".join(lines) + "\n"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--log", required=True, type=pathlib.Path, help="cargo test transcript")
    parser.add_argument(
        "--exit-code",
        required=True,
        type=int,
        dest="exit_code",
        help="exit code of the cargo command that produced --log",
    )
    parser.add_argument("--out", required=True, type=pathlib.Path, help="JSON evidence path")
    parser.add_argument("--summary", type=pathlib.Path, help="optional Markdown summary path")
    args = parser.parse_args(argv)

    text: str | None = None
    log_meta: dict[str, Any] = {
        "path": str(args.log),
        "present": False,
        "bytes": None,
        "sha256": None,
        "lines": None,
        "read_error": None,
    }
    try:
        raw = args.log.read_bytes()
    except OSError as error:
        log_meta["read_error"] = f"{type(error).__name__}: {error}"
    else:
        text = raw.decode("utf-8", errors="replace")
        log_meta["present"] = True
        log_meta["bytes"] = len(raw)
        log_meta["sha256"] = hashlib.sha256(raw).hexdigest()
        log_meta["lines"] = len(text.splitlines())

    report = classify(text, args.exit_code, log_meta)

    payload = json.dumps(report, indent=2, sort_keys=False) + "\n"
    try:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(payload, encoding="utf-8")
    except OSError as error:
        print(f"cannot write {args.out}: {error}", file=sys.stderr)
        return 2

    if args.summary is not None:
        try:
            args.summary.parent.mkdir(parents=True, exist_ok=True)
            args.summary.write_text(render_summary(report), encoding="utf-8")
        except OSError as error:
            print(f"cannot write {args.summary}: {error}", file=sys.stderr)
            return 2

    print(f"sandbox capability: {report['status']}")
    print(f"command: {report['command']}")
    print(f"cargo exit code: {report['exit_code']}")
    print(
        "required tests passed: "
        f"{len(report['observed']['required_passed'])}/{len(report['required_tests'])}"
    )
    for entry in report["checks"]:
        if not entry["ok"]:
            print(f"  FAILED {entry['name']}: {entry['detail']}")
    print(f"reasons: {', '.join(report['reason_codes']) or 'none'}")
    print(f"evidence: {args.out}")
    return int(report["classifier_exit_code"])


if __name__ == "__main__":
    sys.exit(main())