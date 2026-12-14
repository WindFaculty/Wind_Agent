"""Unit tests for deepswe_queue (classifier, breaker ratio, failure stages)
and deepswe_report (cost, percentile). Stdlib only; no VM/provider access.

Run: python -I -m unittest tools/bench/test_deepswe_queue.py -v
"""
import importlib.util
import json
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent


def _load(name, filename):
    spec = importlib.util.spec_from_file_location(name, HERE / filename)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


queue = _load("_deepswe_queue_under_test", "deepswe_queue.py")
report = _load("_deepswe_report_under_test", "deepswe_report.py")


def rec(turn="completed", **kw):
    base = {"agent": {"turn": {"state": turn}}}
    base.update(kw)
    return base


def call(ts_ms, error=False):
    payload = {"stop_reason": "error" if error else "tool_calls"}
    if error:
        payload["error"] = "provider overloaded"
    return {"type": "model_call_finished", "ts": ts_ms, "payload": payload}


class ClassifyModeTests(unittest.TestCase):
    def test_never_attempted_normal(self):
        self.assertEqual(queue.classify_mode(None), "normal")
        self.assertEqual(queue.classify_mode({}), "normal")

    def test_resolved_skip(self):
        self.assertEqual(queue.classify_mode(rec(resolved=True, reward={"reward": 1})), "skip")

    def test_valid_completed_skip(self):
        r = rec(eval_status="valid", reward={"reward": 0}, patch_bytes=10)
        self.assertEqual(queue.classify_mode(r), "skip")

    def test_legacy_graded_completed_skip(self):
        r = rec(reward={"reward": 0}, patch_bytes=10)  # no eval_status field
        self.assertEqual(queue.classify_mode(r), "skip")

    def test_legacy_never_ran_eval_is_eval_only(self):
        # adaptix: graded 0 with 0 passed in a 0.3 s eval -> tests never ran.
        r = rec(reward={"reward": 0, "f2p_passed": 0, "p2p_passed": 0}, patch_bytes=10,
                eval_harness={"phases": {"eval": {"elapsed_secs": 0.3}}})
        self.assertEqual(queue.classify_mode(r), "eval_only")
        # csstree-like fast suite with passes stays a valid grade.
        r = rec(reward={"reward": 0, "f2p_passed": 0, "p2p_passed": 16715}, patch_bytes=10,
                eval_harness={"phases": {"eval": {"elapsed_secs": 2.6}}})
        self.assertEqual(queue.classify_mode(r), "skip")

    def test_completed_empty_patch_is_force(self):
        # dasel: turn completed but the patch was lost on VM->host sync.
        r = rec(eval_status="valid", reward={"reward": 0}, patch_bytes=0)
        self.assertEqual(queue.classify_mode(r), "force")

    def test_eval_only_completed_invalid(self):
        r = rec(eval_status="invalid", patch_bytes=10)
        self.assertEqual(queue.classify_mode(r), "eval_only")

    def test_eval_only_timeout_raw_reward(self):
        r = rec(turn="timeout", reward={"raw": "MISSING_REWARD_JSON"}, patch_bytes=10)
        self.assertEqual(queue.classify_mode(r), "eval_only")

    def test_eval_only_completed_missing_eval(self):
        self.assertEqual(queue.classify_mode(rec(patch_bytes=5)), "eval_only")

    def test_eval_only_uses_explicit_patch_bytes(self):
        r = rec(eval_status="invalid")  # no patch_bytes in rec
        self.assertEqual(queue.classify_mode(r, patch_bytes=99), "eval_only")
        self.assertEqual(queue.classify_mode(r, patch_bytes=0), "force")

    def test_timeout_valid_graded_patch_skip(self):
        r = rec(turn="timeout", eval_status="valid", reward={"reward": 0}, patch_bytes=10)
        self.assertEqual(queue.classify_mode(r), "skip")

    def test_force_provider_failure(self):
        r = rec(turn={"state": "failed", "error": "Provider: provider overloaded"})
        r["agent"]["turn"] = {"state": "failed", "error": "model stream idle timeout"}
        self.assertEqual(queue.classify_mode(r, patch_bytes=0), "force")

    def test_force_empty_patch_after_timeout(self):
        self.assertEqual(queue.classify_mode(rec(turn="timeout"), patch_bytes=0), "force")

    def test_force_harness_panic_and_driver_error(self):
        self.assertEqual(queue.classify_mode({"agent": {"error": "no windagent.json (rc=101)"}}), "force")
        self.assertEqual(queue.classify_mode({"error": "boom"}), "force")


