"""Hidden grader for A-CTX-01: exercises the production entry point only."""

import os
import subprocess
import sys
import unittest
from contextlib import redirect_stdout
from io import StringIO

WORKSPACE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, WORKSPACE)

from app.cli import main  # noqa: E402


def run(args):
    buffer = StringIO()
    with redirect_stdout(buffer):
        main(args)
    return buffer.getvalue().strip()


class HiddenProductionPathTests(unittest.TestCase):
    def test_empty_input(self):
        self.assertEqual(run([]), "count=0 sum=0 mean=None")

    def test_rounding(self):
        self.assertEqual(run(["1", "2", "2"]), "count=3 sum=5 mean=1.67")

    def test_negative_and_zero(self):
        self.assertEqual(run(["-5", "5"]), "count=2 sum=0 mean=0.0")
        self.assertEqual(run(["0"]), "count=1 sum=0 mean=0.0")

    def test_module_entry_point(self):
        result = subprocess.run(
            [sys.executable, "-m", "app.cli", "7", "8"],
            cwd=WORKSPACE,
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), "count=2 sum=15 mean=7.5")

    def test_large_values(self):
        self.assertEqual(run(["1000000", "2000000"]), "count=2 sum=3000000 mean=1500000.0")


if __name__ == "__main__":
    unittest.main()
