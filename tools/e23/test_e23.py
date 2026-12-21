"""Offline tests for tools/e23 (no real network, no model, no window).

Run from the repo root:
  python -I tools/e23/test_e23.py
Set WINDAGENT_HOST_BIN to also run the E14/E15/E18 drivers against a built
runtime-host (still loopback mock only, no model/network).
"""
from __future__ import annotations

import contextlib
import io
import json
import os
import sys
import tempfile
import unittest
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import driver  # noqa: E402
import e23lib  # noqa: E402
import mock_provider  # noqa: E402
import prepare_repo  # noqa: E402
from redact import assert_no_obvious_secret, redact_text, redact_value  # noqa: E402


def post_chat(port: int, messages: list[dict], model: str = "e23-mock") -> tuple[int, str]:
    body = json.dumps({"model": model, "messages": messages, "stream": True}).encode("utf-8")
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}/v1/chat/completions",
        data=body,
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    with urllib.request.urlopen(request, timeout=10) as response:
        return response.status, response.read().decode("utf-8")


def sse_decisions(raw: str) -> list[dict]:
    events = []
    for line in raw.splitlines():
        if line.startswith("data: ") and line != "data: [DONE]":
            events.append(json.loads(line[len("data: "):]))
    return events


def first_tool_call(events: list[dict]) -> tuple[str, dict]:
    for event in events:
        for choice in event.get("choices") or []:
            for call in (choice.get("delta") or {}).get("tool_calls") or []:
                return call["function"]["name"], json.loads(call["function"]["arguments"])
    raise AssertionError("no tool call in SSE response")


def first_text(events: list[dict]) -> str:
    return "".join(
        (choice.get("delta") or {}).get("content", "")
        for event in events
        for choice in event.get("choices") or []
    )


class RedactTests(unittest.TestCase):
    def test_redacts_secret_shapes_and_keys(self):
        raw = "Bearer abcdefgh123456 wao_0123456789abcdef sk-test12345678 gh_" + "a" * 20
        cleaned = redact_text(raw)
        self.assertNotIn("wao_", cleaned)
        self.assertNotIn("sk-test", cleaned)
        self.assertNotIn("abcdefgh123456", cleaned)
        assert_no_obvious_secret(cleaned)
        value = redact_value(
            {
                "token": "secret-value",
                "approval_token": "abc",
                "webhook_secret": "xyz",
                "input_tokens": 42,
                "nested": {"api_key": "k", "text": "Bearer abcdefgh123456"},
            }
        )
        self.assertEqual(value["token"], "<redacted>")
        self.assertEqual(value["approval_token"], "<redacted>")
        self.assertEqual(value["webhook_secret"], "<redacted>")
        self.assertEqual(value["input_tokens"], 42)
        self.assertEqual(value["nested"]["api_key"], "<redacted>")
        self.assertNotIn("abcdefgh123456", json.dumps(value))

    def test_keeps_normal_text(self):
        self.assertEqual(redact_text("Đã hoàn thành 3 task."), "Đã hoàn thành 3 task.")


class PrepareRepoTests(unittest.TestCase):
    def test_prepare_repo_creates_valid_fixture(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp) / "repo-e23"
            info = prepare_repo.prepare_repo(repo)
            self.assertTrue((repo / "noteslib.py").is_file())
            self.assertTrue((repo / "notes.py").is_file())
            self.assertTrue((repo / "tests" / "test_notes.py").is_file())
            self.assertTrue((repo / ".e23-fail-once").is_file())
            self.assertTrue((repo / ".e23-fixture.json").is_file())
            self.assertEqual(len(info["revision"]), 40)
            result = prepare_repo.run_tests(repo)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            with self.assertRaises(FileExistsError):
                prepare_repo.prepare_repo(repo)
            info2 = prepare_repo.prepare_repo(repo, force=True)
            self.assertEqual(len(info2["revision"]), 40)
            self.assertTrue((repo / ".e23-fail-once").is_file())
            result2 = prepare_repo.run_tests(repo)
            self.assertEqual(result2.returncode, 0, result2.stdout + result2.stderr)


