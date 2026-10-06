#!/usr/bin/env python3
"""Unit tests for scripts/check-sandbox-evidence.py.

Stdlib `unittest`, no cargo, no network: every transcript here is a fixture, so
the suite runs on any machine in under a second.

WHAT IS BEING PINNED DOWN
-------------------------
The classifier replaced a CI job that read its own log for one string. Two
failure directions have to stay impossible, so each has a test:

* false AVAILABLE -- a transcript that does not prove the capability must never
  come back AVAILABLE: empty log, missing log, no result line, zero selected
  tests, a partial run, a required test that is ignored or absent, a nonzero
  exit, a cargo build failure. `test_every_required_test_is_load_bearing` drops
  each of the six in turn, because a classifier that only requires five is one
  refactor away from the bug this file was written for.
* false UNAVAILABLE -- a generic `POLICY_DENIED` names a policy denial, not a
  host that cannot confine a process. `GenericDenialTests` pins REFUSED, which
  keeps the failure evidence and exits non-zero either way.

The transcripts are shaped like the real thing, including the 12 child runs
`appcontainer_profile_reuse_survives_concurrent_processes` spawns with inherited
stderr, so a classifier that cannot read interleaved output is caught here
rather than in CI.

Run: python scripts/test-sandbox-evidence.py
"""

from __future__ import annotations

import contextlib
import importlib.util
import io
import json
import pathlib
import sys
import tempfile
import unittest

REPO_ROOT = pathlib.Path(__file__).resolve().parents[1]
MODULE_PATH = pathlib.Path(__file__).with_name("check-sandbox-evidence.py")
RUST_SOURCE = REPO_ROOT / "infrastructure/adapters/wind-adapters/tests/windows_sandbox.rs"

_spec = importlib.util.spec_from_file_location("check_sandbox_evidence", MODULE_PATH)
assert _spec is not None and _spec.loader is not None, MODULE_PATH
classifier = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(classifier)

CARGO_PREAMBLE = """\
   Compiling wind-adapters v0.1.0 (D:\\code_ca_nhan\\WindAgent\\infrastructure\\adapters\\wind-adapters)
    Finished `test` profile [unoptimized + debuginfo] target(s) in 3m 21s
     Running tests\\windows_sandbox.rs (target\\debug\\deps\\windows_sandbox-9f2c1a9d4b7e0c35.exe)
"""

# One `running 1 test` block per child process: 12 of them, stderr inherited.
CHILD_BLOCK = """\
running 1 test
test appcontainer_child_launch ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.02s

"""

GREEN_RESULT = (
    "test result: ok. 6 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; "
    "finished in 47.31s\n"
)
GREEN_TEST_LINES = """\
test appcontainer_confines_writes_to_the_workspace ... ok
test read_only_profile_denies_workspace_writes ... ok
test appcontainer_child_launch ... ignored
test appcontainer_denies_network_egress ... ok
test appcontainer_token_has_no_network_capability_sids ... ok
test sandbox_plan_never_falls_back_to_unrestricted ... ok
test appcontainer_profile_reuse_survives_concurrent_processes ... ok
"""


def green_transcript(extra_lines: str = "", children: int = 1) -> str:
    """A real-shaped passing run of the six confinement tests."""
    return (
        CARGO_PREAMBLE
        + "running 7 tests\n"
        + GREEN_TEST_LINES
        + extra_lines
        + CHILD_BLOCK * children
        + "\n"
        + GREEN_RESULT
    )


def classify(text: str | None, exit_code: int | None):
    meta = {
        "path": "sandbox.log",
        "present": text is not None,
        "bytes": len(text) if text is not None else None,
        "sha256": None,
        "lines": len(text.splitlines()) if text is not None else None,
        "read_error": None if text is not None else "FileNotFoundError: no such log",
    }
    return classifier.classify(text, exit_code, meta)


