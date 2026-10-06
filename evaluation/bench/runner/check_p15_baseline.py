#!/usr/bin/env python3
"""Offline adversarial checks for baseline admission and telemetry."""
from __future__ import annotations

import copy
import contextlib
import io
import json
import sqlite3
import sys
import tempfile
import unittest
from types import SimpleNamespace
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import run_p15_baseline as baseline
import runtime_runner as runtime
import run_bench as harness


def valid_run(arm="test-r1"):
    ids = [f"synthetic-{i}" for i in range(30)]
    return {
        "arm": arm, "_expected_arm": arm, "mode": "A", "_harness_exit": 0,
        # The harness's own self-description, which promote() now reads. It is
        # here rather than omitted-by-default so that every negative control
        # below starts from a run the gate ACCEPTS: a fixture that only passes
        # because a key is missing tests nothing.
        "verdict": {"code": "MEASURED", "message": "synthetic"},
        "selfcheck_problems": [], "exit_code": 0,
        "run": {"harness": {"sha256": "synthetic-harness"}},
        "population": {"tasks_loaded": 30, "task_ids": ids,
                       "task_set_digest": "synthetic-population",
                       "splits": {"by_split": {"DEVELOPMENT": {"task_ids": ids}}}},
        "oracle": {"executed": True, "rate": 1.0,
                   "behavioral": {"executed": True, "tasks_total": 30, "tasks_passed": 30}},
        "agent": {"is_model_measurement": True, "score_kind": "runtime_path_pass_rate",
                  "tasks_loaded": 30, "provider_calls_made": 30, "coverage": 1.0,
                  "score": 0.5, "model": "synthetic-model", "provider": "synthetic-provider",
                  "binaries": [{"exe": "synthetic", "size": 1, "mtime_ns": 1}],
                  "per_task": [
                      {"task_id": task_id, "passed": i < 15,
                       "outcome": "PASS" if i < 15 else "FAIL",
                       "is_model_measurement": True, "score_kind": "runtime_path_pass_rate",
                       "metrics": {"actual_model_request_count": 2, "cost_usd": None,
                                   "duration_ms": 1000}}
                      for i, task_id in enumerate(ids)
                  ]},
    }


def stored_artifact(run):
    """What run_bench.py actually leaves on disk, as opposed to what run_once holds.

    run_once() attaches `_started` / `_expected_arm` / `_harness_exit` to the
    dict it returns and never rewrites the file, so every r<i>.json under
    evaluation/baselines/p15/<campaign>/ is this payload minus the underscore
    keys. Modelling that here is what makes the reproducibility check honest
    instead of self-referential.
    """
    return {key: value for key, value in run.items() if not key.startswith("_")}


