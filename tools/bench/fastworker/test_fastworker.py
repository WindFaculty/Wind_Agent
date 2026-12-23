"""Grader tests. No model calls, no benchmark data: every problem here is made up.

  python -I tools/bench/fastworker/test_fastworker.py
"""
import base64
import argparse
import contextlib
import io
import json
import os
import subprocess
import pickle
import sys
import tempfile
import threading
import unittest
import urllib.error
import urllib.request
import zlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent)]

import agent  # noqa: E402
import fw  # noqa: E402
import lcb  # noqa: E402
import proxy  # noqa: E402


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

    def test_large_legal_output_passes(self):
        n = 3 << 20  # 12 MiB with LF, more with CRLF
        case = row(public=(("1", "abc\n" * n),), private=())
        self.assertTrue(lcb.grade(case, f"print('abc\\n' * {n}, end='')\n", timeout=30)["passed"])

    def test_output_just_over_the_limit_is_cut(self):
        code = f"import sys\nsys.stdout.write('x' * {(64 << 20) + 1})\n"
        self.assertEqual(lcb.grade(row(), code, timeout=30)["reason"], "output_limit")

    def test_many_extra_lines_are_wrong_without_splitting(self):
        with mock.patch.object(lcb, "_lines", side_effect=AssertionError("split")):
            self.assertFalse(lcb.same_output("1\n" * 1000, "1"))

    def test_grader_id_follows_its_environment(self):
        current = lcb.grader()
        with mock.patch.object(lcb, "_environment", return_value={"python": "3", "packages": {}}):
            self.assertNotEqual(lcb.grader()["id"], current["id"])
        self.assertEqual(fw.grade_dir("bare", "lcb-dev").parent.parent.name, f"grades-lcb-{current['id']}")
        self.assertEqual(fw.grade_dir("bare", "ifb").parent.parent.name, "grades")

    def test_grade_refuses_a_missing_or_other_package(self):
        args = argparse.Namespace(set=["lcb"], branch=["bare"], data="dev", parallel=1)
        for name in lcb.PACKAGES:
            for version in (None, "0.1"):
                have = {"python": "3", "packages": {**lcb.PACKAGES, name: version}}
                with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"FW_HOME": tmp}), \
                        mock.patch.object(lcb, "_environment", return_value=have):
                    with self.assertRaisesRegex(SystemExit, f"needs {name} "):
                        fw.cmd_grade(args)
                    self.assertEqual(list(Path(tmp).iterdir()), [])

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


class WorkerRequests(unittest.TestCase):
    def test_only_the_dispatched_task_counts_as_worker(self):
        preamble = {"role": "user", "content": [{"type": "text", "text": proxy.WORKER_MARK + " Your task ID is: t"}]}
        self.assertTrue(proxy.is_worker_request([{"role": "system", "content": "s"}, preamble]))
        background = {"role": "user", "content": "Look around. " + "snapshot"}
        self.assertFalse(proxy.is_worker_request([{"role": "system", "content": proxy.WORKER_MARK}, background]))