def run_cli(log_text: str | None, exit_code: int) -> tuple[int, dict, str]:
    """Invoke the CLI on a fixture log. Returns (exit code, json, stdout).

    The JSON is read back inside the temporary directory, which also proves the
    classifier wrote it before returning.
    """
    stream = io.StringIO()
    with tempfile.TemporaryDirectory() as folder:
        root = pathlib.Path(folder)
        log = root / "sandbox.log"
        if log_text is not None:
            log.write_text(log_text, encoding="utf-8")
        out = root / "nested" / "sandbox-capability.json"
        with contextlib.redirect_stdout(stream):
            code = classifier.main(
                ["--log", str(log), "--exit-code", str(exit_code), "--out", str(out)]
            )
        payload = json.loads(out.read_text(encoding="utf-8"))
        return code, payload, stream.getvalue()


class SourcePinningTests(unittest.TestCase):
    """The required list is pinned to the Rust file, not to a copy of it."""

    def test_required_tests_exist_at_their_pinned_lines(self):
        lines = RUST_SOURCE.read_text(encoding="utf-8").splitlines()
        for name, line_number in classifier.REQUIRED_TESTS:
            with self.subTest(test=name):
                self.assertIn(f"fn {name}()", lines[line_number - 1])
        for name, line_number in classifier.ALLOWED_IGNORED:
            with self.subTest(ignored=name):
                self.assertIn(f"fn {name}()", lines[line_number - 1])
                window = lines[max(0, line_number - 4) : line_number]
                self.assertTrue(
                    any("#[ignore" in line for line in window),
                    f"{name} must really carry #[ignore]: {window}",
                )

    def test_there_are_exactly_six_required_tests(self):
        self.assertEqual(len(classifier.REQUIRED_TESTS), 6)
        self.assertEqual(len(set(classifier.required_test_names())), 6)

    def test_marker_citations_point_at_files_that_exist(self):
        for marker in classifier.SANDBOX_UNAVAILABLE_MARKERS + classifier.DENIAL_MARKERS:
            _, source, quoted = marker
            if "unverified" in source or ":" not in source:
                # Observed in a real transcript; the product source was not
                # located, so the classifier says so instead of inventing one.
                continue
            path_part = source.rsplit(":", 1)[0]
            with self.subTest(marker=quoted):
                self.assertTrue((REPO_ROOT / path_part).is_file(), source)


class AvailableTests(unittest.TestCase):
    def test_green_transcript_is_available(self):
        report = classify(green_transcript(), 0)
        self.assertEqual(report["status"], classifier.AVAILABLE)
        self.assertEqual(report["classifier_exit_code"], 0)
        self.assertEqual(report["reason_codes"], [])
        self.assertEqual(sorted(report["observed"]["required_passed"]), sorted(classifier.required_test_names()))
        self.assertEqual(report["observed"]["ignored_tests"], ["appcontainer_child_launch"])

    def test_twelve_interleaved_child_runs_still_classify_available(self):
        report = classify(green_transcript(children=12), 0)
        self.assertEqual(report["status"], classifier.AVAILABLE)
        self.assertGreater(len(report["observed"]["result_lines"]), 1)
        self.assertEqual(report["observed"]["last_result_line"]["passed"], 6)

    def test_only_the_helper_may_be_ignored(self):
        report = classify(green_transcript(), 0)
        self.assertEqual(report["observed"]["unexpected_ignored"], [])


