import argparse
import json
import os
import sys
import tempfile
import threading
import unittest
import urllib.request
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import cg  # noqa: E402
import bridge as bridges  # noqa: E402

TASK = {"answer": ["a/b.rs#Foo.execute", "a/b.rs#Bar.execute", "a/c.rs#run"]}


def reply(*items):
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

    def test_normal_strips_trailing_parentheses_and_whitespace(self):
        self.assertEqual(cg.normal("a/b.rs#Foo.execute (line 304)"), "a/b.rs#Foo.execute")
        self.assertEqual(cg.normal("a/b.rs#Foo.execute (dòng 304, cột 21)"), "a/b.rs#Foo.execute")
        self.assertEqual(cg.normal("a/b.rs#Foo.execute ()"), "a/b.rs#Foo.execute")

    def test_normal_strips_line_numbers_and_spaces_around_hash(self):
        self.assertEqual(cg.normal("a/b.rs#Foo.execute:304"), "a/b.rs#Foo.execute")
        self.assertEqual(cg.normal("a/b.rs:304#Foo.execute"), "a/b.rs#Foo.execute")
        self.assertEqual(cg.normal("a/b.rs # Foo.execute"), "a/b.rs#Foo.execute")
        self.assertEqual(cg.normal("a/b.rs:304"), "a/b.rs")

    def test_normal_accepts_rooted_and_slash_paths(self):
        self.assertEqual(cg.normal("/a/b.rs#Foo.execute"), "a/b.rs#Foo.execute")
        self.assertEqual(cg.normal("\\a\\b.rs#Foo.execute"), "a/b.rs#Foo.execute")
        self.assertEqual(cg.normal("./a\\b.rs#Foo::execute()"), "a/b.rs#Foo.execute")

    def test_grade_accepts_line_and_path_variants(self):
        text = json.dumps({"answer": [
            "/a/c.rs:12#run", "a\\b.rs # Bar.execute (line 86)", "./a/b.rs#Foo::execute:3",
        ]}, ensure_ascii=False)
        self.assertTrue(cg.grade(TASK, text)["correct"])

    def test_parse_answer_does_not_fall_back_from_malformed_last_object(self):
        good = json.dumps({"answer": TASK["answer"]})
        self.assertIsNone(cg.parse_answer(good + '\n{"answer": ['))
        self.assertIsNone(cg.parse_answer('{"answer": ["sai"]}\n{"answer": ['))
        self.assertIsNone(cg.parse_answer(good + '\n{"answer": "not a list"}'))
        self.assertFalse(cg.grade(TASK, good + '\n{"answer": [')["parsed"])

    def test_bare_array_and_trailing_comma_are_invalid(self):
        arr = json.dumps(TASK["answer"])
        self.assertIsNone(cg.parse_answer(arr))
        self.assertFalse(cg.grade(TASK, arr)["parsed"])
        self.assertIsNone(cg.parse_answer('{"answer": ["a/b.rs#Foo.execute",]}'))
        self.assertFalse(cg.grade(TASK, '{"answer": ["a/b.rs#Foo.execute",]}')["parsed"])

    def test_tasks_are_complete(self):
        self.assertEqual((len(cg.tasks("all")), len(cg.tasks("held_out"))), (30, 10))
        for task in cg.tasks("all"):
            for answer in task["answer"]:
                self.assertEqual(cg.normal(answer), answer, task["id"])
        cg17 = next(t for t in cg.tasks("all") if t["id"] == "cg17")
        self.assertIn("`providers/test`", cg17["question"])


