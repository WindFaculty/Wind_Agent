#!/usr/bin/env python3
"""Offline checks for bounded execution, deterministic records and refusals."""
from __future__ import annotations

import contextlib
import io
import json
import os
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import run_bench as harness
import run_p15_baseline as baseline
from check_p15_baseline import valid_run


def entries(count=8):
    return [{"task_id": str(i), "domain": "synthetic", "task": {"prompt": "synthetic"}}
            for i in range(count)]


class ParallelBaselineChecks(unittest.TestCase):
    def test_worker_count_drift_cannot_be_pooled(self):
        runs = [valid_run(), valid_run()]
        runs[0]["agent"]["workers"] = 1
        runs[1]["agent"]["workers"] = 8
        summary = baseline.summarise(runs, "runtime")
        self.assertFalse(summary["identity_consistent"])
        self.assertEqual(summary["pooled_n"], 0)

    def execute(self, workers, bad=None):
        lock = threading.Lock()
        active = peak = 0

        def run(argv, **kwargs):
            nonlocal active, peak
            identity = json.loads(kwargs["input"])["task_id"]
            with lock:
                active += 1
                peak = max(peak, active)
            time.sleep(0.005 * (8 - int(identity)))
            with lock:
                active -= 1
            if identity == bad:
                return SimpleNamespace(returncode=1, stdout="", stderr="synthetic failure")
            return SimpleNamespace(returncode=0, stdout=json.dumps({
                "passed": int(identity) % 2 == 0, "is_model_measurement": True,
                "score_kind": "synthetic", "metrics": {"actual_model_request_count": 1}}), stderr="")

        with patch.object(harness, "resolve_credential", return_value=("synthetic", [])), \
                patch.object(harness.subprocess, "run", side_effect=run):
            result = harness.run_agent_suite(entries(), "synthetic", "synthetic", "synthetic", False,
                                             workers=workers, credential_env="SYNTHETIC_KEY")
        return result, peak

    def test_bounded_parallel_and_population_order(self):
        result, peak = self.execute(3)
        self.assertGreater(peak, 1)
        self.assertLessEqual(peak, 3)
        self.assertEqual([r["task_id"] for r in result["per_task"]], [str(i) for i in range(8)])
        self.assertEqual((result["score"], result["coverage"], result["provider_invocations"]), (0.5, 1, 8))

    def test_default_sequential(self):
        _, peak = self.execute(1)
        self.assertEqual(peak, 1)

    def test_one_external_error_refuses_score_without_dropping_task(self):
        result, _ = self.execute(4, bad="2")
        self.assertEqual(result["status"], "ERRORED")
        self.assertIsNone(result["score"])
        self.assertEqual((len(result["per_task"]), result["provider_calls_made"]), (8, 7))
        self.assertEqual(result["per_task"][2]["outcome"], "ERROR")

    def test_invalid_limits_and_names_refuse_before_spawn(self):
        for workers in (0, 9, True, 1.5):
            with self.subTest(workers=workers), self.assertRaises(ValueError):
                harness.run_agent_suite([], None, None, None, False, workers=workers)
        for name in ("", "key=value", "SECRET\nKEY", "1KEY"):
            with self.subTest(name=name), self.assertRaises(ValueError):
                harness.validate_execution_options(1, name)
        with contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(harness.main(["--workers", "9"]), harness.EXIT_LOAD_FAILED)

    def test_named_credential_and_no_leak(self):
        with patch.dict(os.environ, {"SYNTHETIC_KEY": "synthetic-private-value"}, clear=True):
            value, notes = harness.resolve_credential(False, "SYNTHETIC_KEY")
            self.assertEqual(value, "synthetic-private-value")
            self.assertNotIn(value, json.dumps(notes))
            self.assertIsNone(harness.resolve_credential(False)[0])

    def test_malformed_verdict_is_not_a_measured_fail(self):
        for stdout in ("[]", '{"passed":"false"}', '{}', "not-json"):
            with self.subTest(stdout=stdout), \
                    patch.object(harness, "resolve_credential", return_value=("synthetic", [])), \
                    patch.object(harness.subprocess, "run", return_value=SimpleNamespace(returncode=0, stdout=stdout, stderr="")):
                result = harness.run_agent_suite(entries(1), "synthetic", None, None, False)
            self.assertEqual(result["provider_calls_made"], 0)
            self.assertIsNone(result["score"])

    def test_p15_passes_execution_knobs_to_harness(self):
        payload = json.dumps({"agent": {}})
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "synthetic-result.json"
            output.write_text(payload, encoding="utf-8")
            with patch.object(baseline.subprocess, "run", return_value=SimpleNamespace(returncode=0, stdout="")) as invoke:
                baseline.run_once("runtime", "synthetic", "synthetic", output, "synthetic", "A",
                                  provider_config=Path("synthetic-profile.toml"),
                                  credential_env="SYNTHETIC_KEY", workers=8)
        argv = invoke.call_args.args[0]
        self.assertEqual(argv[argv.index("--workers") + 1], "8")
        self.assertEqual(argv[argv.index("--credential-env") + 1], "SYNTHETIC_KEY")
        self.assertEqual(invoke.call_args.kwargs["env"]["WIND_BENCH_PROVIDER_CONFIG"], "synthetic-profile.toml")


if __name__ == "__main__":
    unittest.main()