class WorkerStatus(unittest.TestCase):
    OK = {"sent": True, "error": None}
    LOST = {"sent": True, "error": "stream error: {'code': 502, 'message': 'Network connection lost.'}"}
    LIMITED = {"sent": True, "error": "HTTP 429: slow down"}
    CANCELLED = {"sent": True, "error": "client_closed"}

    def status(self, calls, state="failed", error="worker ended turn without orch_done"):
        windagent = {"turn": {"state": "completed"}, "dispatch_state": state, "dispatch_error": error}
        return agent.classify(windagent, calls, worker=True)

    def test_a_dispatch_the_provider_ended_is_infra(self):
        for last in (self.LOST, self.LIMITED, {"sent": True, "error": "connection: TimeoutError"}):
            self.assertEqual(self.status([self.OK, last]), "infra", last)
        self.assertEqual(self.status([self.LOST]), "infra")
        self.assertEqual(self.status([self.OK, {"sent": True, "error": "HTTP 400: bad request"}]), "done")

    def test_limits_and_cancels_are_the_models_result(self):
        for error in ("timeout: per-run timeout 3600s exceeded", "turn cap: per-run turn cap 60 exceeded",
                      "token cap: per-run token cap 2000000 exceeded"):
            self.assertEqual(self.status([self.OK, self.CANCELLED], error=error), "done", error)
        self.assertEqual(self.status([self.LOST, self.OK], error="timeout: x"), "done")

    def test_a_recovered_error_is_done(self):
        calls = [self.OK, self.LOST, self.OK]
        self.assertEqual(self.status(calls, state="completed", error=None), "done")
        self.assertEqual(self.status(calls), "done")
        self.assertEqual(agent.infra_counts(calls), (1, 1))

    def test_timeout_with_nothing_but_provider_errors_since_the_last_answer_is_infra(self):
        calls = [self.OK, self.LOST, self.LIMITED, self.CANCELLED]
        self.assertEqual(self.status(calls, error="timeout: per-run timeout 3600s exceeded"), "infra")
        self.assertEqual(agent.infra_counts(calls), (2, 0))


class CheckerCalls(unittest.TestCase):
    def test_counts_the_tool_and_the_command_of_that_name(self):
        def call(tool, command=None):
            args = json.dumps({"command": command} if command else {})
            return {"tool": tool, "arguments": args}
        calls = [call("solution_check"), call("run_command", "solution_check --run x a.py brute.py"),
                 call("run_command", "  solution_check a.py"), call("run_command", "cat solution_check.md"),
                 call("run_command", "solution_check_brute() { :; }"), call("read_file")]
        with tempfile.TemporaryDirectory() as tmp:
            sessions = Path(tmp) / "sessions"
            sessions.mkdir()
            events = [{"type": "item_completed", "payload": {"item": {"tool_calls": calls}}},
                      {"type": "tool_call", "payload": {"tool": "solution_check"}}]
            (sessions / "s.jsonl").write_text("\n".join(json.dumps(e, separators=(",", ":")) for e in events),
                                              encoding="utf-8")
            self.assertEqual(agent.solution_check_calls(Path(tmp)), 3)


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


class IfBenchDev(unittest.TestCase):
    """The development set against hand-written answers, through the same grading path as the test set."""

    def setUp(self):
        home = Path(os.environ.get("FW_HOME", "D:/data/fast-worker"))
        self.src = home / "ifbench-src"
        folder = home / "data" / "dev" / "src" / "IFEvalG"
        if not (self.src.is_dir() and folder.is_dir()):
            self.skipTest("IFBench source or IFEvalG checkers not present")
        import ifb
        import ifb_dev
        self.ifb, self.ifb_dev = ifb, ifb_dev
        self.rows = ifb_dev.build(ifb.ifevalg(folder))

    def test_every_prompt_can_be_passed(self):
        from ifb_dev_answers import PASSING
        failed = {}
        for row in self.rows:
            result = self.ifb.grade(self.src, row, PASSING[row["key"]])
            if not (result["passed"] and result["strict"]):
                failed[row["key"]] = [k for k, ok in zip(row["instruction_id_list"], result["strict_list"]) if not ok]
        self.assertEqual(failed, {})

    def test_every_type_can_fail(self):
        from ifb_dev_answers import FAILING
        used = {k for row in self.rows for k in row["instruction_id_list"]}
        self.assertEqual(used, set(FAILING))
        wrong = []
        for kind, answer in FAILING.items():
            row = next(r for r in self.rows if kind in r["instruction_id_list"])
            index = row["instruction_id_list"].index(kind)
            result = self.ifb.grade(self.src, row, answer)
            if result["loose_list"][index] or result["strict_list"][index]:
                wrong.append(kind)
        self.assertEqual(wrong, [])

    def test_set_is_stable_and_apart_from_the_test_set(self):
        self.assertEqual(len(self.rows), 40)
        self.assertEqual(self.rows, self.ifb_dev.build(self.ifb.ifevalg(Path("unused"))))
        self.assertTrue(all(2 <= len(r["instruction_id_list"]) <= 4 for r in self.rows))
        test = list(self.ifb.load(self.src).values())
        self.assertFalse({r["prompt"] for r in self.rows} & {r["prompt"] for r in test})
        self.assertLess(self.ifb_dev.overlap(self.rows, test), 0.1)

    def test_checkers_run_without_network_or_pickle(self):
        import pickle
        import socket
        with self.ifb.guarded():
            self.assertRaises(RuntimeError, socket.create_connection, ("127.0.0.1", 9))
            self.assertRaises(RuntimeError, pickle.loads, b"")
        self.assertEqual(pickle.loads(pickle.dumps(1)), 1)