class BaselineChecks(unittest.TestCase):
    def test_coding_measurement_requires_its_own_score_kind(self):
        run = valid_run()
        self.assertFalse(baseline.promote(run, "coding", "test-r1")[0])
        run["agent"]["score_kind"] = "coding_repair_pass_rate"
        for task in run["agent"]["per_task"]:
            task["score_kind"] = "coding_repair_pass_rate"
        self.assertFalse(baseline.promote(run, "coding", "test-r1")[0])
        with tempfile.TemporaryDirectory() as directory:
            raw = Path(directory) / "raw.json"
            run["_raw_path"] = str(raw)
            for task in run["agent"]["per_task"]:
                candidate = raw.parent / "coding-artifacts" / raw.stem / task["task_id"] / "solution.py"
                candidate.parent.mkdir(parents=True)
                candidate.write_bytes(b"def example(x):\n    return x\n")
                digest = baseline.hashlib.sha256(candidate.read_bytes()).hexdigest()
                task["oracle"] = {"version": "coding-repair-v1", "checks": 6}
                task["artifact"] = {"primary": {"sha256": digest}}
                task["candidate_evidence"] = {"status": "SAVED", "path": str(candidate), "sha256": digest}
            self.assertTrue(baseline.promote(run, "coding", "test-r1")[0])
            first = run["agent"]["per_task"][0]
            path = Path(first["candidate_evidence"]["path"])
            original = path.read_bytes()
            path.write_bytes(b"changed")
            self.assertFalse(baseline.promote(run, "coding", "test-r1")[0])
            path.write_bytes(original)
            first["metrics"]["actual_model_request_count"] = 0
            self.assertFalse(baseline.promote(run, "coding", "test-r1")[0])

    def test_terminal_external_failure_is_not_an_agent_failure(self):
        report = {"turn_id": "synthetic", "outcome": {"Failed": {"reason": "provider exhausted"}}}
        for kind in ("RATE_LIMIT", "SERVICE_UNAVAILABLE", "TIMEOUT", "TRANSPORT"):
            with self.subTest(kind=kind), patch.object(runtime, "check_report"):
                measured, reason = runtime.classify(70, report, "", diagnostics={
                    "model_attempts": [{"outcome": "success"},
                                       {"outcome": "failure", "error_kind": kind}]})
                self.assertFalse(measured)
                self.assertIn("BLOCKED_EXTERNAL", reason)

    def test_recovered_attempt_and_agent_budget_failures_remain_gradeable(self):
        with patch.object(runtime, "check_report"):
            report = {"turn_id": "synthetic", "outcome": {"Failed": {"reason": "agent budget"}}}
            self.assertTrue(runtime.classify(70, report, "", diagnostics={"model_attempts": [
                {"outcome": "failure", "error_kind": "RATE_LIMIT"}, {"outcome": "success"}]})[0])
            self.assertTrue(runtime.classify(70, report, "", diagnostics={"model_attempts": []})[0])
            report["outcome"] = {"Completed": {}}
            self.assertTrue(runtime.classify(0, report, "", diagnostics={"model_attempts": [
                {"outcome": "failure", "error_kind": "RATE_LIMIT"}, {"outcome": "success"}]})[0])

    def test_process_receipt_preserves_and_revalidates_raw_artifact(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "run.json"
            raw = json.dumps(stored_artifact(valid_run()))
            path.write_text(raw, encoding="utf-8")
            process = SimpleNamespace(returncode=0, stdout="measured", stderr="")
            with patch.object(baseline.subprocess, "run", return_value=process):
                result = baseline.run_once("runtime", "synthetic-model", "synthetic-provider",
                                           path, "test-r1", "A")
            self.assertEqual(path.read_text(encoding="utf-8"), raw)
            self.assertTrue(baseline.promote(result, "runtime", "test-r1")[0])
            recovered = baseline.load_run_artifact(path)
            self.assertTrue(baseline.promote(recovered, "runtime", "test-r1")[0])
            path.write_text(raw + " ", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "differs"):
                baseline.load_run_artifact(path)

    def test_process_receipt_retains_nonzero_exit(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "run.json"
            path.write_text(json.dumps(stored_artifact(valid_run())), encoding="utf-8")
            process = SimpleNamespace(returncode=5, stdout="refused", stderr="")
            with patch.object(baseline.subprocess, "run", return_value=process):
                baseline.run_once("runtime", "synthetic-model", "synthetic-provider",
                                  path, "test-r1", "A")
            self.assertFalse(baseline.promote(baseline.load_run_artifact(path), "runtime", "test-r1")[0])

    def test_complete_measurement_and_unknown_cost(self):
        runs = [valid_run() for _ in range(3)]
        self.assertTrue(baseline.promote(runs[0], "runtime", "test-r1")[0])
        summary = baseline.summarise(runs, "runtime")
        self.assertTrue(summary["meets_repeat_protocol"])
        self.assertEqual((summary["pooled_solved"], summary["pooled_n"]), (45, 90))
        self.assertIsNone(summary["pooled_wilson95"])
        self.assertEqual(summary["runs"][0]["actual_model_request_count"], 60)
        self.assertIsNone(summary["runs"][0]["cost_per_task_usd"])
        self.assertEqual(next(iter(summary["tasks_ever_red"].values())), [1, 2, 3])
        self.assertEqual(summary["runs"][0]["by_split"]["DEVELOPMENT"], {"solved": 15, "n": 30})

    def test_each_gate_refuses_independently(self):
        mutations = [
            lambda r: r["oracle"].pop("behavioral"),
            lambda r: r["oracle"].update(executed=False),
            lambda r: r["oracle"].update(rate=None),
            lambda r: r["oracle"]["behavioral"].update(tasks_passed=29),
            lambda r: r["agent"].update(coverage=None),
            lambda r: r["agent"].update(tasks_loaded=0),
            lambda r: r["agent"].update(score_kind=None),
            lambda r: r["agent"].update(score=1.0),
            lambda r: r["agent"]["per_task"][0].update(is_model_measurement=False),
            lambda r: r["agent"]["per_task"][0].update(passed="true"),
            lambda r: r["agent"]["per_task"][0].update(outcome="ERROR"),
            lambda r: r["agent"]["per_task"][0]["metrics"].update(actual_model_request_count=0),
            lambda r: r["agent"]["per_task"][0]["metrics"].update(actual_model_request_count=None),
            lambda r: r["agent"]["per_task"][0]["metrics"].update(actual_model_request_count=True),
            lambda r: r["agent"]["per_task"][0].update(task_id="synthetic-1"),
            lambda r: r.update(arm="wrong-arm"),
            lambda r: r.update(_harness_exit=1),
            lambda r: r["population"].pop("task_set_digest"),
        ]
        for mutation in mutations:
            with self.subTest(mutation=mutations.index(mutation)):
                run = valid_run()
                mutation(run)
                self.assertFalse(baseline.promote(run, "runtime", "test-r1")[0])
                self.assertEqual(baseline.summarise([run], "runtime")["run_count"], 0)

    def test_run_identity_drift_prevents_pooling(self):
        for section, key, value in [
            ("population", "task_set_digest", "different"),
            ("agent", "model", "different"),
            ("agent", "provider", "different"),
            ("agent", "binaries", [{"exe": "rebuilt"}]),
        ]:
            runs = [valid_run(), valid_run()]
            runs[1][section][key] = value
            result = baseline.summarise(runs, "runtime")
            self.assertFalse(result["identity_consistent"])
            self.assertEqual(result["pooled_n"], 0)
            self.assertIsNone(result["all_runs_agree_on_task_set"])

    def test_harness_self_description_gates_refuse_independently(self):
        """One subtest per new refusal, so a regression names its own gate."""
        mutations = [
            ("exit_absent", lambda r: r.pop("_harness_exit")),
            ("exit_string", lambda r: r.update(_harness_exit="0")),
            ("exit_bool", lambda r: r.update(_harness_exit=True)),
            ("exit_nonzero", lambda r: r.update(_harness_exit=5)),
            ("verdict_absent", lambda r: r.pop("verdict")),
            ("verdict_selfcheck_failed",
             lambda r: r["verdict"].update(code="HARNESS_SELFCHECK_FAILED")),
            ("verdict_agent_errored", lambda r: r["verdict"].update(code="AGENT_ERRORED")),
            ("verdict_oracle_regression", lambda r: r["verdict"].update(code="ORACLE_REGRESSION")),
            ("verdict_oracle_only", lambda r: r["verdict"].update(code="ORACLE_ONLY")),
            ("selfcheck_problems",
             lambda r: r["selfcheck_problems"].append("population.tasks_loaded is 0")),
        ]
        for name, mutation in mutations:
            with self.subTest(gate=name):
                run = valid_run()
                mutation(run)
                ok, problems = baseline.promote(run, "runtime", "test-r1")
                self.assertFalse(ok, f"{name} must refuse")
                self.assertTrue(problems, f"{name} must say why")
                self.assertEqual(baseline.summarise([run], "runtime")["run_count"], 0)

    def test_admission_is_reproducible_from_the_stored_artifact(self):
        """The regression this closes: the gate must not depend on in-memory state.

        run_bench.py writes r1.json..rN.json and exits BEFORE run_once() can
        attach `_harness_exit`, so every stored baseline lacks that key. A
        `.get(..., 0)` default read the harness's own refusal as a clean run.
        """
        stored = stored_artifact(valid_run())
        self.assertNotIn("_harness_exit", stored)
        ok, problems = baseline.promote(stored, "runtime", "test-r1")
        self.assertFalse(ok)
        self.assertTrue(any("_harness_exit" in p for p in problems), problems)
        # Being TOLD the exit was 0 does not resurrect it: the artifact the
        # harness refused must still be refused on its own verdict code.
        stored["_harness_exit"] = 0
        stored["verdict"]["code"] = "HARNESS_SELFCHECK_FAILED"
        self.assertFalse(baseline.promote(stored, "runtime", "test-r1")[0])
        self.assertEqual(baseline.summarise([stored], "runtime")["run_count"], 0)

    def test_summary_publishes_harness_self_description(self):
        summary = baseline.summarise([valid_run() for _ in range(3)], "runtime")
        self.assertTrue(summary["identity_consistent"])
        for row in summary["runs"]:
            self.assertEqual(row["harness_exit"], 0)
            self.assertEqual(row["verdict_code"], "MEASURED")

    def test_identity_consistency_is_unclaimed_without_a_scored_run(self):
        summary = baseline.summarise([{"_refused": "synthetic harness failure"}], "runtime")
        self.assertEqual(summary["run_count"], 0)
        self.assertIsNone(summary["identity_consistent"])
        self.assertIsNone(summary["pooled_rate"])
        self.assertIsNone(summary["all_runs_agree_on_task_set"])

    def test_cost_and_failure_churn(self):
        run = valid_run()
        for task in run["agent"]["per_task"]:
            task["metrics"]["cost_usd"] = 0.1
        summary = baseline.summarise([run], "runtime")
        self.assertAlmostEqual(summary["runs"][0]["cost_per_task_usd"], 0.1)
        self.assertAlmostEqual(summary["runs"][0]["cost_per_solved_usd"], 0.2)
        other = copy.deepcopy(run)
        for i in (0, 15):
            task = other["agent"]["per_task"][i]
            task["passed"] = not task["passed"]
            task["outcome"] = "PASS" if task["passed"] else "FAIL"
        summary = baseline.summarise([run, other], "runtime")
        self.assertEqual(summary["run_rate_spread"], 0)
        self.assertFalse(summary["all_runs_agree_on_task_set"])

    def test_physical_attempts_are_scoped_and_scripted_excluded(self):
        with tempfile.TemporaryDirectory() as directory:
            db = Path(directory) / "test.db"
            connection = sqlite3.connect(db)
            connection.executescript(
                "CREATE TABLE model_requests(request_id TEXT, turn_id TEXT);"
                "CREATE TABLE model_request_attempts(request_id TEXT, provider_id TEXT,"
                "model_id TEXT, latency_ms INTEGER, cost_usd REAL, input_tokens INTEGER, output_tokens INTEGER, outcome TEXT);"
                "INSERT INTO model_requests VALUES ('a','turn'),('b','other'),('c','turn');"
                "INSERT INTO model_request_attempts VALUES"
                "('a','live','live/model',10,0.1,100,10,'success'),"
                "('a','live','live/model',20,NULL,50,5,'failure'),"
                "('b','live','live/model',30,1,500,50,'success'),"
                "('c','scripted','scripted/main',1,0,0,0,'success');"
            )
            connection.close()
            with patch.object(runtime, "db_uri", return_value=db.as_uri() + "?mode=ro"):
                metrics = runtime.request_metrics(Path(directory), "turn")
                self.assertEqual(metrics["actual_model_request_count"], 2)
                self.assertEqual(metrics["successful_model_request_count"], 1)
                self.assertEqual(metrics["request_latency_ms"], [10, 20])
                self.assertEqual(metrics["input_tokens"], 150)
                self.assertIsNone(metrics["cost_usd"])
                db.write_bytes(b"not a database")
                self.assertIsNone(runtime.request_metrics(Path(directory), "turn")["actual_model_request_count"])

    def test_tool_only_budget_failure_is_measured_but_provider_failure_is_not(self):
        report = {"turn_id": "synthetic-turn", "model_calls": 1, "tool_calls": 20,
                  "duration_ms": 200, "outcome": {"Failed": {
                      "reason": "tool call budget exhausted without progress at 20/20 (ceiling 80)"}}}
        metrics = {"actual_model_request_count": 1, "successful_model_request_count": 1}
        task = {"domain": "synthetic", "ungradeable": False, "prompt": "synthetic",
                "asked": ["Missing::Answer"], "crate": "synthetic"}
        for provider_failure in (False, True):
            with self.subTest(provider_failure=provider_failure):
                current = copy.deepcopy(report)
                if provider_failure:
                    current["outcome"]["Failed"]["reason"] = "model request timeout expired: overall deadline"
                output = io.StringIO()
                with patch.object(runtime, "load_task", return_value=task), \
                        patch.object(runtime, "wind_exe", return_value=Path("synthetic-wind")), \
                        patch.object(runtime, "crate_dirs", return_value={}), \
                        patch.object(runtime, "make_workspace", return_value=Path("synthetic-workspace")), \
                        patch.object(runtime, "provision", return_value=1), \
                        patch.object(runtime, "run_wind", return_value=(70, json.dumps(current), "", False)), \
                        patch.object(runtime, "read_answer", return_value=(None, runtime.NO_TEXT_BLOCK)), \
                        patch.object(runtime, "request_metrics", return_value=metrics), \
                        patch.object(runtime, "provider_measured_a_model", return_value=(True, "synthetic-test")), \
                        patch.object(runtime, "binary_record", return_value={}), \
                        patch.object(runtime, "cleanup"), \
                        patch.object(sys, "stdin", io.StringIO('{"domain":"synthetic"}')), \
                        contextlib.redirect_stdout(output), contextlib.redirect_stderr(io.StringIO()):
                    code = runtime.main()
                if provider_failure:
                    self.assertEqual(code, runtime.NON_MEASUREMENT_EXIT)
                    self.assertEqual(output.getvalue(), "")
                else:
                    self.assertEqual(code, 0)
                    verdict = json.loads(output.getvalue())
                    self.assertFalse(verdict["passed"])
                    self.assertEqual(verdict["answer"], "")
                    self.assertEqual(verdict["turn_outcome"], "Failed")
                    self.assertEqual(verdict["metrics"]["successful_model_request_count"], 1)

    def test_budget_failure_requires_live_success_and_matching_runtime_counter(self):
        report = {"model_calls": 1, "tool_calls": 20, "outcome": {"Failed": {
            "reason": "tool call budget exhausted without progress at 20/20 (ceiling 80)"}}}
        metrics = {"actual_model_request_count": 1, "successful_model_request_count": 1}
        self.assertTrue(runtime.empty_budget_failure(report, runtime.NO_TEXT_BLOCK, metrics, True))
        for reason, counter, used in (
            ("tool call budget ceiling reached at 80/80 (soft limit 20)", "tool_calls", 80),
            ("model call budget exhausted without progress at 48/48 (ceiling 192)", "model_calls", 48),
        ):
            current = {**report, counter: used, "outcome": {"Failed": {"reason": reason}}}
            self.assertTrue(runtime.empty_budget_failure(current, runtime.NO_TEXT_BLOCK, metrics, True))
        for status in (runtime.NO_ASSISTANT_ROW, runtime.EMPTY_TEXT, runtime.OK):
            self.assertFalse(runtime.empty_budget_failure(report, status, metrics, True))
        for success in (None, 0, True, 2):
            self.assertFalse(runtime.empty_budget_failure(report, runtime.NO_TEXT_BLOCK,
                {**metrics, "successful_model_request_count": success}, True))
        self.assertFalse(runtime.empty_budget_failure(report, runtime.NO_TEXT_BLOCK, metrics, False))
        self.assertFalse(runtime.empty_budget_failure({**report, "tool_calls": 19}, runtime.NO_TEXT_BLOCK, metrics, True))
        self.assertFalse(runtime.empty_budget_failure({**report, "outcome": {"Completed": {}}}, runtime.NO_TEXT_BLOCK, metrics, True))

    def test_harness_preserves_task_telemetry(self):
        verdict = {"passed": False, "score_kind": "runtime_path_pass_rate",
                   "answer": "Full answer " * 100, "reason": "did not name: sample",
                   "diagnostics": {"turn_id": "synthetic", "tool_calls": []},
                   "is_model_measurement": True,
                   "metrics": {"actual_model_request_count": 4, "cost_usd": None, "duration_ms": 75}}
        proc = SimpleNamespace(returncode=0, stdout=json.dumps(verdict), stderr="")
        entry = {"task_id": "synthetic", "domain": "synthetic", "task": {"prompt": "synthetic"}}
        with patch.object(harness, "resolve_credential", return_value=("synthetic", [])), \
                patch.object(harness.subprocess, "run", return_value=proc):
            result = harness.run_agent_suite([entry], "synthetic", "synthetic", "synthetic", False)
        self.assertEqual(result["provider_calls_made"], 1)
        self.assertEqual(result["per_task"][0]["metrics"], verdict["metrics"])
        self.assertEqual(result["per_task"][0]["score_kind"], verdict["score_kind"])
        for key in ("answer", "reason", "diagnostics"):
            self.assertEqual(result["per_task"][0][key], verdict[key])

    def test_error_diagnostics_are_retained_without_creating_a_verdict(self):
        trace = {"turn_id": "synthetic", "model_attempts": [{"outcome": "failure"}]}
        proc = SimpleNamespace(returncode=3, stdout="", stderr=
            "WIND_BENCH_DIAGNOSTICS=" + json.dumps(trace) + "\n" + "tail" * 300)
        entry = {"task_id": "synthetic", "domain": "synthetic", "task": {"prompt": "synthetic"}}
        with patch.object(harness, "resolve_credential", return_value=("synthetic", [])), \
                patch.object(harness.subprocess, "run", return_value=proc):
            result = harness.run_agent_suite([entry], "synthetic", "synthetic", "synthetic", False)
        self.assertEqual(result["provider_calls_made"], 0)
        self.assertIsNone(result["score"])
        self.assertEqual(result["per_task"][0]["outcome"], "ERROR")
        self.assertEqual(result["per_task"][0]["diagnostics"], trace)

    def test_blocked_preflight_never_starts_agent(self):
        with tempfile.TemporaryDirectory() as directory, \
                patch.object(baseline, "REPORTS", Path(directory)), \
                patch.object(baseline, "preflight", return_value=["incomplete population"]), \
                patch.object(baseline, "oracle_preflight", return_value=({}, ["no behavioral oracle"])), \
                patch.object(baseline, "experiment_snapshot", return_value={}), \
                patch.object(baseline, "run_once") as run_once, \
                patch.object(sys, "argv", ["baseline", "--dry-run"]):
            self.assertEqual(baseline.main(), 1)
            run_once.assert_not_called()
            report = json.loads(next(Path(directory).rglob("preflight.json")).read_text())
            self.assertFalse(report["baseline_accepted"])
            self.assertIsNone(report["score"])
            self.assertEqual(report["provider_calls_made"], 0)

    def test_mixed_arms_and_missing_repeat_are_not_baselines(self):
        run = valid_run()
        other = valid_run("other-arm")
        self.assertFalse(baseline.summarise([run, other], "runtime")["identity_consistent"])
        self.assertFalse(baseline.summarise([run], "runtime")["meets_repeat_protocol"])

    def test_failed_harness_stops_repeat_protocol(self):
        with tempfile.TemporaryDirectory() as directory, \
                patch.object(baseline, "REPORTS", Path(directory) / "reports"), \
                patch.object(baseline, "BASELINES", Path(directory) / "baselines"), \
                patch.object(baseline, "preflight", return_value=[]), \
                patch.object(baseline, "oracle_preflight", return_value=({}, [])), \
                patch.object(baseline, "experiment_snapshot", return_value={}), \
                patch.object(baseline, "git", return_value="synthetic"), \
                patch.object(baseline, "run_once", return_value={"_refused": "synthetic harness failure"}) as run_once, \
                patch.object(sys, "argv", ["baseline"]):
            self.assertEqual(baseline.main(), 1)
            run_once.assert_called_once()
            report = json.loads(next(Path(directory).rglob("*-summary.json")).read_text())
            self.assertEqual(report["status"], "BLOCKED")
            self.assertFalse(report["baseline_accepted"])
            self.assertIsNone(report["pooled_rate"])


if __name__ == "__main__":
    unittest.main(testRunner=unittest.TextTestRunner(stream=sys.stdout))
