"""Grader tests. No model calls, no benchmark data: every problem here is made up.

  python -I tools/bench/fastworker/test_fastworker.py
"""
import base64
import json
import os
import pickle
import sys
import tempfile
import unittest
import zlib
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent)]

import fw  # noqa: E402
import lcb  # noqa: E402


def pack(tests):
    return base64.b64encode(zlib.compress(pickle.dumps(json.dumps(tests)))).decode()


def row(starter="", func=None, public=(("2 3", "5"),), private=(("10 20", "30"),)):
    def cases(pairs):
        return [{"input": i, "output": o} for i, o in pairs]
    return {"question_id": "t", "question_content": "add", "starter_code": starter,
            "public_test_cases": json.dumps(cases(public)), "private_test_cases": pack(cases(private)),
            "metadata": json.dumps({"func_name": func} if func else {})}


ADD = "a, b = map(int, input().split())\nprint(a + b)\n"
CALL = row("class Solution:\n    def add(self, a, b):\n", "add", (("2\n3", "5"),), (("10\n20", "30"),))


class Grading(unittest.TestCase):
    def test_correct_stdin_passes(self):
        self.assertTrue(lcb.grade(row(), ADD)["passed"])

    def test_main_guard_and_prelude(self):
        code = "def main():\n    print(sum(deque(map(int, input().split()))))\nif __name__ == '__main__':\n    main()\n"
        self.assertTrue(lcb.grade(row(), code)["passed"])

    def test_wrong_answer_fails(self):
        r = lcb.grade(row(), "print(5)\n")
        self.assertEqual((r["passed"], r["reason"], r["tests_passed"]), (False, "wrong_answer", 1))

    def test_functional(self):
        good = "class Solution:\n    def add(self, a: int, b: int) -> int:\n        print('noise')\n        return a + b\n"
        self.assertTrue(lcb.grade(CALL, good)["passed"])
        self.assertEqual(lcb.grade(CALL, good.replace("a + b", "a - b"))["reason"], "wrong_answer")

    def test_tuple_return_counts_as_list(self):
        case = row("class Solution:", "pair", (("1", "[1, 1]"),), (("2", "[2, 2]"),))
        self.assertTrue(lcb.grade(case, "class Solution:\n    def pair(self, x):\n        return x, x\n")["passed"])

    def test_endless_loop_is_cut(self):
        self.assertEqual(lcb.grade(row(), "while True: pass\n", timeout=1)["reason"], "timeout")

    def test_memory_bomb_is_cut(self):
        r = lcb.grade(row(), "x = []\nwhile True: x.append(bytearray(64 << 20))\n")
        self.assertEqual(r["reason"], "memory")

    def test_output_flood_is_cut(self):
        self.assertEqual(lcb.grade(row(), "while True: print('x' * 65536)\n")["reason"], "output_limit")

    def test_child_processes_are_killed(self):
        with tempfile.TemporaryDirectory() as tmp:
            marker = Path(tmp) / "alive"
            later = f"import time; time.sleep(3); open({str(marker)!r}, 'w').close()"
            code = ("import subprocess, sys\n"
                    f"subprocess.Popen([sys.executable, '-c', {later!r}])\n" + ADD)
            self.assertTrue(lcb.grade(row(), code)["passed"])
            import time
            time.sleep(4)
            self.assertFalse(marker.exists())

    def test_no_secrets_in_environment(self):
        with mock.patch.dict(os.environ, {"OPENROUTER_API_KEY": "x"}):
            code = "import os\nif 'OPENROUTER_API_KEY' not in os.environ:\n    " + ADD.replace("\n", "\n    ", 1)
            self.assertTrue(lcb.grade(row(), code)["passed"])

    def test_malicious_pickle_is_blocked(self):
        class Evil:
            def __reduce__(self):
                return (os.getcwd, ())
        payload = base64.b64encode(zlib.compress(pickle.dumps(Evil()))).decode()
        with self.assertRaises(pickle.UnpicklingError):
            lcb.decode_private(payload)

    def test_output_comparison(self):
        self.assertTrue(lcb.same_output(" 1.50 2 \n\n", "1.5 2.0"))
        self.assertFalse(lcb.same_output("50000000000000001", "50000000000000000"))
        self.assertFalse(lcb.same_output("yes", "Yes"))
        self.assertFalse(lcb.same_output("1\n2", "1 2"))

    def test_extract_code(self):
        self.assertEqual(lcb.extract_code("```python\na\n```\ntext\n```python\nb\n```"), "b")
        self.assertEqual(lcb.extract_code("```python\ncut off"), "")


class Report(unittest.TestCase):
    def test_bootstrap_is_deterministic(self):
        diffs = [1] * 30 + [0] * 60 + [-1] * 10
        self.assertEqual(fw.bootstrap_ci(diffs, rounds=500), fw.bootstrap_ci(diffs, rounds=500))
        low, high = fw.bootstrap_ci(diffs, rounds=2000)
        self.assertTrue(0 < low < 0.2 < high)

    def test_infra_is_not_done(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "a.json"
            fw.write_json(path, {"status": "infra"})
            self.assertFalse(fw.done(path))
            fw.write_json(path, {"status": "done"})
            self.assertTrue(fw.done(path))
            self.assertEqual(list(Path(tmp).iterdir()), [path])


class IfBench(unittest.TestCase):
    def test_reference_checker(self):
        src = Path(os.environ.get("FW_HOME", "D:/data/fast-worker")) / "ifbench-src"
        if not src.is_dir():
            self.skipTest("IFBench source not present")
        import ifb
        case = {"key": "x", "prompt": "Say hi.", "instruction_id_list": ["punctuation:no_comma"], "kwargs": [{}]}
        self.assertTrue(ifb.grade(src, case, "Hi there.")["passed"])
        self.assertFalse(ifb.grade(src, case, "Hi, there.")["passed"])
        self.assertFalse(ifb.grade(src, case, "")["passed"])


if __name__ == "__main__":
    unittest.main()