class Upstream(BaseHTTPRequestHandler):
    """Mock provider: the message text selects the reply."""
    seen: set = set()

    def log_message(self, *args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        mode = request["messages"][0]["content"]
        assert self.headers["Authorization"] == "Bearer k"
        self.seen.add((request["model"], self.headers["X-Task"]))
        if mode == "429":
            self.send_response(429)
            self.send_header("Content-Length", "4")
            self.end_headers()
            self.wfile.write(b"slow")
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        chunks = [{"choices": [{"delta": {"content": "x"}}]}]
        if mode != "cut":
            chunks.append({"choices": [{"delta": {}, "finish_reason": "stop"}],
                           "usage": {"prompt_tokens": 140000, "completion_tokens": 7}})
        for chunk in chunks:
            self.wfile.write(f"data: {json.dumps(chunk)}\n\n".encode())


class AgentArm(unittest.TestCase):
    def test_proxy_counts_and_classifies(self):
        server = ThreadingHTTPServer(("127.0.0.1", 0), Upstream)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        upstream = f"http://127.0.0.1:{server.server_address[1]}/api/v1"

        with proxy.Proxy("k", "m", upstream, upstream_model="theirs", headers={"X-Task": "t"}) as p:
            def post(model, mode):
                body = json.dumps({"model": model, "messages": [{"role": "user", "content": mode}]}).encode()
                try:
                    with urllib.request.urlopen(p.url + "/chat/completions", body, timeout=20) as r:
                        return r.status, r.read()
                except urllib.error.HTTPError as e:
                    return e.code, e.read()

            self.assertEqual(post("paid/model", "ok")[0], 400)
            self.assertEqual(p.calls, [])  # a refused model never reaches the provider
            self.assertIn(b"[", post("m", "ok")[1] + b"[")
            self.assertEqual(post("m", "cut")[0], 200)
            self.assertEqual(post("m", "429")[0], 429)
        self.assertEqual(Upstream.seen, {("theirs", "t")})  # its own model name, never ours
        ok, cut, limited = p.calls
        self.assertEqual([proxy.is_infra(c) for c in p.calls], [False, True, True])
        self.assertEqual(agent.usage_of(p.calls), ({"prompt_tokens": 140000, "completion_tokens": 7}, 140007))

        done = {"turn": {"state": "completed"}}
        failed = {"turn": {"state": "failed"}}
        self.assertEqual(agent.classify(done, [limited, ok]), "done")  # the host retried successfully
        self.assertEqual(agent.classify(failed, [ok, limited]), "infra")
        self.assertEqual(agent.classify(failed, [ok]), "done")  # the model's own failure
        self.assertEqual(agent.classify(None, [ok]), "infra")
        self.assertEqual(agent.classify(done, []), "infra")

    def test_workspace_holds_only_public_material(self):
        with tempfile.TemporaryDirectory() as tmp:
            ws = Path(tmp) / "ws"
            prompt = agent.make_workspace(ws, "lcb", row())
            self.assertEqual(sorted(f.name for f in ws.iterdir()), ["PROBLEM.md", "examples.json"])
            text = prompt + "".join(f.read_text(encoding="utf-8") for f in ws.iterdir())
            self.assertNotIn("10 20", text)  # the hidden test
            for word in ("LiveCodeBench", "IFBench", "benchmark"):
                self.assertNotIn(word.lower(), text.lower())
            empty = Path(tmp) / "if"
            self.assertEqual(agent.make_workspace(empty, "ifb", {"prompt": "Say hi."}), "Say hi.")
            self.assertEqual(list(empty.iterdir()), [])

    def test_child_environment_has_no_secrets(self):
        secrets = {"MY_API_KEY": "1", "gh_token": "2", "ClientSecret": "3", "DB_PASSWORD": "4",
                   "AWS_CREDENTIAL_FILE": "5", "FW_HOME": "6", "WINDAGENT_TEMPERATURE": "7"}
        with mock.patch.dict(os.environ, {**secrets, "HARMLESS": "ok"}):
            env = agent.child_env({"FWB_BASE": "u"})
        self.assertFalse({k.upper() for k in secrets} & {k.upper() for k in env})
        self.assertEqual((env["HARMLESS"], env["FWB_BASE"]), ("ok", "u"))

    def test_tainted_runs_withhold_the_score_until_accepted(self):
        data = {"t1": ({"tainted": ["ifbench-src"]}, {"passed": True, "reason": "ok"}),
                "t2": ({"tainted": []}, {"passed": True, "reason": "ok"})}

        def printed(accepted):
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                fw.summary("v1", data, 2, "lcb", accepted)
            return out.getvalue()

        self.assertIn("score: withheld", printed(set()))
        self.assertNotIn("score: 1.0000", printed(set()))
        self.assertIn("score: 1.0000", printed({"t1"}))
        self.assertIn("accepted after review: t1", printed({"t1"}))

    def test_branch_configuration_is_pinned(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"FW_HOME": tmp}):
            agent.pin_config("v1", {"data": "dev", "digest": "a"})
            agent.pin_config("v1", {"data": "dev", "digest": "a"})
            with self.assertRaises(SystemExit):
                agent.pin_config("v1", {"data": "dev", "digest": "b"})


