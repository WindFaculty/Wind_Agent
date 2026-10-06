#!/usr/bin/env python3
"""Adversarial offline checks for parity reports; makes no model calls."""
import copy
import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import parity
import manifest
import claude_runner


def row(task="task", verdict="solved", repeat=0, arm="windagent-runtime"):
    return dict(task_id=task, verdict=verdict, repeat_index=repeat, arm=arm,
                is_model_measurement=True, physical_model_attempts=1, split="REGRESSION")


def conditions(tasks=("task",)):
    values = {field: "fixed" for field in manifest.PINNED_FIELDS if field != "config_digest"}
    values["task_ids"] = list(tasks)
    return manifest.build_manifest(**values)


class ParityChecks(unittest.TestCase):
    def setUp(self):
        self.protocol = parity.load_protocol()

    def arms(self, records=None):
        records = [row()] if records is None else records
        return [dict(arm=name, records=[dict(r, arm=name) for r in records],
                     manifest=conditions(tuple(sorted({r['task_id'] for r in records}))))
                for name in ("windagent-runtime", "claude-cli")]

    def test_unknown_both_sides_does_not_establish_equality(self):
        left = conditions()
        left["model"] = manifest.unknown("actual routed model missing")
        result = parity.assess_mode_a(left, copy.deepcopy(left))
        self.assertFalse(result["comparable"])
        self.assertTrue(any(x["field"] == "model" for x in result["blocking"]))

    def test_different_model_is_not_harness_comparable(self):
        left, right = conditions(), conditions()
        right["model"] = manifest.known("another model")
        self.assertFalse(parity.assess_mode_a(left, right)["comparable"])

    def test_opencode_registration_preserves_original_protocol_and_safety_gates(self):
        path = parity.DEFAULT_PROTOCOL.with_name("parity-protocol-opencode-v2.json")
        registered = parity.load_protocol(path)
        self.assertEqual(self.protocol["version"], "parity-protocol-v1")
        self.assertNotIn("opencode-cli", self.protocol["arms"])
        self.assertIn("opencode-cli", registered["arms"])
        self.assertEqual(registered["minimum_evidence"], self.protocol["minimum_evidence"])
        self.assertFalse(registered["corpus"]["parity_claim_allowed"])

    def test_opencode_registration_refuses_a_missing_arm(self):
        altered = copy.deepcopy(self.protocol)
        altered["version"] = "parity-protocol-v2-opencode"
        with self.assertRaises(parity.ProtocolError):
            parity.validate_protocol(altered)
        altered["arms"] = None
        with self.assertRaises(parity.ProtocolError):
            parity.validate_protocol(altered)

    def test_repeats_do_not_inflate_task_denominator(self):
        records = [row(repeat=i) for i in range(3)]
        summary = parity.summarise_arm(records)
        self.assertEqual(summary["raw"]["usable_verdicts"], 1)
        self.assertEqual(summary["raw"]["records"], 3)
        paired = parity.paired_comparison(records, records, self.protocol)
        self.assertEqual(paired["paired_n"], 1)

    def test_unknown_first_repeat_cannot_be_replaced_by_later_success(self):
        records = [row(verdict="unknown"), row(repeat=1)]
        self.assertEqual(parity.summarise_arm(records)["raw"]["unknown"], 1)
        self.assertEqual(parity.paired_comparison(records, [row()], self.protocol)["paired_n"], 0)

    def test_binomial_exact_is_symmetric(self):
        for successes in range(11):
            self.assertAlmostEqual(parity._binomial_two_sided_exact(successes, 10),
                                   parity._binomial_two_sided_exact(10-successes, 10))
        self.assertAlmostEqual(parity._binomial_two_sided_exact(0, 10), 2/1024)

    def test_unknown_measurement_has_no_zero_score(self):
        summary = parity.summarise_arm([row(verdict="unknown")])
        self.assertIsNone(summary["rate"])
        self.assertEqual(summary["raw"]["failed"], 0)

    def test_cli_estimate_is_not_verified_provider_cost(self):
        r = row()
        r["cost"] = dict(total_usd=0.0, verified=True, source="cli_estimate")
        self.assertFalse(parity.summarise_arm([r])["cost"]["complete"])
        r["cost"]["source"] = "provider_billing"
        self.assertEqual(parity.summarise_arm([r])["cost"]["total_usd"], 0)

    def test_nonfinite_cost_is_unknown(self):
        for amount in (float("nan"), float("inf"), -1, True):
            r = row()
            r["cost"] = dict(total_usd=amount, verified=True, source="provider_billing")
            self.assertFalse(parity.summarise_arm([r])["cost"]["complete"])

    def test_duplicate_task_repeat_is_refused(self):
        left, right = self.arms([row(), row()])
        with self.assertRaises(parity.ProtocolError):
            parity.compare_arms(self.protocol, "A", left, right)

    def test_source_qa_never_earns_parity(self):
        left, right = self.arms()
        result = parity.compare_arms(self.protocol, "A", left, right)
        self.assertFalse(result["verdict"]["may_claim_parity"])

    def test_product_comparison_requires_actual_settings(self):
        left, right = self.arms()
        left["manifest"]["model"] = manifest.unknown("requested model only")
        result = parity.compare_arms(self.protocol, "B", left, right)
        self.assertEqual(result["verdict"]["verdict"], "INCONCLUSIVE")
        self.assertFalse(result["verdict"]["comparable"])

    def test_evidence_gates_cannot_be_disabled(self):
        for field in ("require_full_coverage_per_arm", "require_both_arms_model_measured"):
            protocol = copy.deepcopy(self.protocol)
            protocol["minimum_evidence"][field] = False
            with self.assertRaises(parity.ProtocolError):
                parity.validate_protocol(protocol)

    def test_holdout_allowed_for_evaluation_but_not_tuning(self):
        parity.validate_protocol(self.protocol)
        protocol = copy.deepcopy(self.protocol)
        protocol["purpose"] = "tuning"
        with self.assertRaises(parity.ProtocolError):
            parity.validate_protocol(protocol)

    def test_cannot_register_unimplemented_repeat_method(self):
        protocol = copy.deepcopy(self.protocol)
        protocol["statistical_method"]["repeat_handling"]["collapse"] = "all_repeats"
        with self.assertRaises(parity.ProtocolError):
            parity.validate_protocol(protocol)

    def test_physical_counter_must_be_a_positive_integer(self):
        for count in (None, 0, True, 1.5):
            r = row()
            r["physical_model_attempts"] = count
            self.assertTrue(parity.fake_model_calls([r]))

    def test_cli_provider_errors_are_unknown(self):
        output = json.dumps(dict(subtype="error", is_error=True,
                                 result="API Error: No endpoints found"))
        parsed = claude_runner.parse_result(output, 1, {}, "task")
        self.assertEqual(parsed["verdict"], "unknown")
        self.assertIn("provider_error", parsed["failure"]["secondary"])
        self.assertIsNone(parsed["cost"]["total_usd"])

    def test_cli_arm_has_read_only_tool_surface(self):
        argv = claude_runner.cli_command("claude", Path.cwd())
        self.assertEqual(argv[argv.index("--tools")+1], "Read,Grep,Glob")
        self.assertIn("--setting-sources", argv)
        self.assertNotIn("--dangerously-skip-permissions", argv)


if __name__ == "__main__":
    unittest.main(verbosity=2)