class GenericDenialTests(unittest.TestCase):
    """POLICY_DENIED is not a statement about this host."""

    def test_generic_denial_in_a_green_run_is_refused_not_available(self):
        text = green_transcript(
            extra_lines="thread 'main' panicked at broker/decision.rs:9:\n"
            "POLICY_DENIED: capability denied by deny.process.unregistered\n"
        )
        report = classify(text, 0)
        self.assertEqual(report["status"], classifier.REFUSED)
        self.assertNotEqual(report["status"], classifier.AVAILABLE)
        self.assertIn("policy_denied_marker", report["reason_codes"])
        self.assertEqual(report["classifier_exit_code"], 1)

    def test_generic_denial_with_a_failed_test_is_refused_not_unavailable(self):
        text = (
            CARGO_PREAMBLE
            + "running 7 tests\n"
            + "test appcontainer_confines_writes_to_the_workspace ... ok\n"
            + "test appcontainer_denies_network_egress ... FAILED\n"
            + "\nfailures:\n\n    appcontainer_denies_network_egress\n\n"
            + "POLICY_DENIED: operation describes resources outside the workspace scope\n"
            + "test result: FAILED. 5 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; "
            "finished in 12.02s\n"
        )
        report = classify(text, 101)
        self.assertEqual(report["status"], classifier.REFUSED)
        self.assertNotEqual(report["status"], classifier.UNAVAILABLE)
        self.assertEqual(report["classifier_exit_code"], 1)
        self.assertIn("appcontainer_denies_network_egress", report["failure_evidence"]["failed_tests"])

    def test_outside_workspace_denial_is_refused(self):
        report = classify(green_transcript(extra_lines="hard.deny.outside_workspace\n"), 0)
        self.assertEqual(report["status"], classifier.REFUSED)


class NeverAvailableTests(unittest.TestCase):
    def test_empty_log_with_exit_zero_is_unknown(self):
        report = classify("", 0)
        self.assertEqual(report["status"], classifier.UNKNOWN)
        self.assertIn("log_empty", report["reason_codes"])
        self.assertEqual(report["classifier_exit_code"], 1)

    def test_whitespace_only_log_with_exit_zero_is_unknown(self):
        report = classify("\n\n   \n", 0)
        self.assertEqual(report["status"], classifier.UNKNOWN)

    def test_missing_log_is_unknown(self):
        report = classify(None, 0)
        self.assertEqual(report["status"], classifier.UNKNOWN)
        self.assertIn("log_missing", report["reason_codes"])

    def test_truncated_transcript_without_a_result_line_is_unknown(self):
        text = CARGO_PREAMBLE + "running 7 tests\n" + GREEN_TEST_LINES
        report = classify(text, 101)
        self.assertEqual(report["status"], classifier.UNKNOWN)
        self.assertIn("no_test_result_line", report["reason_codes"])

    def test_zero_selected_tests_with_exit_zero_is_unknown(self):
        text = (
            CARGO_PREAMBLE
            + "running 0 tests\n\n"
            + "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out; "
            "finished in 0.01s\n"
        )
        report = classify(text, 0)
        self.assertEqual(report["status"], classifier.UNKNOWN)
        self.assertIn("required_test_missing", report["reason_codes"])
        self.assertEqual(report["classifier_exit_code"], 1)

    def test_partial_run_missing_two_required_tests_is_unknown(self):
        text = (
            CARGO_PREAMBLE
            + "running 5 tests\n"
            + "test appcontainer_confines_writes_to_the_workspace ... ok\n"
            + "test read_only_profile_denies_workspace_writes ... ok\n"
            + "test appcontainer_child_launch ... ignored\n"
            + "test appcontainer_denies_network_egress ... ok\n"
            + "test appcontainer_token_has_no_network_capability_sids ... ok\n"
            + "\ntest result: ok. 4 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; "
            "finished in 9.02s\n"
        )
        report = classify(text, 0)
        self.assertEqual(report["status"], classifier.UNKNOWN)
        self.assertEqual(
            report["observed"]["required_missing"],
            [
                "sandbox_plan_never_falls_back_to_unrestricted",
                "appcontainer_profile_reuse_survives_concurrent_processes",
            ],
        )

    def test_required_test_disabled_as_ignored_is_unknown(self):
        text = green_transcript().replace(
            "test appcontainer_denies_network_egress ... ok",
            "test appcontainer_denies_network_egress ... ignored",
        )
        report = classify(text, 0)
        self.assertEqual(report["status"], classifier.UNKNOWN)
        self.assertEqual(report["observed"]["required_ignored"], ["appcontainer_denies_network_egress"])
        self.assertIn("required_test_ignored", report["reason_codes"])

    def test_required_test_filtered_out_is_unknown(self):
        text = green_transcript().replace(
            "test appcontainer_token_has_no_network_capability_sids ... ok\n", ""
        )
        report = classify(text, 0)
        self.assertEqual(report["status"], classifier.UNKNOWN)
        self.assertIn("appcontainer_token_has_no_network_capability_sids", report["observed"]["required_missing"])

    def test_nonzero_exit_with_every_test_passing_is_unknown(self):
        report = classify(green_transcript(), 101)
        self.assertEqual(report["status"], classifier.UNKNOWN)
        self.assertIn("cargo_exit_nonzero", report["reason_codes"])
        self.assertEqual(len(report["observed"]["required_passed"]), 6)

    def test_cargo_build_failure_is_unknown(self):
        text = (
            "   Compiling wind-adapters v0.1.0\n"
            "error[E0433]: failed to resolve: use of undeclared crate `tempfile`\n"
            "error: could not compile `wind-adapters` (lib test) due to 1 previous error\n"
        )
        report = classify(text, 101)
        self.assertEqual(report["status"], classifier.UNKNOWN)
        self.assertIn("cargo_build_failure", report["reason_codes"])
        self.assertEqual(report["observed"]["required_passed"], [])

    def test_unknown_test_target_is_unknown(self):
        text = "error: no test target named `windows_sandbox`\n"
        report = classify(text, 101)
        self.assertEqual(report["status"], classifier.UNKNOWN)

    def test_extra_ignored_test_is_unknown(self):
        text = green_transcript().replace(
            "test appcontainer_child_launch ... ignored",
            "test appcontainer_child_launch ... ignored\ntest some_other_helper ... ignored",
        )
        report = classify(text, 0)
        self.assertEqual(report["status"], classifier.UNKNOWN)
        self.assertEqual(report["observed"]["unexpected_ignored"], ["some_other_helper"])

    def test_every_required_test_is_load_bearing(self):
        for name in classifier.required_test_names():
            with self.subTest(dropped=name):
                text = "\n".join(
                    line
                    for line in green_transcript().splitlines()
                    if not line.startswith(f"test {name} ... ok")
                )
                report = classify(text, 0)
                self.assertNotEqual(report["status"], classifier.AVAILABLE)
                self.assertEqual(report["classifier_exit_code"], 1)