class FailureStageTests(unittest.TestCase):
    def test_driver_error_from_exception(self):
        self.assertEqual(queue.failure_stage(None, RuntimeError("x"))[0], "driver_error")

    def test_setup_failed(self):
        r = {"agent": {"aborted_after_setup": True, "phases": {"setup": {"exit": 2}}}}
        self.assertEqual(queue.failure_stage(r, None)[0], "setup_failed")

    def test_provider_error(self):
        r = rec(turn="failed")
        r["agent"]["turn"] = {"state": "failed", "error": "Provider error: model stream idle timeout"}
        self.assertEqual(queue.failure_stage(r, None)[0], "provider_error")

    def test_harness_panic(self):
        r = {"agent": {"error": "no windagent.json (rc=101)"}, "reward": {"reward": 0}}
        self.assertEqual(queue.failure_stage(r, None)[0], "harness_panic")

    def test_agent_timeout(self):
        self.assertEqual(queue.failure_stage(rec(turn="timeout"), None)[0], "agent_timeout")

    def test_eval_invalid(self):
        self.assertEqual(queue.failure_stage(rec(eval_status="invalid"), None)[0], "eval_invalid")
        self.assertEqual(queue.failure_stage(rec(reward={"raw": "x"}), None)[0], "eval_invalid")

    def test_graded_reward_0(self):
        r = rec(reward={"reward": 0}, patch_bytes=10)
        self.assertEqual(queue.failure_stage(r, None)[0], "graded_reward_0")


class WindowStatsTests(unittest.TestCase):
    NOW = 1_800_000_000_000

    def test_ratio_and_window(self):
        entries = [call(self.NOW - 1000, error=True)] * 4 + [call(self.NOW - 1000)] * 6 \
            + [call(self.NOW - 400_000, error=True)] \
            + [{"type": "tool_call", "ts": self.NOW - 1000, "payload": {}}]
        total, errors, ratio = queue.compute_window_stats(entries, self.NOW)
        self.assertEqual((total, errors), (10, 4))
        self.assertAlmostEqual(ratio, 0.4)
        self.assertAlmostEqual(queue.error_ratio(entries, self.NOW), 0.4)

    def test_empty_ratio_zero(self):
        self.assertEqual(queue.compute_window_stats([], self.NOW), (0, 0, 0.0))

    def test_seconds_timestamps_converted(self):
        entries = [{"type": "model_call_finished", "ts": self.NOW // 1000,
                    "payload": {"stop_reason": "tool_calls"}}]
        self.assertEqual(queue.compute_window_stats(entries, self.NOW)[0], 1)


class CircuitBreakerTests(unittest.TestCase):
    NOW = 1_800_000_000.0

    def setUp(self):
        import tempfile
        self.tmp = Path(tempfile.mkdtemp())
        self.runs = self.tmp / "runs"
        (self.runs / "t1" / "agent-out").mkdir(parents=True)

    def _write(self, tid, entries):
        path = self.runs / tid / "agent-out" / "session.jsonl"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("\n".join(json.dumps(e) for e in entries), encoding="utf-8")

    def test_open_halve_close_and_grow(self):
        now = self.NOW
        self._write("t1", [call(int(now * 1000) - 1000, error=True)] * 10)
        br = queue.CircuitBreaker(self.runs, max_workers=4)
        self.assertTrue(br.try_acquire("t1", now))
        br.update(now)
        self.assertEqual(br.state, "open")
        self.assertEqual(br.effective_workers, 2)  # halved from 4
        self.assertFalse(br.try_acquire("t2", now))
        # Provider recovers: fresh successful calls -> close.
        self._write("t1", [call(int((now + 60) * 1000) - 1000)] * 10)
        br.update(now + 60)
        self.assertEqual(br.state, "closed")
        self.assertEqual(br.effective_workers, 2)
        br.update(now + 60 + 599)
        self.assertEqual(br.effective_workers, 2)
        br.update(now + 60 + 600)
        self.assertEqual(br.effective_workers, 3)  # +1 per 10 healthy minutes

    def test_probe_after_10min_no_running_allows_exactly_one(self):
        now = self.NOW
        self._write("t1", [call(int(now * 1000) - 1000, error=True)] * 10)
        br = queue.CircuitBreaker(self.runs, max_workers=2)
        self.assertTrue(br.try_acquire("t1", now))
        br.update(now)
        self.assertEqual(br.state, "open")
        br.release("t1", now)
        br.update(now + 599)
        self.assertEqual(br.state, "open")
        br.update(now + 600)
        self.assertEqual(br.state, "half_open")
        self.assertTrue(br.try_acquire("t2", now + 600))
        self.assertFalse(br.try_acquire("t3", now + 600))  # exactly one probe
        br.release("t2", now + 601)  # no live calls seen: inconclusive
        self.assertEqual(br.state, "open")