class CodeWorker(BaseHTTPRequestHandler):
    """Fake model for the code worker.

    "done": two different Bash commands (each again if it was stopped), then orch_done.
    "failed": writes the solution, then answers without orch_done.
    "stall": writes the solution, then never answers.
    "ask": asks the coordinator and ends its turn; writes the solution once the answer is in.
    """
    seen: list = []
    mode = "done"
    release = threading.Event()
    COMMANDS = ["echo 'first' > notes.txt", "echo 'print(1)' > solution.py"]

    def log_message(self, *args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        names = {t["function"]["name"] for t in request.get("tools") or []}
        results = [str(m.get("content")) for m in request["messages"] if m.get("role") == "tool"]
        type(self).seen.append(names)
        calls = [c["function"]["name"] for m in request["messages"] for c in m.get("tool_calls") or []]
        call = None
        if self.mode == "done":
            ran = sum("exit code: 0" in r for r in results)
            if "orch_done" not in calls and names:
                call = ("run_command", {"command": self.COMMANDS[ran], "shell": "bash"}) if ran < 2 else (
                    "orch_done", {"outcome": "succeeded", "summary": "Đã viết solution.py. Đúng. Hết."})
        elif self.mode == "ask":
            answered = any(agent.ORCH_ANSWER in str(m.get("content"))
                           for m in request["messages"] if m.get("role") == "user")
            if names and "orch_ask" not in calls:
                call = ("orch_ask", {"question": "Which interpreter?"})
            elif names and answered and "write_file" not in calls:
                call = ("write_file", {"path": "solution.py", "content": "print(1)\n"})
            elif names and answered and "orch_done" not in calls:
                call = ("orch_done", {"outcome": "succeeded", "summary": "Đã viết solution.py. Đúng. Hết."})
        elif "write_file" not in calls and names:
            call = ("write_file", {"path": "solution.py", "content": "print(1)\n"})
        elif self.mode == "stall":
            self.release.wait(120)
            return
        if call:
            delta = {"tool_calls": [{"index": 0, "id": f"c{len(type(self).seen)}", "type": "function",
                                     "function": {"name": call[0], "arguments": json.dumps(call[1])}}]}
            reason = "tool_calls"
        else:
            delta, reason = {"content": "xong"}, "stop"
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()
        for chunk in ({"choices": [{"index": 0, "delta": delta, "finish_reason": None}]},
                      {"choices": [{"index": 0, "delta": {}, "finish_reason": reason}]}):
            self.wfile.write(f"data: {json.dumps(chunk)}\n\n".encode())
        self.wfile.write(b"data: [DONE]\n\n")


class WorkerArm(unittest.TestCase):
    def test_coordinator_script(self):
        coordinator = {"kind": "code", "spec": "S", "isolation": "worktree"}
        name, args = proxy.scripted_call([], coordinator)
        self.assertEqual((name, args["tasks"][0]["spec"]), ("orch_plan", "S"))
        planned = [{"role": "assistant", "tool_calls": [{"function": {"name": "orch_plan"}}]},
                   {"role": "tool", "content": '{"run_id":"r","tasks":[{"id":"task_9","key":"t1"}]}'}]
        name, args = proxy.scripted_call(planned, coordinator)
        self.assertEqual((name, args["task_id"], args["kind"], args["isolation"]),
                         ("orch_start", "task_9", "code", "worktree"))
        started = planned + [{"role": "assistant", "tool_calls": [{"function": {"name": "orch_start"}}]}]
        self.assertIsNone(proxy.scripted_call(started, coordinator))
        self.assertEqual(agent.worker_task("lcb-dev", "p"), {"kind": "code", "isolation": "worktree", "spec": "p"})
        self.assertEqual(agent.worker_task("ifb", "p")["isolation"], "shared")
        self.assertIn("answer.md", agent.worker_task("ifb", "p")["spec"])

    def run_code_worker(self, mode: str, timeout: int = 120):
        server = ThreadingHTTPServer(("127.0.0.1", 0), CodeWorker)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        CodeWorker.seen, CodeWorker.mode, CodeWorker.release = [], mode, threading.Event()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        self.addCleanup(CodeWorker.release.set)
        upstream = f"http://127.0.0.1:{server.server_address[1]}/api/v1"
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"FW_HOME": tmp}):
            args = argparse.Namespace(branch="w", data="dev", worker=True, timeout=timeout)
            runner = agent.AgentRunner(args, "k", Path(os.environ["FW_TEST_BINARY"]), upstream)
            result = runner.one("lcb-dev", "p1", row())
            log = (Path(tmp) / "runs" / "w" / "lcb-dev" / "p1.out" / "runner.log").read_text(encoding="utf-8")
        context = f"{result}\n{log[-3000:]}"
        # Merged out of the worktree into the task workspace, whichever way the dispatch ended.
        self.assertEqual(result.get("solution_source"), "workspace", context)
        self.assertIn("print(1)", result["code"], context)
        return result, context

    @unittest.skipUnless(os.environ.get("FW_TEST_BINARY"), "FW_TEST_BINARY not set")
    def test_code_worker_needs_one_approval_for_all_its_bash_commands(self):
        result, context = self.run_code_worker("done")
        self.assertEqual((result["status"], result.get("dispatch_state")), ("done", "completed"), context)
        self.assertEqual(result["permissions_denied"], [], context)
        self.assertGreaterEqual(result["resumed_turns"], 1, context)
        # Only worker requests reach the model: the coordinator is scripted by the proxy.
        self.assertEqual(result["calls"], len(CodeWorker.seen), context)
        self.assertEqual(result["non_worker_requests"], 0, context)
        self.assertFalse(any("orch_plan" in names for names in CodeWorker.seen))
        # One Bash approval per dispatch of a code worker in a worktree.
        self.assertEqual(result["approvals"], 1, context)

    @unittest.skipUnless(os.environ.get("FW_TEST_BINARY"), "FW_TEST_BINARY not set")
    def test_a_worker_question_is_answered_and_the_worker_finishes(self):
        result, context = self.run_code_worker("ask")
        self.assertEqual((result["status"], result.get("dispatch_state")), ("done", "completed"), context)
        self.assertEqual(result["questions"], 1, context)

    @unittest.skipUnless(os.environ.get("FW_TEST_BINARY"), "FW_TEST_BINARY not set")
    def test_solution_of_a_failed_worker_is_still_merged(self):
        result, context = self.run_code_worker("failed")
        self.assertEqual(result.get("dispatch_state"), "failed", context)
        self.assertFalse(str(result.get("dispatch_error")).startswith("timeout:"), context)

    @unittest.skipUnless(os.environ.get("FW_TEST_BINARY"), "FW_TEST_BINARY not set")
    def test_solution_of_a_timed_out_worker_is_still_merged(self):
        result, context = self.run_code_worker("stall", timeout=25)
        # The worker's own cap ends it, not the harness, and the reason says so.
        self.assertEqual(result.get("dispatch_state"), "failed", context)
        self.assertTrue(str(result.get("dispatch_error")).startswith("timeout: per-run timeout 25s"), context)
        self.assertEqual(result["status"], "done", context)


