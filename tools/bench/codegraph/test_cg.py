import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import cg  # noqa: E402

TASK = {"answer": ["a/b.rs#Foo.execute", "a/b.rs#Bar.execute", "a/c.rs#run"]}


def reply(*items):
    import json
    return "Giải thích {\"answer\": [\"sai\"]}\n" + json.dumps({"answer": list(items)})


class Grade(unittest.TestCase):
    def test_exact_set_in_any_order_and_spelling(self):
        text = reply("a/c.rs#run()", "`a/b.rs#Bar::execute`", "./a\\b.rs#Foo.execute")
        self.assertTrue(cg.grade(TASK, text)["correct"])

    def test_missing_owner_counts_only_when_unambiguous(self):
        self.assertEqual(cg.grade({"answer": ["a#Foo.x"]}, reply("a#x"))["correct"], True)
        self.assertFalse(cg.grade(TASK, reply("a/b.rs#execute", "a/c.rs#run"))["correct"])

    def test_wrong_owner_extra_items_and_no_answer_fail(self):
        self.assertFalse(cg.grade({"answer": ["a#Foo.x"]}, reply("a#Baz.x"))["correct"])
        extra = cg.grade({"answer": ["a#x"]}, reply("a#x", "a#y"))
        self.assertEqual((extra["correct"], extra["precision"]), (False, 0.5))
        self.assertFalse(cg.grade(TASK, "không biết")["parsed"])

    def test_files_match_as_paths(self):
        self.assertTrue(cg.grade({"answer": ["a/b.rs"]}, reply("a/b.rs"))["correct"])

    def test_tasks_are_complete(self):
        self.assertEqual((len(cg.tasks("all")), len(cg.tasks("held_out"))), (30, 10))


if __name__ == "__main__":
    unittest.main()