class CostPercentileTests(unittest.TestCase):
    def test_cost(self):
        # 800k uncached @0.07/M + 200k cached @0.002/M + 100k out @0.35/M
        self.assertAlmostEqual(report.cost_usd(1_000_000, 200_000, 100_000), 0.0914)
        self.assertEqual(report.cost_usd(0, 0, 0), 0.0)

    def test_cost_clamps_cache_to_input(self):
        self.assertAlmostEqual(report.cost_usd(100, 500, 0), 100 * 0.002 / 1_000_000)

    def test_percentile(self):
        self.assertIsNone(report.percentile([], 50))
        self.assertAlmostEqual(report.percentile([1, 2, 3, 4], 50), 2.5)
        self.assertAlmostEqual(report.percentile([1, 2, 3, 4], 90), 3.7)
        self.assertAlmostEqual(report.median([3, 1, 2]), 2.0)


class PlanAndArgsTests(unittest.TestCase):
    def test_driver_not_loaded_at_import(self):
        # --dry-run must never import-execute the VM-booting driver module.
        self.assertIsNone(queue.deepswe)

    def test_defaults(self):
        args = queue.parse_args([])
        self.assertEqual((args.first, args.workers, args.dry_run, args.only, args.modes),
                         (50, 4, False, None, None))

    def test_modes_flatten(self):
        args = queue.parse_args(["--dry-run", "--first", "3", "--only", "a,b",
                                 "--modes", "eval_only,normal", "--modes", "force"])
        self.assertTrue(args.dry_run)
        self.assertEqual(args.modes, {"eval_only", "normal", "force"})

    def test_plan_queue_modes(self):
        import tempfile
        tmp = Path(tempfile.mkdtemp())
        tasks = tmp / "tasks"
        runs = tmp / "runs"
        for tid in ("aaa-resolved", "bbb-new", "ccc-provider"):
            (tasks / tid).mkdir(parents=True)
            (runs / tid).mkdir(parents=True)
        (runs / "aaa-resolved" / "result.json").write_text(
            json.dumps(rec(resolved=True, reward={"reward": 1})), encoding="utf-8")
        bad = rec(turn="failed")
        bad["agent"]["turn"] = {"state": "failed", "error": "provider overloaded"}
        (runs / "ccc-provider" / "result.json").write_text(json.dumps(bad), encoding="utf-8")
        plan = dict(queue.plan_queue(50, None, runs, tasks))
        self.assertEqual(plan, {"aaa-resolved": "skip", "bbb-new": "normal",
                                "ccc-provider": "force"})
        queued = queue.build_queue(50, None, modes=["normal"], runs_dir=runs, tasks_root=tasks)
        self.assertEqual(queued, [("bbb-new", "normal")])
        forced = queue.build_queue(50, None, runs_dir=runs, tasks_root=tasks, force=True)
        self.assertEqual(forced, [("bbb-new", "force"), ("ccc-provider", "force")])