class CodeGraphMetrics(unittest.TestCase):
    @staticmethod
    def event(seq, event_type, payload):
        return json.dumps({"v": 1, "seq": seq, "session_id": "s", "type": event_type,
                           "ts": 0, "payload": payload}, ensure_ascii=False)

    @staticmethod
    def item_event(seq, kind, item_id, item):
        return CodeGraphMetrics.event(seq, "item_completed", {"item_id": item_id, "kind": kind, "item": item})

    def metrics(self, lines, group="C"):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            sessions = out / "sessions"
            sessions.mkdir()
            (sessions / "0.jsonl").write_text("\n".join(lines) + "\n", encoding="utf-8")
            return cg.code_graph_metrics(out, group)

    def test_action_counts_and_long_search(self):
        calls = {"kind": "assistant_message", "item_id": "a1", "turn_id": "t1", "text": "", "tool_calls": [
            {"tool_call_id": "c1", "tool": "code_graph",
             "arguments": json.dumps({"action": "search", "query": "foo", "intent": "find foo"})},
            {"tool_call_id": "c2", "tool": "code_graph", "arguments": json.dumps({"action": "inspect", "id": "a#b"})},
            {"tool_call_id": "c3", "tool": "code_graph", "arguments": json.dumps({"action": "search", "cursor": 20})},
            {"tool_call_id": "c4", "tool": "code_graph", "arguments": json.dumps({"action": "search", "limit": 5})},
            {"tool_call_id": "c5", "tool": "code_graph", "arguments": json.dumps({"action": "search"})},
            {"tool_call_id": "c6", "tool": "code_graph", "arguments": "not json"},
        ]}
        results = [
            ("c1", "7 matches, showing 7, index ready\nrow 1\n..."),
            ("c2", "symbols 2"),
            ("c3", "4 matches, showing 4, index ready"),
            ("c4", "9 matches, showing 5, index ready"),
            ("c5", "3 matches, showing 3, index ready"),
        ]
        lines = [self.item_event(1, "agent_message", "a1", calls)]
        for seq, (cid, text) in enumerate(results, 2):
            lines.append(self.item_event(seq, "tool_result", f"r{seq}", {
                "kind": "tool_result", "item_id": f"r{seq}", "turn_id": "t1", "tool_call_id": cid,
                "tool": "code_graph", "text": f"<untrusted source=\"code_graph\">\n{text}\n</untrusted>",
                "is_error": False,
            }))
        m = self.metrics(lines, "C")
        self.assertEqual(m["actions"], {"search": 4, "inspect": 1, "neighbors": 0, "flow": 0, "impact": 0, "other": 1})
        self.assertEqual(m["search_long"], 1)
        self.assertEqual(m["search_rank_eligible"], 1)
        self.assertEqual(m["search_with_cursor"], 1)
        self.assertEqual(m["search_unclear"], 1)  # c4: showing 5 while total 9 cannot be classified
        self.assertEqual(m["search_errors"], 0)
        self.assertIsNotNone(m["note"])
        self.assertEqual(self.metrics(lines, "B")["search_rank_eligible"], 0)

    def test_missing_session_log_is_explicit(self):
        with tempfile.TemporaryDirectory() as tmp:
            m = cg.code_graph_metrics(Path(tmp), "B")
        self.assertIsNone(m["actions"])
        self.assertIsNone(m["search_long"])
        self.assertIn("unavailable", m["note"])

    def test_only_preview_tool_call_is_noted(self):
        lines = [self.event(1, "tool_call", {"tool_call_id": "c1", "tool": "code_graph",
                                             "args_preview": '{"action":"search","query":"x"}'})]
        m = self.metrics(lines, "B")
        self.assertEqual(m["actions"]["search"], 1)
        self.assertEqual(m["search_long"], 0)
        self.assertEqual(m["search_unclear"], 1)
        self.assertIn("preview", m["note"])

    def test_log_without_code_graph_calls_is_zero_not_unavailable(self):
        lines = [self.item_event(1, "agent_message", "a1", {
            "kind": "assistant_message", "item_id": "a1", "turn_id": "t1", "text": "hi", "tool_calls": [],
        })]
        m = self.metrics(lines, "B")
        self.assertEqual(m["actions"], {"search": 0, "inspect": 0, "neighbors": 0, "flow": 0, "impact": 0, "other": 0})
        self.assertEqual(m["search_long"], 0)
        self.assertIsNone(m["note"])

    def test_empty_session_log_is_explicit(self):
        m = self.metrics([], "B")
        self.assertIsNone(m["actions"])
        self.assertIn("unavailable", m["note"])


class DailyShare(unittest.TestCase):
    def test_stops_at_its_share_of_the_day(self):
        with tempfile.TemporaryDirectory() as home, mock.patch.dict(os.environ, {"CG_HOME": home}):
            binary = Path(home) / "bench.exe"
            binary.write_bytes(b"x")
            a = argparse.Namespace(binary=binary, repo=Path("."), semantic_cache=None, model=cg.MODELS[0], limit=None, timeout=900, shard="0/1", budget=5.0,
                                   headroom=10, groups=["A", "B"], split="dev", daily=50)
            runs = []

            def one(a, key, binary, group, task, run):
                runs.append(group)
                cg.count_calls(cg.MODELS[0], 30)
                return "done"

            with mock.patch.multiple(cg, one=one, repo_state=lambda repo: cg.BASE_COMMIT), \
                    mock.patch.object(cg.fwagent, "host_exe", lambda binary: binary), \
                    mock.patch.object(cg.fw, "key_for", lambda name: "k"):
                self.assertEqual(cg.cmd_run(a), 3)
            self.assertEqual(len(runs), 2)
            self.assertEqual(cg.used_today(cg.MODELS[0]), 60)
            self.assertEqual(cg.used_today(cg.MODELS[1]), 0)


