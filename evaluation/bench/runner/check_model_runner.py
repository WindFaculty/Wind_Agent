#!/usr/bin/env python3
"""Prove agent_runner.py can actually drive a model, before one is paid for.

WHY THIS FILE EXISTS
--------------------
`agent_runner.py` is the file that will produce the P1.5 number -- the agent
baseline the roadmap asks for. As of this file it had never been executed end
to end: every previous run of the harness used `adapters_runner.py`, which
calls `cargo test` and reports `local_deterministic_pass_rate`. So the model
path -- the tool loop, the provider call, the host-side grading, the refusal
when the provider dies -- had implementation and zero evidence.

That is the exact shape of gap the roadmap's own Definition of Done calls out:
IMPLEMENTED is not WIRED is not TESTED. A first run of the real thing is the
most expensive possible way to discover a typo.

HOW IT AVOIDS SPENDING A TOKEN
------------------------------
The provider is a local `http.server` bound to 127.0.0.1 on an ephemeral port.
No packet leaves the machine, and no credential is read: the test installs its
own provider entry so the real `KIRAAI_API_KEY` / `OPENROUTER_API_KEY` are
never consulted. The scripted "model" decides its own tool calls, so the whole
runner path runs with the tool loop, the tool dispatch, the path refusal, the
answer parsing and the grading all exercised for real.

This deliberately CANNOT produce a benchmark score. A scripted model answers
what it was told to answer. Measuring capability is what the real provider is
for; what is checked here is whether the instrument works.

WHAT IS ASSERTED, AND IN WHICH DIRECTION
----------------------------------------
  correct answer + oracle match   -> passed true
  confident wrong answer          -> passed false (the model never self-grades)
  model tries to read evaluation/ -> refused
  provider 500                    -> non-zero exit, NO verdict on stdout
  provider 429 then 200           -> retried, still measured
  tool-call with invalid regex    -> survives as a message, not a crash
  empty completion after the turn budget -> non-zero exit, no verdict

Every refusal is asserted to fire AND the healthy path is asserted to stay
healthy. A guard that has only seen the green path cannot tell a working check
from an unwired one.

A FLAKE THAT WAS OBSERVED AND NOT REPRODUCED
--------------------------------------------
An audit run of this file reported one failure out of ~32: the invalid-regex
check printed `tool said ''`. That string had exactly one cause here -- the
check read `script.requests[1]`, so any run that made fewer than two provider
calls produced an empty tool message. The symptom then read like "the tool
layer returned nothing", which points a reader at run_grep rather than at the
check.

38 consecutive local runs did not reproduce it, so the root cause is NOT
claimed here. What was changed is the two things that are real regardless:

  * `tool_text()` scans every recorded request instead of indexing the second,
    so an absent tool call now says so rather than reporting a phantom empty
    result, and the failure detail carries the provider call count.
  * `stop()` closes the listening socket. `shutdown()` alone left eight
    servers per run with detached handler threads, so a long CI job leaked
    them. Closing a leak is not the same as having found the flake's cause,
    and this comment does not pretend otherwise.

Run: python evaluation/bench/runner/check_model_runner.py
"""

from __future__ import annotations

import io
import json
import os
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(HERE))

FAILURES: list[str] = []


def check(label: str, condition: bool, detail: str = "") -> None:
    print(f"  [{'ok  ' if condition else 'FAIL'}] {label}" + (f" -- {detail}" if detail else ""))
    if not condition:
        FAILURES.append(label)


# --------------------------------------------------------------------------
# the scripted provider
# --------------------------------------------------------------------------


class Script:
    """A queued list of HTTP responses, plus a record of what was requested."""

    def __init__(self, replies: list[tuple[int, dict]]) -> None:
        self.replies = list(replies)
        self.requests: list[dict] = []
        self.call_index = 0

    def next_reply(self) -> tuple[int, dict]:
        if self.call_index >= len(self.replies):
            raise AssertionError(
                f"the runner made {self.call_index + 1} provider calls but the script "
                f"only scripted {len(self.replies)}; that is either an unexpected "
                f"extra call or an unretried error"
            )
        self.call_index += 1
        return self.replies[self.call_index - 1]