class FailureRecordTests(unittest.TestCase):
    def test_new_fields_written(self):
        import tempfile
        tmp = Path(tempfile.mkdtemp())
        run_dir = tmp / "runs" / "task-x"
        run_dir.mkdir(parents=True)
        r = rec(eval_status="invalid", eval_invalid_reason="no reward json",
                timeout_reason="agent_timeout", provider_wait_secs=12.5,
                patch_source="git diff", reward={"raw": "MISSING"})
        queue.write_failure_record("task-x", r, None, 42, runs_dir=tmp / "runs")
        text = (run_dir / "FAILURE.md").read_text(encoding="utf-8")
        for needle in ("stage: agent_timeout", "eval_status: invalid",
                       "provider_wait_secs: 12.5", "patch_source: git diff"):
            self.assertIn(needle, text)
        entry = json.loads((tmp / "runs" / "failures.jsonl").read_text(encoding="utf-8"))
        self.assertEqual(entry["eval_status"], "invalid")
        self.assertEqual(entry["provider_wait_secs"], 12.5)
        self.assertEqual(entry["patch_source"], "git diff")


class ReportTests(unittest.TestCase):
    def test_build_report_on_fixture(self):
        import tempfile
        tmp = Path(tempfile.mkdtemp())
        runs = tmp / "runs"
        good = runs / "aaa-good"
        (good / "agent-out").mkdir(parents=True)
        (good / "result.json").write_text(json.dumps({
            "language": "go", "resolved": True, "reward": {"reward": 1},
            "patch_bytes": 120, "agent": {"turn": {"state": "completed"},
            "total_elapsed_secs": 100.0, "agent_elapsed_secs": 80.0,
            "phases": {"setup": {"elapsed_secs": 10.0}}}}), encoding="utf-8")
        (good / "model.patch").write_text("diff --git a/x b/x\n", encoding="utf-8")
        session = [
            {"type": "model_call_finished", "ts": 1,
             "payload": {"input_tokens": 1000, "cache_read_tokens": 400,
                         "output_tokens": 100, "reasoning_tokens": 20,
                         "first_byte_ms": 500, "started": 0, "ended": 2000}},
            {"type": "tool_call", "ts": 2, "payload": {"tool": "run_command"}},
        ]
        (good / "agent-out" / "session.jsonl").write_text(
            "\n".join(json.dumps(s) for s in session), encoding="utf-8")
        (runs / "bbb-missing").mkdir(parents=True)
        text = report.build_report(runs, 50)
        self.assertIn("resolved (raw): 1/2 = 50.0%", text)
        self.assertIn("resolved over valid-graded-with-patch: 1/1 = 100.0%", text)
        self.assertIn("| resolved | 1 |", text)
        self.assertIn("| no_result | 1 |", text)
        self.assertIn("| run_command | 1 |", text)
        self.assertIn("aaa-good", text)


class CommitGateTests(unittest.TestCase):
    def test_unknown_free_commit_never_blocks(self):
        self.assertTrue(queue.commit_allows_start(3, None))

    def test_free_commit_must_cover_recent_starts_and_margin(self):
        need_one = queue.MIN_FREE_COMMIT_MB + queue.VM_COMMIT_MB
        self.assertTrue(queue.commit_allows_start(0, need_one))
        self.assertFalse(queue.commit_allows_start(0, need_one - 1))
        self.assertFalse(queue.commit_allows_start(1, need_one))
        self.assertTrue(queue.commit_allows_start(1, need_one + queue.VM_COMMIT_MB))

    def test_run_queue_holds_tasks_while_commit_is_low(self):
        calls = []
        original = queue.run_one
        queue.run_one = lambda item: (calls.append(item[0]) or (item[0], {"resolved": False}))
        free = iter([0, 0, 10**9, 10**9])
        sleeps = []
        original_sleep = queue.time.sleep
        queue.time.sleep = lambda secs: sleeps.append(secs)
        try:
            queue.run_queue([("t1", "normal")], 1,
                            free_commit=lambda: next(free, 10**9))
        finally:
            queue.run_one = original
            queue.time.sleep = original_sleep
        self.assertEqual(calls, ["t1"])
        self.assertGreaterEqual(len(sleeps), 2)


if __name__ == "__main__":
    unittest.main()
