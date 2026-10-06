"""Negative controls for declared dependencies silently disappearing."""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import admission


class RequirementAdmissionTests(unittest.TestCase):
    def classify(self, requirements):
        task = {"task_id": "requirement-canary", "domain": "canary",
                "requirements": requirements}
        return admission.classify_blocked(task, {}, lambda kind, value: True)

    def test_non_table_entries_cannot_be_filtered_out(self):
        for requirements in ([7], ["dependency"], [True], [None],
                             [{"env": "AVAILABLE"}, 7],
                             [7, {"env": "AVAILABLE"}]):
            with self.subTest(requirements=requirements):
                result = self.classify(requirements)
                self.assertIsNotNone(result)
                self.assertEqual(result.state, admission.BLOCKED_EXTERNAL)
                self.assertEqual(result.task_id, "requirement-canary")
                self.assertIn("must be a table", result.detail)

    def test_satisfied_table_and_list_remain_admissible(self):
        for requirements in ({"env": "AVAILABLE"}, [{"env": "AVAILABLE"}], []):
            with self.subTest(requirements=requirements):
                self.assertIsNone(self.classify(requirements))

    def test_absent_requirements_remain_admissible(self):
        self.assertIsNone(admission.classify_blocked({}, {}, lambda *_: False))

    def test_unavailable_requirement_still_blocks(self):
        result = admission.classify_blocked(
            {"requirements": [{"env": "ABSENT"}]}, {}, lambda *_: False)
        self.assertEqual(result.state, admission.BLOCKED_EXTERNAL)


if __name__ == "__main__":
    unittest.main()
