"""Adversarial host-oracle checks; no live provider and no CI execution."""
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import coding_repair as oracle


class OracleChecks(unittest.TestCase):
    def setUp(self):
        self.contract = {"function_name": "repair", "cases": [{"args": [2], "expected": 4}]}

    def test_actual_execution_distinguishes_correct_and_wrong_source(self):
        self.assertTrue(oracle.evaluate("def repair(x):\n    return x*2\n", self.contract)["passed"])
        self.assertFalse(oracle.evaluate("def repair(x):\n    return x+3\n", self.contract)["passed"])

    def test_io_import_reflection_and_recursive_escape_refused(self):
        hostile = ["import os\ndef repair(x):\n    return x\n",
            "def repair(x):\n    return open('secret').read()\n",
            "def repair(x):\n    return x.__class__\n",
            "def repair(x):\n    return '{}'.format(x)\n",
            "def repair(x):\n    return repair(x)\n",
            "def repair(x):\n    return eval('2+2')\n",
            "def repair(x):\n    return globals()\n",
            "def repair(x):\n    while True:\n        pass\n"]
        for source in hostile:
            with self.subTest(source=source):
                self.assertFalse(oracle.evaluate(source, self.contract)["passed"])

    def test_real_memory_bound_refuses_large_allocation(self):
        result = oracle.evaluate("def repair(x):\n    return 'x'*1000000000\n", self.contract)
        self.assertFalse(result["passed"])

    def test_real_deadline_refuses_unbounded_work(self):
        result = oracle.evaluate("def repair(x):\n    for i in range(1000000000):\n        x += 1\n    return x\n", self.contract)
        self.assertFalse(result["passed"])
        self.assertIn("deadline", result["reason"])

    def test_child_environment_scrubs_credentials(self):
        original = oracle.subprocess.Popen
        observed = []
        def capture(*args, **kwargs):
            observed.append(kwargs["env"])
            return original(*args, **kwargs)
        with patch.dict(os.environ, {"KIRAAI_API_KEY": "synthetic-secret", "OPENROUTER_API_KEY": "synthetic-secret"}), patch.object(oracle.subprocess, "Popen", capture):
            self.assertTrue(oracle.evaluate("def repair(x):\n    return x*2\n", self.contract)["passed"])
        self.assertNotIn("KIRAAI_API_KEY", observed[0])
        self.assertNotIn("OPENROUTER_API_KEY", observed[0])

    def test_host_launch_error_is_not_an_agent_failure(self):
        with patch.object(oracle.subprocess, "Popen", side_effect=OSError("synthetic host setup failure")):
            with self.assertRaises(OSError):
                oracle.evaluate("def repair(x):\n    return x*2\n", self.contract)

    def test_dataset_each_seed_rejected_and_reference_accepted(self):
        root = Path(__file__).resolve().parents[3]
        sys.path.insert(0, str(root / "evaluation/bench"))
        import run_bench
        entries = run_bench.load_tasks(root / "evaluation/tasks-coding")
        self.assertGreaterEqual(len(entries), 30)
        with tempfile.TemporaryDirectory() as output:
            report = oracle.preflight(entries, root, Path(output))
        self.assertEqual(report["tasks_passed"], len(entries))
        self.assertTrue(all(row["checks"] >= 6 for row in report["per_task"]))


if __name__ == "__main__":
    unittest.main()
