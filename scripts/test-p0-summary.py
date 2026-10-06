"""Check that partial, unmapped and duplicated test evidence stays incomplete."""
import importlib.util
import json
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("summary", Path(__file__).with_name("summarize-p0-tests.py"))
summary = importlib.util.module_from_spec(spec)
spec.loader.exec_module(summary)

ARTIFACTS = {"a.exe": {"package": "wind-adapters", "source": "tests/a.rs", "target": "a"}}
RUN = {"status": "FINISHED", "exit_code": 101}
LOG = """     Running tests\\a.rs (target\\debug\\deps\\a.exe)
running 2 tests
test first ... ok
test second ... FAILED
test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.1s
"""


class EvidenceChecks(unittest.TestCase):
    def test_failed_but_completed_run_has_explicit_unknown(self):
        result = summary.summarize(LOG, ARTIFACTS, RUN)
        self.assertTrue(result["complete"])
        self.assertEqual(result["totals"]["failed"], 1)
        self.assertEqual(result["wind_adapters"]["totals"]["passed"], 1)
        self.assertEqual(result["targets"][0]["failures"][0]["primary"], "UNKNOWN")

    def test_truncated_result_is_incomplete(self):
        self.assertFalse(summary.summarize(LOG.split("test result:")[0], ARTIFACTS, RUN)["complete"])

    def test_missing_expected_binary_is_incomplete(self):
        self.assertFalse(summary.summarize(LOG, dict(ARTIFACTS, **{"b.exe": {}}), RUN)["complete"])

    def test_unmapped_binary_is_incomplete(self):
        self.assertFalse(summary.summarize(LOG.replace("a.exe", "b.exe"), ARTIFACTS, RUN)["complete"])

    def test_duplicate_execution_is_incomplete(self):
        self.assertFalse(summary.summarize(LOG + LOG, ARTIFACTS, RUN)["complete"])

    def test_timeout_is_incomplete(self):
        self.assertFalse(summary.summarize(LOG, ARTIFACTS, {"status": "FINISHED", "exit_code": 124})["complete"])

    def test_failure_count_without_identity_is_incomplete(self):
        self.assertFalse(summary.summarize(LOG.replace("test second ... FAILED\n", ""), ARTIFACTS, RUN)["complete"])

    def test_empty_transcript_is_incomplete(self):
        self.assertFalse(summary.summarize("", {}, RUN)["complete"])

    def test_missing_doctest_is_incomplete(self):
        self.assertFalse(summary.summarize(LOG, ARTIFACTS, RUN, {"wind_adapters": "wind-adapters"})["complete"])

    def test_review_cannot_classify_an_unobserved_failure(self):
        result = summary.summarize(LOG, ARTIFACTS, RUN)
        with self.assertRaises(ValueError):
            summary.apply_classifications(result, {"classifications": [{"package": "other", "target": "a", "test": "second"}]})

    def test_stderr_interleaving_can_recover_identity_from_failure_body(self):
        raw = LOG.replace("test second ... FAILED", "test second ... child stderr\nFAILED\n---- second stdout ----")
        self.assertTrue(summary.summarize(raw, ARTIFACTS, RUN)["complete"])

    def test_abbreviated_cargo_package_id_resolves_the_real_manifest(self):
        source = Path(__file__).resolve().parent.parent / "infrastructure/adapters/wind-adapters/src/lib.rs"
        item = {"reason": "compiler-artifact", "package_id": "path+file:///repo/wind-adapters#0.1.0",
                "executable": "target/debug/a.exe", "profile": {"test": True},
                "target": {"src_path": str(source), "name": "a", "kind": ["lib"]}}
        self.assertEqual(summary.artifact_map(json.dumps(item))["a.exe"]["package"], "wind-adapters")


if __name__ == "__main__":
    unittest.main()