class MockProviderTests(unittest.TestCase):
    def test_e14_state_machine_and_worker(self):
        provider = mock_provider.ScenarioMockProvider("e14", port=0).start()
        try:
            port = provider.port
            status, raw = post_chat(port, [{"role": "user", "content": "Bắt đầu"}])
            self.assertEqual(status, 200)
            name, args = first_tool_call(sse_decisions(raw))
            self.assertEqual(name, "orch_plan")
            self.assertEqual(len(args["tasks"]), 3)
            self.assertEqual(args["tasks"][1]["deps"], ["a"])

            messages = [
                {"role": "user", "content": "Bắt đầu"},
                {
                    "role": "assistant",
                    "tool_calls": [
                        {
                            "id": "call-0",
                            "type": "function",
                            "function": {"name": "orch_plan", "arguments": json.dumps(args)},
                        }
                    ],
                },
                {
                    "role": "tool",
                    "tool_call_id": "call-0",
                    "content": json.dumps(
                        {
                            "run_id": "run_1",
                            "created_run": True,
                            "tasks": [
                                {"id": "task_a", "key": "a", "state": "ready", "deps": []},
                                {"id": "task_b", "key": "b", "state": "pending", "deps": ["task_a"]},
                                {"id": "task_c", "key": "c", "state": "pending", "deps": ["task_a"]},
                            ],
                        }
                    ),
                },
            ]
            _, raw = post_chat(port, messages)
            name, _ = first_tool_call(sse_decisions(raw))
            self.assertEqual(name, "orch_status")

            messages += [
                {
                    "role": "assistant",
                    "tool_calls": [
                        {"id": "call-1", "type": "function", "function": {"name": "orch_status", "arguments": "{}"}}
                    ],
                },
                {
                    "role": "tool",
                    "tool_call_id": "call-1",
                    "content": json.dumps(
                        {
                            "tasks": [
                                {"id": "task_a", "state": "ready"},
                                {"id": "task_b", "state": "pending"},
                                {"id": "task_c", "state": "pending"},
                            ],
                            "ready_tasks": ["task_a"],
                            "gates": [],
                        }
                    ),
                },
            ]
            _, raw = post_chat(port, messages)
            name, start_args = first_tool_call(sse_decisions(raw))
            self.assertEqual(name, "orch_start")
            self.assertEqual(start_args["task_id"], "task_a")
            self.assertEqual(start_args["agent"], "internal")
            self.assertEqual(start_args["isolation"], "shared")

            # Worker sees the preamble marker and reports done.
            _, raw = post_chat(
                port,
                [{"role": "user", "content": "You are a dispatched worker.\nYour task ID is: task_a"}],
            )
            name, done_args = first_tool_call(sse_decisions(raw))
            self.assertEqual(name, "orch_done")
            self.assertEqual(done_args["outcome"], "succeeded")
            self.assertEqual(done_args["files_modified"], [])

            # All tasks completed -> coordinator final text.
            messages += [
                {
                    "role": "assistant",
                    "tool_calls": [
                        {"id": "call-2", "type": "function", "function": {"name": "orch_start", "arguments": "{}"}}
                    ],
                },
                {"role": "tool", "tool_call_id": "call-2", "content": "{\"dispatch_id\":\"disp_1\"}"},
                {"role": "assistant", "content": "Đã giao việc, chờ worker báo xong."},
                {"role": "user", "content": "[Orchestration mail] worker_done"},
            ]
            _, raw = post_chat(port, messages)
            self.assertEqual(first_tool_call(sse_decisions(raw))[0], "orch_status")
            messages += [
                {
                    "role": "assistant",
                    "tool_calls": [
                        {"id": "call-3", "type": "function", "function": {"name": "orch_status", "arguments": "{}"}}
                    ],
                },
                {
                    "role": "tool",
                    "tool_call_id": "call-3",
                    "content": json.dumps(
                        {
                            "tasks": [
                                {"id": "task_a", "state": "completed"},
                                {"id": "task_b", "state": "completed"},
                                {"id": "task_c", "state": "completed"},
                            ],
                            "ready_tasks": [],
                            "gates": [],
                        }
                    ),
                },
            ]
            _, raw = post_chat(port, messages)
            self.assertIn("Đã hoàn thành kịch bản E14", first_text(sse_decisions(raw)))
            self.assertEqual(provider.tool_call_count("orch_plan"), 1)
        finally:
            provider.close()

    def test_e15_opens_gate_after_plan(self):
        provider = mock_provider.ScenarioMockProvider("e15", port=0).start()
        try:
            messages = [
                {"role": "user", "content": "Bắt đầu"},
                {
                    "role": "assistant",
                    "tool_calls": [
                        {"id": "call-0", "type": "function", "function": {"name": "orch_plan", "arguments": "{}"}}
                    ],
                },
                {
                    "role": "tool",
                    "tool_call_id": "call-0",
                    "content": json.dumps({"run_id": "run_1", "tasks": [{"id": "task_g", "key": "gate", "state": "ready"}]}),
                },
            ]
            _, raw = post_chat(provider.port, messages)
            name, args = first_tool_call(sse_decisions(raw))
            self.assertEqual(name, "orch_gate")
            self.assertEqual(args["action"], "open")
            self.assertEqual(args["task_id"], "task_g")
            self.assertEqual(args["options"], ["A", "B"])
        finally:
            provider.close()

    def test_e18_returns_fixed_ack_text(self):
        provider = mock_provider.ScenarioMockProvider("e18", port=0).start()
        try:
            _, raw = post_chat(provider.port, [{"role": "user", "content": "Hãy xử lý các ghi chú review"}])
            self.assertIn("Đã nhận 3 ghi chú review cùng lúc.", first_text(sse_decisions(raw)))
            with urllib.request.urlopen(f"http://127.0.0.1:{provider.port}/v1/models", timeout=5) as response:
                models = json.loads(response.read().decode("utf-8"))
            self.assertEqual(models["data"][0]["id"], "e23-mock")
        finally:
            provider.close()