class UnavailableTests(unittest.TestCase):
    """A marker that names the sandbox may say UNAVAILABLE, but never green."""

    def test_preflight_marker_with_a_failed_test_is_unavailable_and_keeps_evidence(self):
        text = (
            CARGO_PREAMBLE
            + "running 7 tests\n"
            + "test appcontainer_confines_writes_to_the_workspace ... ok\n"
            + "test appcontainer_profile_reuse_survives_concurrent_processes ... FAILED\n"
            + "\n"
            + "---- appcontainer_profile_reuse_survives_concurrent_processes stdout ----\n"
            + "sandbox profile workspace-write is unavailable\n"
            + "\nfailures:\n\n"
            + "    appcontainer_profile_reuse_survives_concurrent_processes\n\n"
            + "test result: FAILED. 5 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; "
            "finished in 4.10s\n\nerror: test failed, to rerun pass `--test windows_sandbox`\n"
        )
        report = classify(text, 101)
        self.assertEqual(report["status"], classifier.UNAVAILABLE)
        self.assertEqual(report["classifier_exit_code"], 1)
        self.assertIn("sandbox_unavailable_marker", report["reason_codes"])
        self.assertEqual(
            report["failure_evidence"]["failed_tests"],
            ["appcontainer_profile_reuse_survives_concurrent_processes"],
        )
        self.assertEqual(report["failure_evidence"]["exit_code"], 101)
        self.assertEqual(report["failure_evidence"]["result_lines"][-1]["failed"], 1)

    def test_hard_deny_rule_id_is_unavailable(self):
        text = (
            CARGO_PREAMBLE
            + "running 7 tests\n"
            + "test read_only_profile_denies_workspace_writes ... FAILED\n"
            + "\nfailures:\n\n    read_only_profile_denies_workspace_writes\n\n"
            + "hard.deny.sandbox_unavailable: SANDBOX_UNAVAILABLE: sandbox profile "
            + "workspace-write is unavailable for this operation\n"
            + "test result: FAILED. 5 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; "
            "finished in 2.00s\n"
        )
        report = classify(text, 101)
        self.assertEqual(report["status"], classifier.UNAVAILABLE)
        sources = {item["source"] for item in report["markers"]["sandbox_unavailable"]}
        self.assertIn("runtime/security/wind-security/src/policy/engine.rs:83", sources)

    def test_appcontainer_provisioning_failure_is_unavailable(self):
        text = (
            CARGO_PREAMBLE
            + "running 7 tests\n"
            + "test appcontainer_confines_writes_to_the_workspace ... FAILED\n"
            + "\nfailures:\n\n    appcontainer_confines_writes_to_the_workspace\n\n"
            + "AppContainer profile WindAgent.Sandbox.0f1e2d3c4b5a69788 is unavailable "
            + "(create hr=0x80070005, derive hr=0x80070057)\n"
            + "test result: FAILED. 5 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; "
            "finished in 2.00s\n"
        )
        report = classify(text, 101)
        self.assertEqual(report["status"], classifier.UNAVAILABLE)

    def test_marker_in_an_otherwise_green_run_is_unknown_not_available(self):
        report = classify(green_transcript(extra_lines="process isolation is required but "
                                                     "AppContainer is unavailable\n"), 0)
        self.assertEqual(report["status"], classifier.UNKNOWN)
        self.assertIn("sandbox_marker_without_failure", report["reason_codes"])
        self.assertNotEqual(report["status"], classifier.AVAILABLE)