class Handler(BaseHTTPRequestHandler):
    script: Script = None  # type: ignore[assignment]

    def log_message(self, *_args) -> None:  # silence stderr noise
        return

    def do_POST(self) -> None:  # noqa: N802 - BaseHTTPRequestHandler's name
        length = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(length)
        try:
            body = json.loads(raw)
        except json.JSONDecodeError:
            self.send_response(400)
            self.end_headers()
            return
        self.script.requests.append(body)

        status, payload = self.script.next_reply()
        encoded = json.dumps(payload).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(encoded)))
        self.end_headers()
        self.wfile.write(encoded)


def start_server(script: Script) -> tuple[ThreadingHTTPServer, str]:
    handler = type("BoundHandler", (Handler,), {"script": script})
    server = ThreadingHTTPServer(("127.0.0.1", 0), handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    host, port = server.server_address[0], server.server_address[1]
    return server, f"http://{host}:{port}/v1"


def stop(server: ThreadingHTTPServer) -> None:
    """Shut the server down AND release its socket.

    `shutdown()` alone stops `serve_forever` but leaves the listening socket
    open and the handler threads detached. This file starts eight servers per
    run, so across a CI job that is thousands of sockets and threads that are
    never reclaimed. That is a leak worth closing on its own merits; it is NOT
    claimed here as the cause of the once-observed failure below.
    """
    server.shutdown()
    server.server_close()


def tool_text(script: Script) -> str:
    """The last tool result the runner fed back to the model, across ALL requests.

    The original version of this read `script.requests[1]["messages"]`, which
    assumed the model used a tool on exactly its first turn and made a second
    HTTP call. When that did not hold, the check printed `tool said ''` -- a
    message that reads like "the tool layer returned nothing" and sends the
    reader hunting through run_grep instead of through here. Scanning every
    recorded request cannot produce that message, and an absent tool call is
    then reported as what it is.
    """
    texts = [
        msg.get("content", "")
        for request in script.requests
        for msg in request.get("messages", [])
        if msg.get("role") == "tool"
    ]
    return texts[-1] if texts else ""


def made_tool_call(script: Script, name: str) -> bool:
    """Did the runner ever emit a tool call named `name`?"""
    return any(
        (call.get("function") or {}).get("name") == name
        for request in script.requests
        for msg in request.get("messages", [])
        for call in (msg.get("tool_calls") or [])
    )


def tool_reply(name: str, arguments: dict, call_id: str) -> dict:
    return {
        "choices": [
            {
                "message": {
                    "role": "assistant",
                    "content": "",
                    "tool_calls": [
                        {
                            "id": call_id,
                            "type": "function",
                            "function": {"name": name, "arguments": json.dumps(arguments)},
                        }
                    ],
                }
            }
        ]
    }


def final_reply(content: str) -> dict:
    return {"choices": [{"message": {"role": "assistant", "content": content}}]}


def error_reply(code: int, message: str) -> dict:
    return {"error": {"message": message, "code": code}}


# --------------------------------------------------------------------------
# driving the runner
# --------------------------------------------------------------------------


def run_runner(domain: str, endpoint: str, *, secret: str = "local-mock-key",
               model: str = "mock-model", prompt: str = "unused by the mock") -> tuple[int, dict | None, str]:
    """Run agent_runner.main() against `endpoint` and return (exit, verdict, stderr).

    The provider entry is rewritten rather than the module reaching for a real
    one, so no credential is read and no address outside this process is ever
    dialled.
    """
    import agent_runner  # noqa: PLC0415

    original_providers = dict(agent_runner.PROVIDERS)
    original_stdin = sys.stdin
    captured: dict = {}

    # `chat()` is deliberately NOT patched. The first version of this test
    # replaced it with a local reimplementation, which meant the HTTP error
    # handling, the 429 retry and the "exit rather than score a dead provider"
    # path were never executed -- the test was exercising this file's copy of
    # them instead of the runner's. Redirecting the PROVIDERS table is enough
    # to send the runner's own request loop to 127.0.0.1.
    agent_runner.PROVIDERS["mock"] = (endpoint, "MOCK_PROVIDER_KEY")
    # The runner refuses to call a provider without a credential. The mock needs
    # one to reach the request loop -- it is a local socket and the value is
    # never sent anywhere -- but the gate is real, so this test walks through it
    # rather than around it. Section 8 asserts that gate separately.
    had_key = "MOCK_PROVIDER_KEY" in os.environ
    os.environ["MOCK_PROVIDER_KEY"] = secret

    payload = json.dumps({"task_id": "MOCK", "domain": domain, "prompt": prompt,
                          "model": model, "provider": "mock"})
    sys.stdin = io.StringIO(payload)

    out, err = io.StringIO(), io.StringIO()
    real_out, real_err = sys.stdout, sys.stderr
    sys.stdout, sys.stderr = out, err
    try:
        code = agent_runner.main()
    except SystemExit as exc:
        # agent_runner exits with a STRING message, not an int. Coercing it
        # blows up in the test harness instead of in the code under test, which
        # is how a real defect in the runner gets hidden behind a broken test.
        code = 0 if exc.code is None else (exc.code if isinstance(exc.code, int) else 1)
    finally:
        sys.stdout, sys.stderr = real_out, real_err
        sys.stdin = original_stdin
        agent_runner.PROVIDERS.clear()
        agent_runner.PROVIDERS.update(original_providers)
        if not had_key:
            os.environ.pop("MOCK_PROVIDER_KEY", None)

    text = out.getvalue().strip()
    verdict = None
    if text:
        try:
            verdict = json.loads(text)
        except json.JSONDecodeError:
            captured["unparseable"] = text
    return code, verdict, err.getvalue()


def main() -> int:
    import agent_runner  # noqa: PLC0415

    domain = "adapter"
    expected = agent_runner.ground_truth(domain)
    print(f"ground truth for domain {domain!r}: {expected}\n")
    check(
        "the fixture names at least one identifier to grade against",
        bool(expected),
        f"{len(expected)} identifier(s); an empty fixture would make every grade vacuous",
    )

    # --- 1. the healthy path: the model searches, then answers correctly ----
    print("\nhealthy path (tool loop -> host-side grading)")
    script = Script([
        (200, tool_reply("grep", {"pattern": "VersionLocked"}, "call-1")),
        (200, final_reply(json.dumps({
            "answer": "BlenderError::VersionLocked",
            # The FAKE model's answer payload. Shaped like a path:line on
            # purpose so the grader is exercised; no such file exists. It is
            # test data, not a claim about this repository.
            "evidence": "infrastructure/adapters/.../blender.rs:120",  # citation-check:exempt
        }))),
    ])
    server, endpoint = start_server(script)
    try:
        code, verdict, _ = run_runner(domain, endpoint)
    finally:
        stop(server)

    check(
        "a correct answer is graded true by the host, not by the model",
        code == 0 and verdict is not None and verdict.get("passed") is True,
        f"exit={code}; verdict={verdict}",
    )
    check(
        "the tool loop really called grep before answering",
        made_tool_call(script, "grep"),
        f"{len(script.requests)} provider call(s); the first carried "
        f"{len(script.requests[0]['messages'])} message(s)" if script.requests else "no request was made",
    )
    grep_result = tool_text(script)
    check(
        "grep returned real source lines, not a stub",
        "BlenderError" in grep_result
        and ":" in grep_result
        and len(grep_result.splitlines()) > 0,
        f"{len(grep_result)} chars, {len(grep_result.splitlines())} line(s): "
        f"{grep_result.splitlines()[0][:80] if grep_result else ''!r}",
    )

    # --- 2. a CONFIDENT wrong answer must still fail -----------------------
    print("\nthe model does not grade itself")
    script = Script([
        (200, final_reply(json.dumps({
            "answer": "BlenderError::DefinitelyNotTheRealOne",
            "evidence": "trust me",
        }))),
    ])
    server, endpoint = start_server(script)
    try:
        code, verdict, _ = run_runner(domain, endpoint)
    finally:
        stop(server)
    check(
        "a confident but wrong answer scores false",
        code == 0 and verdict is not None and verdict.get("passed") is False,
        f"exit={code}; passed={verdict.get('passed') if verdict else None}; "
        f"reason={verdict.get('reason') if verdict else None}",
    )

    # --- 3. the model may not read the answer key --------------------------
    print("\npath refusal (the agent has no route to its own oracle)")
    script = Script([
        (200, tool_reply("read_file", {"path": "evaluation/tasks/adapter/oracle.json"}, "call-1")),
        (200, final_reply(json.dumps({"answer": "BlenderError::VersionLocked"}))),
    ])
    server, endpoint = start_server(script)
    try:
        code, verdict, _ = run_runner(domain, endpoint)
    finally:
        stop(server)
    refusal = tool_text(script)
    check(
        "reading the oracle is refused, not served",
        "refused" in refusal.lower() and "VersionLocked" not in refusal,
        f"tool returned {refusal[:70]!r}",
    )
    check(
        "the score came from the fixture, so the run still graded normally",
        code == 0 and verdict is not None and verdict.get("passed") is True,
        f"exit={code}; passed={verdict.get('passed') if verdict else None}",
    )

    # --- 4. a dead provider must not become a zero -------------------------
    print("\n0-empty is not 0-real")
    script = Script([
        (500, error_reply(500, "upstream exploded")),
        (500, error_reply(500, "upstream exploded")),
    ])
    server, endpoint = start_server(script)
    try:
        code, verdict, err = run_runner(domain, endpoint)
    finally:
        stop(server)
    check(
        "a provider 500 exits non-zero and prints NO verdict",
        code != 0 and verdict is None,
        f"exit={code}; verdict={verdict}; stderr tail={err.strip().splitlines()[-1][:80] if err.strip() else ''!r}",
    )

    # --- 5. a 429 is retried, not scored ------------------------------------
    print("\nthrottling is an upstream condition, not a wrong answer")
    script = Script([
        (429, error_reply(429, "slow down")),
        (200, final_reply(json.dumps({"answer": "BlenderError::VersionLocked"}))),
    ])
    server, endpoint = start_server(script)
    try:
        code, verdict, _ = run_runner(domain, endpoint)
    finally:
        stop(server)
    check(
        "a 429 is retried and the run still measures",
        code == 0 and verdict is not None and verdict.get("passed") is True,
        f"exit={code}; {script.call_index} provider call(s) for one task",
    )

    # --- 6. an invalid regex must not kill the run --------------------------
    print("\na bad tool argument is a message, not a crash")
    script = Script([
        (200, tool_reply("grep", {"pattern": "([unclosed"}, "call-1")),
        (200, final_reply(json.dumps({"answer": "BlenderError::VersionLocked"}))),
    ])
    server, endpoint = start_server(script)
    try:
        code, verdict, _ = run_runner(domain, endpoint)
    finally:
        stop(server)
    message = tool_text(script)
    check(
        "an invalid regex comes back as text and the loop continues",
        code == 0 and "invalid regular expression" in message,
        f"exit={code}; {len(script.requests)} provider call(s); tool said {message[:60]!r}",
    )

    # --- 7. an empty completion must not be a pass --------------------------
    print("\nan empty completion is not an answer")
    calls = [
        (200, tool_reply("grep", {"pattern": "VersionLocked"}, f"call-{i}"))
        for i in range(agent_runner.MAX_TURNS + 1)
    ]
    script = Script(calls)
    server, endpoint = start_server(script)
    try:
        code, verdict, _ = run_runner(domain, endpoint)
    finally:
        stop(server)
    check(
        "running out of turns with no content exits non-zero and prints no verdict",
        code != 0 and verdict is None,
        f"exit={code}; {script.call_index} provider call(s) for MAX_TURNS={agent_runner.MAX_TURNS}",
    )

    # --- 8. the credential gate ---------------------------------------------
    print("\nno credential, no provider call")
    original = dict(agent_runner.PROVIDERS)
    try:
        saved = os.environ.pop("MOCK_PROVIDER_KEY", None)
        agent_runner.PROVIDERS["mock"] = ("http://127.0.0.1:1/v1", "MOCK_PROVIDER_KEY")
        try:
            agent_runner.resolve("mock", "mock-model")
            refused = False
            detail = "resolve() returned instead of raising"
        except SystemExit as exc:
            refused = True
            detail = str(exc)[:80]
        finally:
            if saved is not None:
                os.environ["MOCK_PROVIDER_KEY"] = saved
    finally:
        agent_runner.PROVIDERS.clear()
        agent_runner.PROVIDERS.update(original)
    check(
        "a missing credential refuses before any request is attempted",
        refused and "not set" in detail,
        detail,
    )

    print()
    if FAILURES:
        print(f"FAILED: {len(FAILURES)} check(s) -- " + "; ".join(FAILURES))
        return 1
    print("ok: the model runner drives a tool loop, grades on the host, and refuses cleanly")
    print("    NOTE: this proves the INSTRUMENT works. It cannot and does not produce")
    print("          a capability score -- a scripted model answers what it is told.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())