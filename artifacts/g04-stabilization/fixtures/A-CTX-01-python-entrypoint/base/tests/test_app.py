import unittest
from contextlib import redirect_stdout
from io import StringIO

from app.cli import main


def run(args):
    buffer = StringIO()
    with redirect_stdout(buffer):
        main(args)
    return buffer.getvalue().strip()


class VisibleCliTests(unittest.TestCase):
    def test_basic_summary(self):
        self.assertEqual(run(["1", "2", "3"]), "count=3 sum=6 mean=2.0")

    def test_empty_input(self):
        self.assertEqual(run([]), "count=0 sum=0 mean=None")

    def test_mean_is_rounded_to_two_decimals(self):
        self.assertEqual(run(["1", "2", "2"]), "count=3 sum=5 mean=1.67")

    def test_negative_values(self):
        self.assertEqual(run(["-5", "5"]), "count=2 sum=0 mean=0.0")


if __name__ == "__main__":
    unittest.main()
