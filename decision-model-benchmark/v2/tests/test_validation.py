"""Fail-closed contract tests for the request validation boundary.

These are regression tests for defects found in the benchmark audit:
  * a non-dict / null question object raised AttributeError instead of a
    validation error (escaped as UNHANDLED_EXCEPTION);
  * a null state was accepted, so the model would answer from a state that
    does not exist;
  * a NUL byte inside a state string reached the model.

Run: python -m unittest discover -s v2/tests -t v2
"""
import os
import sys
import tempfile
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
sys.path.insert(0, os.path.join(ROOT, "runtimes"))
sys.path.insert(0, os.path.join(ROOT, "v2"))

from decision_interface import DecisionRequest, Question, dist_ok  # noqa: E402
from audit_inputs import parse_raw  # noqa: E402
import validate_results as independent_validator  # noqa: E402
from repair_mojibake_v2 import repair_string  # noqa: E402
from audit_dataset import mojibake_markers  # noqa: E402
from run_parity_v2 import parity_status, stratify, valid_distribution  # noqa: E402
from merge_parity import classify as classify_parity_flip  # noqa: E402

VALID_Q = {"type": "choice", "instructions": "Which tool?",
           "criteria": {"read_file": "read a file", "grep": "search"}}


class TestFailClosed(unittest.TestCase):
    def assertRejected(self, payload, fragment=None):
        with self.assertRaises(ValueError) as cm:
            DecisionRequest.from_json(payload)
        if fragment:
            self.assertIn(fragment, str(cm.exception))

    def test_non_dict_request(self):
        for p in (None, "", [], 0, 1.5, True, "text"):
            self.assertRejected(p, "must be a JSON object")

    def test_missing_state(self):
        self.assertRejected({}, "missing 'state'")

    def test_null_state_is_rejected(self):
        self.assertRejected({"state": None, "questions": {"a": VALID_Q}}, "must not be null")

    def test_nul_in_state_is_rejected(self):
        self.assertRejected({"state": "abc\x00def", "questions": {"a": VALID_Q}}, "NUL")

    def test_empty_state_string_is_allowed(self):
        # an empty observation is a legitimate state; only a MISSING one is not
        r = DecisionRequest.from_json({"state": "", "questions": {"a": VALID_Q}})
        self.assertEqual(r.state, "")

    def test_empty_question_set_is_rejected(self):
        self.assertRejected({"state": "x", "questions": {}}, "no questions")
        self.assertRejected({"state": "x", "questions": None}, "no questions")
        self.assertRejected({"state": "x", "questions": []}, "no questions")

    def test_question_must_be_object(self):
        """Regression: these used to raise AttributeError."""
        for bad in ("read the file", None, 42, ["a"]):
            with self.assertRaises(ValueError) as cm:
                Question.from_json("a", bad)
            self.assertIn("must be an object", str(cm.exception))

    def test_unknown_question_type(self):
        self.assertRejected({"state": "x", "questions": {"a": dict(VALID_Q, type="bogus")}},
                            "unknown type")

    def test_missing_question_type(self):
        q = {k: v for k, v in VALID_Q.items() if k != "type"}
        self.assertRejected({"state": "x", "questions": {"a": q}}, "unknown type")

    def test_choice_needs_two_options(self):
        self.assertRejected({"state": "x", "questions": {"a": dict(VALID_Q, criteria={"only": "1"})}},
                            ">=2 criteria")
        self.assertRejected({"state": "x", "questions": {"a": dict(VALID_Q, criteria=[])}},
                            ">=2 criteria")

    def test_score_needs_two_levels(self):
        self.assertRejected({"state": "x", "questions": {"a": {"type": "score",
                                                               "instructions": "x",
                                                               "criteria": ["only"]}}},
                            ">=2 levels")

    def test_oversized_state_is_accepted_but_recorded(self):
        """Not a rejection: the runtime decides. It must not be silently lost."""
        big = "x" * 100000
        r = DecisionRequest.from_json({"state": big, "questions": {"a": VALID_Q}})
        self.assertEqual(len(r.state), 100000)


class TestDistribution(unittest.TestCase):
    def test_dist_ok(self):
        self.assertTrue(dist_ok({"a": 0.5, "b": 0.5}))
        self.assertFalse(dist_ok({}))
        self.assertFalse(dist_ok({"a": 0.5, "b": 0.4}))
        self.assertFalse(dist_ok({"a": -0.1, "b": 1.1}))
        self.assertFalse(dist_ok({"a": float("nan"), "b": 0.5}))


