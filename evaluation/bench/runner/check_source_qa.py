#!/usr/bin/env python3
"""Offline anti-vacuity, source-scope and admission checks for source QA."""
import copy
import contextlib
import io
import json
import os
import sqlite3
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import admission
import run_bench
import source_qa
import runtime_runner

REPO = Path(__file__).resolve().parents[3]


class SourceQaChecks(unittest.TestCase):
    def test_crate_index_never_uses_untracked_worktrees(self):
        self.assertFalse(any('.claude/' in path or 'worktrees/' in path for path in self.index.values()))
        self.assertEqual(self.index['wind-agent'], 'agent/wind-agent/Cargo.toml')

    def test_source_qa_provisions_enforced_read_only_tools(self):
        with tempfile.TemporaryDirectory() as directory, \
                patch.dict(os.environ, {"WIND_BENCH_SOURCE_QA": "1"}):
            workspace = Path(directory)
            task = runtime_runner.load_task(REPO, 'storage')
            copied = runtime_runner.provision(workspace, REPO, task, 'text-basic',
                                               runtime_runner.crate_dirs(REPO))
            self.assertGreater(copied, 0)
            tools = tomllib.loads((workspace / 'config/tools.toml').read_text(encoding='utf-8'))
            self.assertTrue(tools['read_only'])
            agents = tomllib.loads((workspace / 'config/agents.toml').read_text(encoding='utf-8'))
            self.assertIn('before answering', agents['coder']['instruction'])
            self.assertFalse(any(identifier in agents['coder']['instruction'] for identifier in task['asked']))

    def test_diagnostics_are_turn_scoped_and_do_not_copy_arguments(self):
        with tempfile.TemporaryDirectory() as directory:
            workspace = Path(directory)
            state = workspace / '.wind/state'
            state.mkdir(parents=True)
            connection = sqlite3.connect(state / 'wind.db')
            connection.executescript('''
                CREATE TABLE model_requests(request_id TEXT, turn_id TEXT);
                CREATE TABLE model_request_attempts(request_id TEXT, request_attempt INTEGER,
                    outcome TEXT, error_kind TEXT, failure_phase TEXT, latency_ms INTEGER,
                    recorded_at_ms INTEGER);
                CREATE TABLE model_tool_calls(call_id TEXT, request_id TEXT, tool_name TEXT, status TEXT,
                    turn_id TEXT, created_at TEXT, arguments_json TEXT);
                INSERT INTO model_requests VALUES ('a', 'wanted'), ('b', 'other');
                INSERT INTO model_request_attempts VALUES
                    ('a', 1, 'failure', 'timeout', 'first_token', 30, 1),
                    ('b', 1, 'success', NULL, NULL, 10, 2);
                INSERT INTO model_tool_calls VALUES
                    ('call_a', 'a', 'read_file', 'validated', 'wanted', '1', 'secret-argument'),
                    ('call_b', 'b', 'exec', 'validated', 'other', '2', 'another-secret');
            ''')
            connection.close()
            trace = runtime_runner.turn_diagnostics(workspace, 'wanted')
            self.assertEqual(len(trace['model_attempts']), 1)
            self.assertEqual(trace['model_attempts'][0]['error_kind'], 'timeout')
            self.assertEqual([row['tool_name'] for row in trace['tool_calls']], ['read_file'])
            self.assertIsNone(trace['tool_receipts'])
            self.assertNotIn('secret', json.dumps(trace))
    @classmethod
    def setUpClass(cls):
        cls.index = run_bench.build_crate_index(REPO)
        cls.dirs = admission.discover_task_dirs(REPO / "evaluation" / "tasks")

    def test_full_discovery_is_partitioned_before_measurement(self):
        result = admission.admit(self.dirs, REPO, self.index,
                                 invalid_classifier=source_qa.classify_invalid)
        self.assertEqual(result.discovered, 33)
        self.assertEqual(len(result.admitted), 31)
        self.assertEqual({r.domain for r in result.excluded}, {"codeintel", "promotion"})
        self.assertTrue(all(r.state == "INVALID_TASK" and r.detail for r in result.excluded))
        self.assertFalse(result.harness_failures)
        result.assert_partition(33)

    def test_every_valid_contract_has_source_and_nonempty_probes(self):
        for domain in source_qa.CASES:
            with self.subTest(domain=domain):
                spec = source_qa.contract(domain)
                evidence, problems = source_qa.attest(REPO, spec, self.index)
                self.assertFalse(problems)
                self.assertEqual(len(evidence), len(spec["expected"]))
                self.assertTrue(spec["probes"])

    def test_missing_source_and_invented_answers_are_refused(self):
        spec = copy.deepcopy(source_qa.contract("kernel"))
        spec["expected"] = ["DefinitelyInvented::ThereIsNoSuchVariant"]
        self.assertTrue(source_qa.attest(REPO, spec, self.index)[1])
        spec["source_crates"] = ["missing-crate"]
        self.assertTrue(source_qa.attest(REPO, spec, self.index)[1])

    def test_source_scope_and_answers_follow_the_questions(self):
        with patch.dict(os.environ, {"WIND_BENCH_SOURCE_QA": "1"}):
            for domain in ("evolution", "unity", "unreal", "adapter", "arbitration", "lease", "soak"):
                task = runtime_runner.load_task(REPO, domain)
                self.assertFalse(task["ungradeable"])
                self.assertEqual(task["asked"], source_qa.contract(domain)["expected"])
                self.assertEqual(task["source_crates"], source_qa.contract(domain)["source_crates"])
            self.assertEqual(runtime_runner.load_task(REPO, "memory")["asked"], ["Exclusion::OutOfScope"])
            for domain in source_qa.INVALID:
                with self.assertRaises(ValueError):
                    runtime_runner.load_task(REPO, domain)

    def test_compaction_contract_follows_the_declared_history_ceiling(self):
        task = tomllib.loads((REPO / 'evaluation/tasks/compaction/task.toml').read_text(encoding='utf-8'))
        spec = source_qa.contract('compaction')
        self.assertEqual(spec['expected'][-1], task['inputs']['history_ceiling'])
        self.assertNotIn('ContextLimits::available_input_tokens', spec['expected'])
        self.assertIn(('wind-context', 'context_pack', 'history_never_exceeds_its_declared_share'), spec['probes'])

    def test_zero_ignored_wrong_selector_or_failed_test_cannot_pass(self):
        entry = {"domain": "kernel", "task_id": "synthetic-kernel"}
        outputs = [(0, "test result: ok. 0 passed; 0 failed"),
                   (0, "test unrelated::test ... ok\n"),
                   (0, "test identity::tests::rejects_empty_oversized_malformed_and_wrong_prefix ... ignored\n"),
                   (1, "test identity::tests::rejects_empty_oversized_malformed_and_wrong_prefix ... ok\n")]
        for code, stdout in outputs:
            with self.subTest(code=code, stdout=stdout), tempfile.TemporaryDirectory() as directory:
                proc = SimpleNamespace(returncode=code, stdout=stdout, stderr="")
                with patch.object(source_qa.subprocess, "run", return_value=proc):
                    result = source_qa.run([entry], REPO, self.index, Path(directory))
                self.assertEqual(result["tasks_passed"], 0)
                self.assertTrue(result["per_task"][0]["problems"])

    def test_missing_answer_stops_before_rust_probe(self):
        spec = copy.deepcopy(source_qa.contract("kernel"))
        spec["expected"] = ["DefinitelyInvented::No"]
        with tempfile.TemporaryDirectory() as directory, \
                patch.object(source_qa, "contract", return_value=spec), \
                patch.object(source_qa.subprocess, "run") as probe:
            result = source_qa.run([{"domain": "kernel", "task_id": "synthetic"}], REPO, self.index, Path(directory))
        probe.assert_not_called()
        self.assertEqual(result["tasks_passed"], 0)

    def test_behavioral_failure_blocks_agent_start_in_real_harness(self):
        with tempfile.TemporaryDirectory() as directory, \
                patch.object(source_qa, "run", return_value={"executed": True, "tasks_total": 31, "tasks_passed": 0, "per_task": []}), \
                patch.object(run_bench, "run_agent_suite") as agent, \
                patch.dict(os.environ), contextlib.redirect_stdout(io.StringIO()):
            out = Path(directory) / "blocked.json"
            code = run_bench.main(["--tasks-dir", str(REPO / "evaluation" / "tasks"),
                                   "--out", str(out), "--no-arm", "--behavioral-oracle"])
            report = json.loads(out.read_text(encoding="utf-8"))
        agent.assert_not_called()
        self.assertEqual(code, 3)
        self.assertEqual(report["agent"]["provider_invocations"], 0)
        self.assertIsNone(report["agent"]["score"])

    def test_changed_invalid_task_is_a_harness_failure_not_a_silent_exclusion(self):
        with tempfile.TemporaryDirectory() as directory:
            task_dir = Path(directory) / "codeintel"
            task_dir.mkdir()
            source = REPO / "evaluation" / "tasks" / "codeintel"
            for name in ("task.toml", "oracle.json"):
                (task_dir / name).write_bytes((source / name).read_bytes())
            with (task_dir / "task.toml").open("a", encoding="utf-8") as handle:
                handle.write("\n# The question changed after its disposition was pinned.\n")
            result = admission.admit([task_dir], REPO, self.index,
                                     invalid_classifier=source_qa.classify_invalid)
        self.assertTrue(result.harness_failures)
        self.assertFalse(result.excluded)


if __name__ == "__main__":
    unittest.main(testRunner=unittest.TextTestRunner(stream=sys.stdout))