class Google(BaseHTTPRequestHandler):
    """Answers with two tool calls the way Gemini streams them, and records what it was sent."""
    requests: list = []

    def log_message(self, *args):
        pass

    def do_POST(self):
        self.requests.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
        calls = [{"id": name, "type": "function", "extra_content": {"google": {"thought_signature": "sig-" + name}},
                  "function": {"name": "grep", "arguments": "{}"}} for name in ("one", "two")]
        self.send_response(200)
        self.end_headers()
        for call in calls:
            self.wfile.write(f"data: {json.dumps({'choices': [{'delta': {'tool_calls': [call]}}]})}\n\n".encode())
        self.wfile.write(b'data: {"choices": [], "usage": {"prompt_tokens": 50000}}\n\ndata: [DONE]\n\n')


class Gemini(unittest.TestCase):
    def test_calls_are_numbered_and_their_signatures_come_back(self):
        server = HTTPServer(("127.0.0.1", 0), Google)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        now = [0.0]
        waits = []
        pacer = bridges.Pacer(clock=lambda: now[0], sleep=waits.append)
        with bridges.Bridge("lite", pacer, f"http://127.0.0.1:{server.server_address[1]}") as bridge:
            def post(messages):
                request = urllib.request.Request(bridge.url + "/chat/completions", headers={"Authorization": "Bearer k"},
                                                 data=json.dumps({"model": "ours", "messages": messages}).encode())
                with urllib.request.urlopen(request, timeout=10) as r:
                    return [json.loads(line[6:]) for line in r.read().splitlines() if line.startswith(b"data: {")]

            chunks = post([{"role": "user", "content": "q"}])
            calls = [c for chunk in chunks for x in chunk["choices"] for c in x["delta"]["tool_calls"]]
            self.assertEqual([(c["index"], c["id"]) for c in calls], [(0, "one"), (1, "two")])
            self.assertFalse(any("extra_content" in c for c in calls))
            post([{"role": "assistant", "tool_calls": calls}])
            reached = len(Google.requests)
            bridge.answered = bridges.MAX_CALLS
            self.assertIn("limit", post([])[0]["choices"][0]["delta"]["content"])
            self.assertEqual(len(Google.requests), reached)  # costs no quota
        sent = Google.requests[-1]
        self.assertEqual(sent["model"], "lite")
        self.assertEqual([c["extra_content"]["google"]["thought_signature"] for c in sent["messages"][0]["tool_calls"]],
                         ["sig-one", "sig-two"])
        self.assertAlmostEqual(waits[0], 60 * 50000 / (250_000 * 0.85), places=3)  # paced by tokens

    def test_opencode_go_gets_a_name_a_session_and_its_own_thinking_field(self):
        go = bridges.Bridge("hy4-flash", None, bridges.OPENCODE_GO)
        sent = go.outgoing({"model": "ours", "messages": [{"role": "assistant", "content": "a", "reasoning": "why"}]})
        self.assertEqual(sent["messages"], [{"role": "assistant", "content": "a", "reasoning_content": "why"}])
        for _ in range(2):
            go.incoming(b'data: {"choices": [], "usage": {"prompt_tokens": 9, "opencode": {"list_cost": 0.5}}}\n', [])
        self.assertEqual(go.cost, 1.0)

    def test_models_share_the_runs_evenly_and_groups_stay_together(self):
        with tempfile.TemporaryDirectory() as home, mock.patch.dict(os.environ, {"CG_HOME": home}):
            plans = {m: cg.schedule(argparse.Namespace(model=m, split="all", groups=["A", "B"])) for m in cg.MODELS}
        self.assertEqual([len(p) for p in plans.values()], [90, 90])
        for plan in plans.values():
            groups = {g: {(t["id"], r) for x, t, r in plan if x == g} for g in "AB"}
            self.assertEqual(groups["A"], groups["B"])
        self.assertEqual(len({(g, t["id"], r) for p in plans.values() for g, t, r in p}), 180)


if __name__ == "__main__":
    unittest.main()