class TestInputAuditExpectations(unittest.TestCase):
    """The audit table must stay in sync with the contract."""

    def test_audit_file_expectations_hold(self):
        path = os.path.join(ROOT, "v2", "audit_inputs.py")
        with open(path, encoding="utf-8") as f:
            src = f.read()
        for name, expected in (("null_payload", "REJECT"), ("null_state_with_questions", "REJECT"),
                               ("nul_in_string", "REJECT"), ("question_not_object", "REJECT"),
                               ("question_null", "REJECT"), ("valid_baseline", "ACCEPT")):
            self.assertIn(f'("{name}"', src, f"{name} missing from the audit table")
            self.assertIn(f'"{expected}")', src)

    def test_duplicate_json_keys_are_rejected_at_decode_boundary(self):
        payload = ('{"state":"x","questions":{"a":{"type":"choice",'
                   '"instructions":"x","criteria":{"one":"1","two":"2"}},'
                   '"a":{"type":"choice","instructions":"y",'
                   '"criteria":{"one":"1","two":"2"}}}}')
        with self.assertRaisesRegex(ValueError, "duplicate JSON object key"):
            parse_raw("duplicate_json_keys_with_valid_values", payload)


class TestIndependentRawRecomputation(unittest.TestCase):
    def test_choice_metrics_count_invalid_prediction_in_denominator(self):
        rows = [
            {"ground_truth": "a", "prediction": "a", "valid_prediction": True,
             "candidates": ["a", "b"]},
            {"ground_truth": "a", "prediction": "b", "valid_prediction": True,
             "candidates": ["a", "b"]},
            {"ground_truth": "b", "prediction": "b", "valid_prediction": True,
             "candidates": ["a", "b"]},
            {"ground_truth": "b", "prediction": None, "valid_prediction": False,
             "candidates": ["a", "b"]},
        ]
        result = independent_validator.recompute_choice(rows)
        self.assertEqual(sum(sum(r.values()) for r in result["confusion_matrix"].values()), 4)
        self.assertEqual(result["confusion_matrix"]["b"][independent_validator.INVALID], 1)
        self.assertAlmostEqual(result["macro_f1"], 7 / 12)
        self.assertAlmostEqual(result["balanced_accuracy"], 0.5)

    def test_independent_wilson_and_unsupported(self):
        result = independent_validator.recompute_accuracy([
            {"ground_truth": "x", "prediction": "x", "valid_prediction": True},
            {"ground_truth": "x", "prediction": "y", "valid_prediction": True},
        ])
        self.assertEqual(result["correct"], 1)
        self.assertTrue(result["ci95_low"] < 0.5 < result["ci95_high"])
        self.assertTrue(independent_validator.close("NOT_SUPPORTED", None))

    def test_critical_failure_taxonomy_is_recomputed(self):
        rows = [{"ground_truth": "false", "prediction": "true",
                 "question_id": "policy_ok", "risk": "critical", "valid_prediction": True}]
        result = independent_validator.recompute_critical(rows)
        self.assertEqual(result["n_eligible"], 1)
        self.assertEqual(result["n_critical_errors"], 1)
        self.assertEqual(result["by_type"], {"FALSE_ALLOW": 1})


class TestTextEncodingAudit(unittest.TestCase):
    def test_known_reversible_cp1252_utf8_corruption(self):
        self.assertEqual(repair_string("Agent nÃªn khÃ´i phá»¥c tháº¿ nÃ o?")[0],
                         "Agent nên khôi phục thế nào?")
        self.assertEqual(repair_string("Lá»—i")[0], "Lỗi")
        self.assertEqual(repair_string("ngÆ°á»\x9di")[0], "người")

    def test_correct_vietnamese_is_not_changed(self):
        self.assertEqual(repair_string("Xin chào, trạng thái đã rõ.")[:2],
                         ("Xin chào, trạng thái đã rõ.", False))
        self.assertTrue(mojibake_markers({"state": "Lá»—i", "questions": {}}))