class PinnedExecutables(unittest.TestCase):
    def runner(self, tmp: Path):
        binary, host = tmp / "bench.exe", tmp / "host.exe"
        binary.write_bytes(b"bench")
        host.write_bytes(b"host 1")
        args = argparse.Namespace(branch="p", data="dev", worker=False, timeout=60)
        with mock.patch.object(agent, "host_exe", return_value=host):
            return agent.AgentRunner(args, "k", binary, "http://127.0.0.1:9/v1"), host

    def test_host_replaced_during_a_task_stops_the_run_without_a_result(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"FW_HOME": tmp}):
            runner, host = self.runner(Path(tmp))
            runs = []

            def execute(*_):
                runs.append(1)
                host.write_bytes(b"host 2")
                return ""

            out = io.StringIO()
            with mock.patch.object(runner, "execute", execute), contextlib.redirect_stdout(out):
                self.assertIsNone(runner.one("lcb-dev", "p1", row()))
                self.assertIsNone(runner.one("lcb-dev", "p2", row()))
            self.assertIn("STOP: executable changed", out.getvalue())
            self.assertTrue(runner.stop.is_set())
            self.assertEqual(len(runs), 1)
            self.assertFalse(runner.path("lcb-dev", "p1").exists())

    def test_host_hash_is_part_of_the_configuration(self):
        with tempfile.TemporaryDirectory() as tmp:
            runner, host = self.runner(Path(tmp))
            args = argparse.Namespace(data="dev", worker=False, timeout=60)
            first = agent.config_of(args, runner.pins)
            other = {**runner.pins, "host": (host, "0" * 64)}
            self.assertNotEqual(first["digest"], agent.config_of(args, other)["digest"])
            self.assertEqual(first["host_sha256"], agent.sha256(b"host 1"))

    def test_uncommitted_product_code_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            subprocess.run(["git", "-C", tmp, "init", "-q"], check=True)
            agent.require_clean(Path(tmp))
            (Path(tmp) / "crates").mkdir()
            (Path(tmp) / "crates" / "new.rs").write_text("x", encoding="utf-8")
            with self.assertRaises(SystemExit):
                agent.require_clean(Path(tmp))

    @unittest.skipUnless(os.environ.get("FW_TEST_BINARY"), "FW_TEST_BINARY not set")
    def test_the_binary_reports_the_host_it_starts(self):
        host = agent.host_exe(Path(os.environ["FW_TEST_BINARY"]))
        self.assertEqual(host.stem, "windagent-runtime-host")


if __name__ == "__main__":
    unittest.main()