class CliTests(unittest.TestCase):
    def test_cli_exits_zero_only_for_available(self):
        code, payload, stdout = run_cli(green_transcript(), 0)
        self.assertEqual(code, 0)
        self.assertEqual(payload["status"], classifier.AVAILABLE)
        self.assertEqual(payload["classifier_exit_code"], 0)
        self.assertEqual(payload["command"], classifier.COMMAND)
        self.assertTrue(payload["log"]["present"])
        self.assertEqual(len(payload["log"]["sha256"]), 64)
        self.assertIn("sandbox capability: AVAILABLE", stdout)

    def test_cli_writes_evidence_and_exits_nonzero_for_empty_log(self):
        code, payload, stdout = run_cli("", 0)
        self.assertEqual(code, 1)
        self.assertEqual(payload["status"], classifier.UNKNOWN)
        self.assertIn("log_empty", payload["reason_codes"])
        self.assertIn("sandbox capability: UNKNOWN", stdout)

    def test_cli_writes_evidence_for_a_missing_log(self):
        code, payload, _ = run_cli(None, 0)
        self.assertEqual(code, 1)
        self.assertEqual(payload["status"], classifier.UNKNOWN)
        self.assertEqual(payload["log"]["present"], False)
        self.assertIn("FileNotFoundError", payload["log"]["read_error"])

    def test_rendered_summary_reports_the_real_status(self):
        _, payload, _ = run_cli(green_transcript(children=2), 0)
        summary = classifier.render_summary(payload)
        self.assertIn("**status: AVAILABLE**", summary)
        self.assertIn(classifier.COMMAND, summary)
        self.assertIn("6/6", summary)

        _, denied, _ = run_cli(green_transcript(extra_lines="POLICY_DENIED\n"), 0)
        refused = classifier.render_summary(denied)
        self.assertIn("**status: REFUSED**", refused)
        self.assertIn("`policy_denied_marker`", refused)
        self.assertIn("exits non-zero", refused)

    def test_classification_is_deterministic(self):
        first = classify(green_transcript(children=3), 0)
        second = classify(green_transcript(children=3), 0)
        self.assertEqual(json.dumps(first, sort_keys=True), json.dumps(second, sort_keys=True))


if __name__ == "__main__":
    unittest.main(verbosity=2, argv=[sys.argv[0]])