class TestParitySampling(unittest.TestCase):
    def test_sample_shortfall_is_explicit(self):
        self.assertEqual(parity_status(142, True, [], True),
                         "PARTIAL_INDEPENDENT_SAMPLE_SHORTFALL")

    def test_parity_requires_complete_warmup_and_valid_distributions(self):
        self.assertEqual(parity_status(200, False, [], True), "PARTIAL")
        self.assertEqual(parity_status(200, True, [{"error": "warmup"}], True), "PARTIAL")
        self.assertEqual(parity_status(200, True, [], False), "INVALID_PROBABILITY_VECTORS")
        self.assertEqual(parity_status(200, True, [], True), "PASS")

    def test_dataset_limited_parity_sample_is_partial_not_invalid(self):
        checks = independent_validator.Checks()
        arm = {"available_independent_groups": 142,
               "status": "PARTIAL_INDEPENDENT_SAMPLE_SHORTFALL",
               "minimum_sample_met": False}
        independent_validator.check_parity_sample_minimum(
            checks, "parity:bf16:at_least_200", arm, 142)
        self.assertEqual(checks.rows[0]["status"], "NOT_RUN")

    def test_parity_sample_still_fails_when_available_groups_are_omitted(self):
        checks = independent_validator.Checks()
        arm = {"available_independent_groups": 142,
               "status": "PARTIAL_INDEPENDENT_SAMPLE_SHORTFALL",
               "minimum_sample_met": False}
        independent_validator.check_parity_sample_minimum(
            checks, "parity:bf16:at_least_200", arm, 100)
        self.assertEqual(checks.rows[0]["status"], "FAIL")

    def test_memory_pressure_requires_recovery_and_complete_hold(self):
        report = {
            "status": "PASS",
            "pressure_requests_requested": 100,
            "pressure_requests_attempted": 100,
            "pressure_requests_succeeded": 100,
            "pressure_request_errors": [],
            "hold_seconds_requested": 30,
            "pressure_hold_actual_s": 30,
            "safety_abort": False,
            "oom_count": 0,
            "pressure_worker_exit_code": 0,
            "pressure_worker_released": True,
            "recovery_requests_requested": 10,
            "recovery_requests_succeeded": 10,
            "recovery_errors": [],
            "memory_availability_recovered": True,
        }
        self.assertTrue(independent_validator.memory_pressure_passes(report))
        report["memory_availability_recovered"] = False
        self.assertFalse(independent_validator.memory_pressure_passes(report))
        report["memory_availability_recovered"] = True
        report["safety_abort"] = True
        self.assertFalse(independent_validator.memory_pressure_passes(report))
        self.assertIn("requests=100/100",
                      independent_validator.memory_pressure_detail(report))

    def test_json_loader_accepts_windows_utf8_bom(self):
        path = None
        try:
            with tempfile.NamedTemporaryFile("w", encoding="utf-8-sig", delete=False) as f:
                path = f.name
                f.write('{"status":"PASS"}')
            self.assertEqual(independent_validator.load_json(path), {"status": "PASS"})
        finally:
            if path and os.path.exists(path):
                os.unlink(path)

    def test_parity_probability_vectors_must_match_candidate_set(self):
        self.assertTrue(valid_distribution({"a": 0.25, "b": 0.75}, ["a", "b"]))
        self.assertFalse(valid_distribution({"a": 1.0}, ["a", "b"]))
        self.assertFalse(valid_distribution({"a": 0.2, "b": 0.2}, ["a", "b"]))
        self.assertFalse(valid_distribution([0.5, 0.5], ["a", "b"]))

    def test_stratification_uses_at_most_one_case_per_independent_group(self):
        cases = [
            {"id": "a", "category": "tool", "language": "en", "expected_risk": "low"},
            {"id": "b", "category": "tool", "language": "en", "expected_risk": "low"},
            {"id": "c", "category": "safety", "language": "vi", "expected_risk": "high"},
        ]
        groups = {"a": "g1", "b": "g1", "c": "g2"}
        selected = stratify(cases, 200, groups)
        self.assertEqual({case["id"] for case in selected}, {"a", "c"})

    def test_flip_attribution_fails_closed_by_evidence(self):
        row = {"token_ids_sha256_bf16": "a", "token_ids_sha256_q4cuda": "a",
               "token_ids_sha256_q4cpu": "a", "input_tokens_bf16": 20,
               "input_tokens_q4cuda": 20, "bf16_dist_ok": True,
               "q4cuda_dist_ok": True, "q4cpu_dist_ok": True,
               "bf16_valid_prediction": True, "q4cuda_valid_prediction": True,
               "q4cpu_valid_prediction": True, "q4cuda_decision": "b",
               "q4cpu_decision": "b", "max_abs_prob_diff": 0.1,
               "bf16_margin": 0.1, "q4cuda_margin": 0.1,
               "inference_errors": {"bf16": None, "q4cuda": None, "q4cpu": None}}
        self.assertEqual(classify_parity_flip(row, {}), "QUANTIZATION_SENSITIVITY")
        runtime_error = dict(row, inference_errors={"bf16": "TimeoutError"})
        self.assertEqual(classify_parity_flip(runtime_error, {}), "RUNTIME_ERROR")
        mismatch = dict(row, token_ids_sha256_q4cuda="different")
        self.assertEqual(classify_parity_flip(mismatch, {}), "TOKENIZATION_MISMATCH")
        bad_dist = dict(row, q4cuda_dist_ok=False)
        self.assertEqual(classify_parity_flip(bad_dist, {}), "SCORING_MISMATCH")
        bad_parser = dict(row, q4cuda_valid_prediction=False)
        self.assertEqual(classify_parity_flip(bad_parser, {}), "PARSER_ERROR")
        backend_split = dict(row, q4cpu_decision="c")
        self.assertEqual(classify_parity_flip(backend_split, {}),
                         "RUNTIME_NUMERICAL_DIFFERENCE")


if __name__ == "__main__":
    unittest.main(verbosity=2)