class DriverPureTests(unittest.TestCase):
    def test_review_prompt_matches_contract_order(self):
        prompt = driver.build_review_prompt(driver.sample_review_notes())
        self.assertIsNotNone(prompt)
        assert prompt is not None
        self.assertNotIn("Ghi chú đã giải quyết không được gửi.", prompt)
        self.assertLess(prompt.index("## src/app.py"), prompt.index("## src/util.py"))
        self.assertLess(prompt.index("1. src/app.py:1-1 (new)"), prompt.index("2. src/app.py:4-5 (new)"))
        self.assertIn("3. src/util.py:12-12 (new)", prompt)
        self.assertIn("   Ghi chú: Thêm docstring module.", prompt)
        self.assertIn("   def clean(value):", prompt)
        self.assertEqual(prompt.count("```"), 6)

    def test_model_refs_and_e23_prompts(self):
        self.assertEqual(
            driver.parse_model_ref("openrouter/meta/muse-ember-1.1:free"),
            {"provider_id": "openrouter", "model_id": "meta/muse-ember-1.1:free"},
        )
        with self.assertRaises(ValueError):
            driver.parse_model_ref("missing-slash")
        prompt = driver.e23_plan_prompt(
            {"provider_id": "openrouter", "model_id": "meta/muse-ember-1.1:free"},
            {"provider_id": "openrouter", "model_id": "meta/muse-ember-1.1:free"},
            "opencode",
            {"provider_id": "opencode", "model_id": "free-model"},
        )
        for needle in (
            "stats-core",
            "stats-cli",
            "stats-tests",
            "stats-docs",
            "acp:opencode",
            "opencode/free-model",
            "orch_plan",
            "orch_gate",
            ".e23-fail-once",
        ):
            self.assertIn(needle, prompt)
        self.assertIn("stats-core", driver.e23_nudge_prompt("start_core", task_id="task_a", internal_model="p/m"))

    def test_mock_profile_writes_catalog_and_settings(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "profile"
            ref = e23lib.write_mock_profile(root, "http://127.0.0.1:17871/v1")
            self.assertEqual(ref, {"provider_id": "e23-mock", "model_id": "e23-mock"})
            catalog = json.loads((root / "catalog" / "models.user.json").read_text(encoding="utf-8"))
            self.assertEqual(catalog["providers"][0]["auth"], "none")
            self.assertEqual(catalog["providers"][0]["base_url"], "http://127.0.0.1:17871/v1")
            settings = json.loads((root / "config" / "settings.json").read_text(encoding="utf-8"))
            self.assertTrue(settings["orchestration"]["enabled"])
            self.assertEqual(settings["orchestration"]["min_free_disk_gb"], 0)
            self.assertFalse(settings["look_around"]["enabled"])
            self.assertFalse(settings["memory"]["enabled"])

    def test_default_model_refs_are_catalog_ids(self):
        self.assertEqual(
            e23lib.DEFAULT_E23_COORDINATOR_MODEL,
            "openrouter/recursive/flint-v1.1:free",
        )
        self.assertEqual(e23lib.DEFAULT_E23_INTERNAL_MODEL, e23lib.OPENROUTER_FLINT_MODEL)
        self.assertEqual(
            driver.parse_model_ref(e23lib.OPENROUTER_FLINT_MODEL),
            {"provider_id": "openrouter", "model_id": "recursive/flint-v1.1:free"},
        )
        args = driver.build_parser().parse_args(
            ["e23", "--profile-root", "x", "--external-model", "opencode/flint-v1.1-free"]
        )
        self.assertEqual(args.coordinator_model, e23lib.OPENROUTER_FLINT_MODEL)
        self.assertEqual(args.internal_model, e23lib.OPENROUTER_FLINT_MODEL)
        self.assertEqual(args.external_model, "opencode/flint-v1.1-free")

    def test_error_code_extraction(self):
        self.assertEqual(
            e23lib.error_code({"code": -32034, "message": "x", "data": {"code": "answer_conflict"}}),
            "answer_conflict",
        )
        self.assertEqual(e23lib.error_code({"code": -1, "message": "policy_denied: nope"}), "policy_denied")


HOST_BIN = os.environ.get("WINDAGENT_HOST_BIN")


@unittest.skipUnless(HOST_BIN, "set WINDAGENT_HOST_BIN to run the host drivers offline")
class HostDriverIntegrationTests(unittest.TestCase):
    def _run(self, scenario: str) -> dict:
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / f"{scenario}-out"
            args = driver.build_parser().parse_args(
                [scenario, "--host-bin", HOST_BIN, "--out", str(out), "--timeout", "60"]
            )
            buffer = io.StringIO()
            with contextlib.redirect_stdout(buffer):
                if scenario == "e14":
                    result = driver.run_e14(args)
                elif scenario == "e15":
                    result = driver.run_e15(args)
                else:
                    result = driver.run_e18(args)
            self.assertTrue(result["ok"])
            e23lib.write_json(out / "result.json", result)
            saved = json.loads((out / "result.json").read_text(encoding="utf-8"))
            self.assertEqual(saved["ok"], True)
            assert_no_obvious_secret((out / "rpc.jsonl").read_text(encoding="utf-8"))
            return result

    def test_e14_mock_host_driver(self):
        result = self._run("e14")
        self.assertTrue(result["checks"]["tasks_completed"])
        self.assertTrue(result["checks"]["dispatches_completed"])

    def test_e15_mock_host_driver(self):
        result = self._run("e15")
        self.assertTrue(result["checks"]["gate_resolved"])
        self.assertTrue(result["checks"]["second_answer_conflict"])

    def test_e18_mock_host_driver(self):
        result = self._run("e18")
        self.assertEqual(result["checks"]["model_requests"], 1)
        self.assertEqual(result["checks"]["user_messages"], 1)


if __name__ == "__main__":
    unittest.main(verbosity=2)
