#!/usr/bin/env python3
"""Offline adversarial checks for the OpenCode competitor runner.

No model call, no network, no credential: every CLI invocation is a scripted
fake, and the only real work is the repository's own `git ls-files` enumeration
of tracked Rust source, exactly as `check_source_qa.py` already does.

Each test names the lie it prevents. A check that only proves the runner runs is
worth nothing -- a runner that refuses everything passes those -- so every
refusal case here is paired with a positive case that must still produce a
verdict.

THE SHAPE OF A FIXTURE IS PART OF THE CLAIM
-------------------------------------------
Every positive case below feeds a COMPLETE turn: `step_start`, the text parts, and
the `step_finish` that declares `reason = "stop"`. That is deliberate and it cuts
both ways. The runner refuses a stream whose step never closed, so a bare text
event is no longer a solvable fixture -- and the positive cases would stop being
evidence the moment the runner started refusing everything. A guard whose positive
half is missing cannot tell a correct refusal from a broken one.
"""
from __future__ import annotations

import contextlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))

import parity
import opencode_runner
import runtime_runner as host
import source_qa

REPO = Path(__file__).resolve().parents[3]
KERNEL_CRATE = "core/kernel/wind-kernel"
FAKE_CLI = "/fake/bin/opencode"
SENTINEL = "sk-or-SENTINEL0000000000000000"
SESSION = "ses_bench0000000000000001"

# The payload's task_id is BOUND to this id (see `opencode_runner.canonical_task_id`)
# before the CLI is spawned, so every fixture here has to name the task the
# repository actually holds. Read through the runner's own reader rather than
# hardcoded, so renaming the fixture turns every positive case red instead of
# quietly measuring a task that does not exist.
KERNEL_TASK_ID = opencode_runner.canonical_task_id(REPO, "kernel")


class FakeSubprocess:
    """`opencode_runner`'s view of the subprocess module with ONLY Popen replaced.

    Patching `subprocess.Popen` on the real module would also capture
    `runtime_runner.crate_dirs`'s own `git ls-files`, because `subprocess.run`
    resolves `Popen` from that module's globals. The repository's real source
    enumeration has to keep working for this to test anything.
    """

    def __init__(self, popen):
        self._real = subprocess
        self.Popen = popen

    def __getattr__(self, name):
        return getattr(self._real, name)


def line(payload: dict) -> str:
    """One line of the `--format json` event stream."""
    return json.dumps(payload) + "\n"


def step_start(step: int = 1) -> str:
    return line({"type": "step_start",
                 "part": {"id": f"prt_{step:03d}", "type": "step-start", "step": step,
                          "sessionID": SESSION}})


def tool_read(path: str) -> str:
    """A completed read inside the sanitized workspace."""
    return line({"type": "tool",
                 "part": {"id": "prt_tool", "type": "tool", "tool": "read", "callID": "call_1",
                          "input": {"filePath": path}, "state": {"status": "completed"}}})


def text_event(text: str) -> str:
    """The one event shape this repository has observed from OpenCode
    (`scripts/run-opencode-worker.py:96-101`)."""
    return line({"type": "text", "part": {"text": text}})


def step_finish(reason: str = "stop", step: int = 1) -> str:
    """The completion event. Only `reason == "stop"` is a final answer.

    No `cost`/`tokens` keys: this runner reports whatever the CLI puts wherever it
    puts it, and inventing key names here would make the fixture assert the
    fixture rather than the decoder.
    """
    return line({"type": "step_finish",
                 "part": {"id": f"prt_{step:03d}", "type": "step-finish", "reason": reason,
                          "step": step, "sessionID": SESSION}})


def error_event(message: str, name: str = "ProviderAuthError") -> str:
    """A structured failure in the same stream as the answer, at exit code 0."""
    return line({"type": "error", "error": {"name": name, "data": {"message": message}}})


def part_error_event(message: str) -> str:
    """The same failure carried on a part instead of on the envelope."""
    return line({"type": "part", "part": {"type": "error", "error": message}})


def complete_stream(*texts: str, reason: str = "stop", finish: bool = True,
                    tool: str | None = None) -> str:
    """A whole turn: step_start, an optional read, the text parts, the step that
    closes it. `finish=False` is the truncated stream the runner must refuse."""
    parts = [step_start()]
    if tool:
        parts.append(tool_read(tool))
    parts.extend(text_event(text) for text in texts)
    if finish:
        parts.append(step_finish(reason))
    return "".join(parts)


# One real `git ls-files` enumeration for the whole module. `copy_crate_source`
# shells out per call, and re-running git in each of ~25 tests buys nothing:
# exactly ONE test below provisions from the repository for real, because that
# is the one whose claim is about the repository.
REAL_INDEX: dict[str, list[str]] = {}


def setUpModule():
    REAL_INDEX.update(host.crate_dirs(REPO))


def fake_copy(repo, workspace: Path, crate: str, index) -> int:
    """A `copy_crate_source` that still produces a real, source-only tree.

    Same four positional arguments as the real one (`repo, workspace, crate,
    index`) because `main()` calls it that way; a fake with a shorter signature
    turns every workspace test into a TypeError instead of a measurement.
    """
    directory = workspace / "core" / crate / "src"
    directory.mkdir(parents=True, exist_ok=True)
    (directory / "lib.rs").write_text("pub enum E { A }\n", encoding="utf-8")
    return 1


def snapshot(workspace: Path) -> dict:
    """The workspace as the child would have seen it, captured WHILE it exists.

    `main()` removes its scratch tree on the way out, so a test that walks the
    path after the call finds an empty directory and proves nothing -- which is
    what an earlier version of this file did, reporting zero files for a run that
    had provisioned a crate. The CLI is running right here, so this is the only
    moment at which the tree can honestly be inspected.
    """
    root = Path(workspace)
    return {
        "root": root,
        "files": sorted(path.relative_to(root).as_posix()
                        for path in root.rglob("*") if path.is_file()),
        "directories": sorted(path.relative_to(root).as_posix()
                             for path in root.rglob("*") if path.is_dir()),
    }


class FakeCli:
    """A scripted OpenCode CLI. Records the argv, cwd and environment it was
    handed, plus the workspace it was pointed at, so a test can assert on what the
    runner would have sent and on what the child could have read."""

    def __init__(self, stdout: bytes = b"", stderr: bytes = b"", rc: int = 0,
                 timeout: bool = False, popen_error: Exception | None = None):
        self.stdout = stdout
        self.stderr = stderr
        self.rc = rc
        self.timeout = timeout
        self.popen_error = popen_error
        self.calls: list[dict] = []
        self.workspaces: list[dict] = []

    def popen(self, command, cwd=None, env=None, stdin=None, stdout=None, stderr=None):
        self.calls.append({"command": list(command), "cwd": Path(cwd),
                           "env": dict(env or {}), "stdin": stdin})
        self.workspaces.append(snapshot(Path(cwd)))
        if self.popen_error is not None:
            raise self.popen_error
        outer = self

        class _Proc:
            pid = 4242
            returncode = outer.rc

            def communicate(self, input=None, timeout=None):
                if outer.timeout:
                    raise subprocess.TimeoutExpired(cmd=command, timeout=timeout or 1)
                return outer.stdout, outer.stderr

        return _Proc()


def run_main(cli: FakeCli, payload: dict, flags: list[str] | None = None,
             which=FAKE_CLI, environ: dict | None = None,
             substitute_source: bool = True) -> tuple:
    """Drive main() end to end with the CLI faked out.

    `substitute_source=True` swaps in a cached crate index and a fake copier, so
    the repository is enumerated once for the whole module instead of once per
    test.

    A test that patches `opencode_runner.host` itself MUST pass
    `substitute_source=False`. Patches here are entered AFTER the caller's, so
    a substitution made here would silently win over the caller's own patch and
    the test would assert nothing about what it thought it was asserting.
    """
    out, err = io.StringIO(), io.StringIO()
    environment = dict(os.environ)
    environment.update(environ or {})
    argv = ["opencode_runner.py"] + (flags if flags is not None else ["--execute"])
    with contextlib.ExitStack() as stack:
        if substitute_source:
            stack.enter_context(patch.object(opencode_runner.host, "crate_dirs",
                                             lambda repo: REAL_INDEX))
            stack.enter_context(patch.object(opencode_runner.host, "copy_crate_source", fake_copy))
        stack.enter_context(patch.object(sys, "argv", argv))
        stack.enter_context(patch.object(sys, "stdin", io.StringIO(json.dumps(payload))))
        stack.enter_context(patch.object(os, "environ", environment))
        stack.enter_context(patch.object(opencode_runner.shutil, "which", lambda name: which))
        stack.enter_context(patch.object(opencode_runner, "subprocess", FakeSubprocess(cli.popen)))
        stack.enter_context(patch.object(opencode_runner, "_kill_tree", lambda pid: 0))
        stack.enter_context(contextlib.redirect_stdout(out))
        stack.enter_context(contextlib.redirect_stderr(err))
        try:
            code = opencode_runner.main()
        except SystemExit as exit_request:
            code = exit_request.code
    return code, out.getvalue(), err.getvalue()


def payload(domain="kernel", task_id=KERNEL_TASK_ID, **extra) -> dict:
    return dict({"domain": domain, "task_id": task_id}, **extra)


def record_of(stdout: str) -> dict:
    return json.loads(stdout)


class PlanAndPreconditions(unittest.TestCase):
    def test_plan_only_never_reaches_the_cli(self):
        cli = FakeCli()
        code, out, _ = run_main(cli, payload(), flags=[])
        self.assertEqual(code, 0)
        self.assertEqual(cli.calls, [])
        plan = record_of(out)
        self.assertEqual(plan["status"], "PLAN_ONLY")
        self.assertEqual(plan["arm"], "opencode-cli")
        self.assertEqual(plan["model_requested"], "opencode/space-bunny-free")
        self.assertEqual(plan["physical_model_attempts"], 0)

    def test_missing_executable_refuses_without_a_score(self):
        cli = FakeCli()
        code, out, err = run_main(cli, payload(), which=None)
        self.assertEqual(code, 2)
        self.assertEqual(out, "")
        self.assertEqual(cli.calls, [])
        self.assertIn("OpenCode CLI executable not found", err)

    def test_invalid_task_is_refused_not_crashed(self):
        cli = FakeCli()
        code, out, err = run_main(cli, payload(domain="codeintel"))
        self.assertEqual(code, 2)
        self.assertEqual(out, "")
        self.assertEqual(cli.calls, [])
        self.assertIn("codeintel", err)

    def test_unprovisionable_source_is_refused(self):
        cli = FakeCli()
        with patch.object(opencode_runner.host, "crate_dirs", lambda repo: {}):
            code, out, err = run_main(cli, payload(), substitute_source=False)
        self.assertEqual(code, 2)
        self.assertEqual(out, "")
        self.assertIn("could not provision", err)

    def test_empty_workspace_is_refused(self):
        cli = FakeCli()
        with patch.object(opencode_runner.host, "crate_dirs",
                          lambda repo: {"wind-kernel": [KERNEL_CRATE]}), \
                patch.object(opencode_runner.host, "copy_crate_source",
                             lambda repo, workspace, crate, index: 0):
            code, out, err = run_main(cli, payload(), substitute_source=False)
        self.assertEqual(code, 2)
        self.assertEqual(out, "")
        self.assertIn("no source files were provisioned", err)

    def test_malformed_harness_payload_is_refused(self):
        cli = FakeCli()
        out = io.StringIO()
        with patch.object(sys, "argv", ["opencode_runner.py", "--execute"]), \
                patch.object(sys, "stdin", io.StringIO("not json")), \
                patch.object(opencode_runner.shutil, "which", lambda name: FAKE_CLI), \
                contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaises(SystemExit) as raised:
                opencode_runner.main()
        self.assertEqual(raised.exception.code, 2)
        self.assertEqual(out.getvalue(), "")
        self.assertEqual(cli.calls, [])


class TaskIdBinding(unittest.TestCase):
    """A rate computed over the wrong questions is not a measurement."""

    def test_a_task_id_belonging_to_another_task_never_reaches_the_cli(self):
        cli = FakeCli(stdout=complete_stream("ANSWER: IdError::BadPrefix").encode())
        code, out, err = run_main(cli, payload(task_id="WA09-SOMETHING-99"))
        self.assertEqual(code, 2)
        self.assertEqual(out, "")
        self.assertEqual(cli.calls, [], "a mismatched id was allowed to spawn the CLI")
        self.assertIn("WA09-SOMETHING-99", err)
        self.assertIn(KERNEL_TASK_ID, err)

    def test_the_binding_reads_the_fixture_not_the_payload(self):
        self.assertEqual(KERNEL_TASK_ID, "WA01-KERNEL-01")
        self.assertEqual(opencode_runner.canonical_task_id(REPO, "kernel"), KERNEL_TASK_ID)

    def test_a_graded_record_carries_the_fixtures_own_task_id(self):
        cli = FakeCli(stdout=complete_stream("ANSWER: IdError::BadPrefix").encode())
        code, out, _ = run_main(cli, payload())
        self.assertEqual(code, 0)
        self.assertEqual(record_of(out)["task_id"], KERNEL_TASK_ID)


class WorkspaceContainment(unittest.TestCase):
    def test_child_reads_only_the_sanitized_source_only_workspace(self):
        """The one test that provisions from the repository for real."""
        stream = complete_stream("I read core/kernel/wind-kernel/src/error.rs.\n",
                                 "ANSWER: IdError::BadPrefix",
                                 tool="core/kernel/wind-kernel/src/error.rs")
        cli = FakeCli(stdout=stream.encode())
        code, out, _ = run_main(cli, payload(), substitute_source=False)
        self.assertEqual(code, 0)
        self.assertEqual(len(cli.calls), 1)
        call = cli.calls[0]
        argv = call["command"]
        self.assertIn("--pure", argv)
        self.assertEqual(argv[argv.index("--format") + 1], "json")
        self.assertEqual(argv[argv.index("--agent") + 1], "bench-source-qa")
        workspace = Path(argv[argv.index("--dir") + 1])
        self.assertEqual(call["cwd"], workspace)
        self.assertNotEqual(workspace, REPO.resolve())
        self.assertTrue(workspace.is_relative_to(REPO / "target" / "parity-workspaces"))
        # Read the tree the child was given, while the child was running.
        self.assertEqual(len(cli.workspaces), 1)
        seen = cli.workspaces[0]
        self.assertEqual(seen["root"], workspace)
        self.assertGreater(len(seen["files"]), 0)
        self.assertEqual([name for name in seen["files"] if not name.endswith(".rs")], [])
        for forbidden in ("oracle.json", "task.toml", "providers.toml", "policy.toml"):
            self.assertFalse(any(Path(name).name == forbidden for name in seen["files"]),
                             forbidden)
        self.assertNotIn("config", seen["directories"])
        self.assertNotIn("evaluation", seen["directories"])
        self.assertGreater(record_of(out)["source_files"], 0)

    def test_a_non_source_file_in_the_workspace_is_refused(self):
        def plant(repo, workspace: Path, crate: str, index) -> int:
            (workspace / "oracle.json").write_text("{}", encoding="utf-8")
            return 1

        cli = FakeCli()
        with patch.object(opencode_runner.host, "crate_dirs",
                          lambda repo: {"wind-kernel": [KERNEL_CRATE]}), \
                patch.object(opencode_runner.host, "copy_crate_source", plant):
            code, out, err = run_main(cli, payload(), substitute_source=False)
        self.assertEqual(code, 2)
        self.assertEqual(out, "")
        self.assertIn("non-source file in workspace: oracle.json", err)
        self.assertEqual(cli.calls, [])

    def test_a_workspace_outside_the_scratch_root_is_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            outside = Path(directory) / "loose"
            outside.mkdir()
            (outside / "lib.rs").write_text("fn main() {}\n", encoding="utf-8")
            problems = opencode_runner.workspace_problems(outside, REPO / "target")
        self.assertTrue(any("sanitized scratch root" in problem for problem in problems))

    def test_a_symlink_is_refused_because_a_link_leaves_a_checked_tree(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "scratch"
            workspace = root / "opencode-x"
            workspace.mkdir(parents=True)
            (workspace / "lib.rs").write_text("fn main() {}\n", encoding="utf-8")
            try:
                (workspace / "answer.rs").symlink_to(REPO / "AGENTS.md")
            except OSError as exc:
                self.skipTest(f"symlinks unavailable on this host: {exc}")
            problems = opencode_runner.workspace_problems(workspace, root)
        self.assertTrue(any(problem.startswith("symlink in workspace") for problem in problems))


class PermissionSurface(unittest.TestCase):
    def test_no_edit_bash_task_or_network_tool_access(self):
        config = opencode_runner.build_config()
        permissions = config["permission"]
        self.assertEqual(permissions["edit"], {"*": "deny"})
        self.assertEqual(permissions["bash"], "deny")
        self.assertEqual(permissions["task"], "deny")
        self.assertEqual(permissions["webfetch"], "deny")
        self.assertEqual(permissions["external_directory"], "deny")
        self.assertEqual(permissions["*"], "deny")
        agent = config["agent"]["bench-source-qa"]
        self.assertEqual(agent["permission"], permissions)
        self.assertEqual(agent["mode"], "primary")
        self.assertEqual(agent["model"], "opencode/space-bunny-free")
        self.assertEqual(agent["steps"], opencode_runner.MAX_STEPS)

    def test_the_denies_are_where_the_permissions_come_from_not_from_pure(self):
        """`--pure` disables external plugins. It does not deny a tool.

        So the deny map has to stand on its own, at the top level AND on the
        agent: if either copy were dropped, nothing else in the invocation would
        put edit/bash/task/webfetch back out of reach.
        """
        config = opencode_runner.build_config()
        argv = opencode_runner.cli_command(FAKE_CLI, Path(REPO / "ws"), "prompt")
        self.assertIn("--pure", argv)
        self.assertEqual(config["permission"]["bash"], "deny")
        self.assertEqual(config["agent"]["bench-source-qa"]["permission"]["bash"], "deny")
        self.assertEqual(config["agent"]["bench-source-qa"]["permission"], config["permission"])
        self.assertEqual(config["share"], "disabled")

    def test_declared_answer_format_reaches_the_child_config(self):
        self.assertIn("ANSWER:", opencode_runner.SYSTEM_PROMPT)
        self.assertIn("cannot edit, run shell commands or use subagents",
                      opencode_runner.SYSTEM_PROMPT)


class CredentialContainment(unittest.TestCase):
    def test_child_environment_carries_no_credential_shaped_name(self):
        poisoned = {
            "PATH": "C:\\Windows",
            "TEMP": "C:\\Temp",
            "OPENROUTER_API_KEY": SENTINEL,
            "ANTHROPIC_API_KEY": SENTINEL,
            "ANTHROPIC_AUTH_TOKEN": SENTINEL,
            "WIND_CUSTOM_API_KEY": SENTINEL,
            "SOME_AUTH_TOKEN": SENTINEL,
            "MY_CREDENTIAL": SENTINEL,
            "OPENAI_API_KEY": SENTINEL,
        }
        env = opencode_runner.child_environment(poisoned)
        self.assertEqual(env["PATH"], "C:\\Windows")
        self.assertEqual(env["TEMP"], "C:\\Temp")
        for name in poisoned:
            if name in {"PATH", "TEMP"}:
                continue
            self.assertNotIn(name, env)
        for name in env:
            self.assertFalse(
                any(part in name.upper() for part in opencode_runner.CREDENTIAL_SUBSTRINGS), name)

    def test_an_openrouter_key_is_never_forwarded_to_the_child(self):
        cli = FakeCli(stdout=complete_stream("ANSWER: IdError::BadPrefix").encode())
        code, out, _ = run_main(cli, payload(),
                                environ={"OPENROUTER_API_KEY": SENTINEL,
                                         "ANTHROPIC_AUTH_TOKEN": SENTINEL})
        self.assertEqual(code, 0)
        self.assertEqual(len(cli.calls), 1)
        forwarded = json.dumps(cli.calls[0]["env"])
        self.assertNotIn(SENTINEL, forwarded)
        self.assertNotIn("OPENROUTER", forwarded)
        self.assertNotIn(SENTINEL, out)

    def test_no_openrouter_key_is_required_to_measure(self):
        without = {name: value for name, value in os.environ.items()
                   if name != "OPENROUTER_API_KEY"}
        cli = FakeCli(stdout=complete_stream("ANSWER: IdError::BadPrefix").encode())
        with patch.dict(os.environ, without, clear=True):
            code, out, _ = run_main(cli, payload())
        self.assertEqual(code, 0)
        self.assertEqual(record_of(out)["verdict"], "solved")

    def test_the_config_reaches_the_child_and_names_the_scoped_agent(self):
        cli = FakeCli(stdout=complete_stream("ANSWER: IdError::BadPrefix").encode())
        run_main(cli, payload())
        config = json.loads(cli.calls[0]["env"]["OPENCODE_CONFIG_CONTENT"])
        self.assertEqual(config["agent"]["bench-source-qa"]["mode"], "primary")


class RefusalsProduceNoScore(unittest.TestCase):
    def assertRefused(self, cli: FakeCli, expected_tag: str, **kwargs):
        code, out, err = run_main(cli, payload(), **kwargs)
        record = record_of(out)
        self.assertEqual(record["verdict"], "unknown")
        self.assertNotIn("passed", record)
        self.assertNotIn("answer", record)
        self.assertIn(expected_tag, record["failure"]["secondary"])
        self.assertIn(expected_tag, parity.SECONDARY_TAGS)
        self.assertEqual(code, opencode_runner.NON_MEASUREMENT_EXIT)
        self.assertIsNone(record["cost"]["total_usd"])
        return record, err

    def test_a_timeout_is_not_a_model_failure(self):
        cli = FakeCli(timeout=True)
        record, _ = self.assertRefused(cli, "timeout")
        self.assertEqual(record["timeout_cleanup_exit"], 0)

    def test_a_nonzero_exit_is_never_graded_however_good_the_text(self):
        # A PERFECTLY finished turn: complete stream, correct answer, and still
        # refused on the exit code. Otherwise this test could be passing for the
        # wrong reason -- a bare text event would have been refused anyway.
        cli = FakeCli(stdout=complete_stream("ANSWER: IdError::BadPrefix").encode(), rc=1,
                      stderr=b"provider returned 503 overloaded\n")
        record, _ = self.assertRefused(cli, "provider_error")
        self.assertEqual(record["verdict"], "unknown")

    def test_malformed_output_is_refused(self):
        cli = FakeCli(stdout=b"this is not json\n")
        self.assertRefused(cli, "malformed_report")

    def test_a_truncated_final_line_is_malformed_not_a_shortened_answer(self):
        stream = complete_stream("ANSWER: IdError::BadPrefix") + '{"type":"tex'
        self.assertRefused(FakeCli(stdout=stream.encode()), "malformed_report")

    def test_no_text_event_is_empty_output(self):
        # A COMPLETE turn that produced no prose at all: the refusal must be about
        # the missing answer, not about the missing completion marker.
        stream = "".join([step_start(), tool_read("core/kernel/wind-kernel/src/error.rs"),
                          step_finish()])
        self.assertRefused(FakeCli(stdout=stream.encode()), "empty_output")

    def test_a_structured_error_event_is_refused_even_at_exit_zero(self):
        """Exit 0, a complete stream, and an answer that matches -- still refused.

        The error event is the fact. A CLI can print a correct-looking span on the
        way to a provider failure, and grading it would put a solved task in the
        denominator for a run that failed.
        """
        stream = complete_stream("ANSWER: IdError::BadPrefix") + \
            error_event("provider returned 503: no endpoints available")
        cli = FakeCli(stdout=stream.encode(), rc=0)
        record, _ = self.assertRefused(cli, "provider_error")
        self.assertIn("503", record["failure"]["reason"])

    def test_a_structured_error_carried_on_a_part_is_also_refused(self):
        stream = complete_stream("ANSWER: IdError::BadPrefix") + \
            part_error_event("the session was aborted before the turn finished")
        self.assertRefused(FakeCli(stdout=stream.encode()), "harness_crash")

    def test_a_stream_with_no_completion_marker_is_not_graded(self):
        stream = complete_stream("ANSWER: IdError::BadPrefix", finish=False,
                                 tool="core/kernel/wind-kernel/src/error.rs")
        cli = FakeCli(stdout=stream.encode())
        record, _ = self.assertRefused(cli, "malformed_report")
        self.assertIn("never declared the turn complete", record["failure"]["reason"])

    def test_a_step_that_did_not_stop_did_not_finish_the_turn(self):
        stream = complete_stream("ANSWER: IdError::BadPrefix", reason="error")
        self.assertRefused(FakeCli(stdout=stream.encode()), "malformed_report")

    def test_a_later_finish_supersedes_an_earlier_stop(self):
        stream = (step_start() + text_event("ANSWER: IdError::BadPrefix")
                  + step_finish("stop", step=1) + step_finish("error", step=2))
        self.assertRefused(FakeCli(stdout=stream.encode()), "malformed_report")

    def test_a_new_unfinished_step_invalidates_an_earlier_stop(self):
        stream = (complete_stream("ANSWER: IdError::BadPrefix")
                  + step_start() + text_event("Still investigating"))
        self.assertRefused(FakeCli(stdout=stream.encode()), "malformed_report")

    def test_an_unhashable_event_type_is_refused_not_crashed(self):
        """`{"type": ["step_finish"]}` is valid JSON, and a bare `in frozenset`
        raises TypeError on it. A crash on adversarial stdout is a crash, not a
        refusal, and this arm has to produce a record for every run it starts."""
        stream = (line({"type": ["step_finish"], "part": {"type": {"reason": "stop"}}})
                  + complete_stream("ANSWER: IdError::BadPrefix", finish=False))
        self.assertRefused(FakeCli(stdout=stream.encode()), "malformed_report")

    def test_an_unlaunchable_cli_is_a_harness_crash(self):
        cli = FakeCli(popen_error=OSError("exec format error"))
        record, _ = self.assertRefused(cli, "harness_crash")
        self.assertEqual(record["cli_invocations"], 0)

    def test_a_key_shaped_secret_in_stderr_never_reaches_the_artifact(self):
        cli = FakeCli(rc=2, stderr=f"auth failed for sk-or-{'A' * 24}\n".encode())
        record, _ = self.assertRefused(cli, "harness_crash")
        self.assertNotIn("A" * 24, json.dumps(record))
        self.assertIn("[REDACTED]", record["stderr_tail"])


class Measurement(unittest.TestCase):
    def test_a_correct_answer_is_graded_by_the_host_and_exits_zero(self):
        stream = complete_stream("I read core/kernel/wind-kernel/src/error.rs.\n",
                                 "ANSWER: IdError::BadPrefix",
                                 tool="core/kernel/wind-kernel/src/error.rs")
        code, out, _ = run_main(FakeCli(stdout=stream.encode()), payload())
        record = record_of(out)
        self.assertEqual(record["verdict"], "solved")
        self.assertTrue(record["passed"])
        self.assertEqual(record["answer_format"], "declared")
        self.assertEqual(record["answer"], "IdError::BadPrefix")
        self.assertEqual(record["completion_reason"], "stop")
        self.assertEqual(record["score_kind"], "opencode_cli_path_pass_rate")
        self.assertEqual(code, 0)
        # The host holds the key; the CLI never graded itself. Read through the
        # contract module so the assertion does not depend on the runner's own
        # WIND_BENCH_SOURCE_QA side effect.
        self.assertEqual(record["answer"],
                         source_qa.contract("kernel")["expected"][0])
        self.assertTrue(host.grade(record["answer"], source_qa.contract("kernel")["expected"])[0])

    def test_the_declared_span_overrides_a_negated_reasoning_paragraph(self):
        prose = "I could not confirm IdError::BadPrefix; that is not the variant here."
        stream = complete_stream(prose + "\n", "ANSWER: IdError::BadPrefix")
        code, out, _ = run_main(FakeCli(stdout=stream.encode()), payload())
        self.assertEqual(code, 0)
        self.assertEqual(record_of(out)["verdict"], "solved")

    def test_without_the_marker_the_same_text_is_graded_and_flagged(self):
        prose = "I could not confirm IdError::BadPrefix; that is not the variant here."
        code, out, _ = run_main(FakeCli(stdout=complete_stream(prose).encode()), payload())
        record = record_of(out)
        self.assertEqual(record["answer_format"], "undeclared")
        self.assertEqual(record["verdict"], "failed")
        self.assertEqual(code, 0)

    def test_a_wrong_answer_is_a_scored_failure_not_an_unknown(self):
        stream = complete_stream("ANSWER: IdError::DefinitelyInvented")
        code, out, _ = run_main(FakeCli(stdout=stream.encode()), payload())
        record = record_of(out)
        self.assertEqual(record["verdict"], "failed")
        self.assertFalse(record["passed"])
        self.assertEqual(record["failure"]["secondary"], ["wrong_answer"])
        self.assertEqual(code, 0)

    def test_routed_identity_stays_unknown_even_when_the_cli_names_a_model(self):
        stream = (line({"type": "session", "model": "opencode/space-bunny-free",
                        "providerID": "opencode-zen"})
                  + complete_stream("ANSWER: IdError::BadPrefix"))
        code, out, _ = run_main(FakeCli(stdout=stream.encode()), payload())
        record = record_of(out)
        self.assertEqual(record["verdict"], "solved")
        self.assertEqual(record["cli_reported_identity"]["model"], "opencode/space-bunny-free")
        self.assertEqual(record["cli_reported_identity"]["providerID"], "opencode-zen")
        self.assertIsNone(record["model_actual"])
        self.assertIsNone(record["provider_actual"])
        self.assertIsNone(record["physical_model_attempts"])
        self.assertIsNone(record["is_model_measurement"])
        self.assertEqual(record["model_requested"], "opencode/space-bunny-free")

    def test_unknown_attempts_are_not_a_zero_and_not_a_forgery(self):
        """A solved record that says UNKNOWN about attempts, not `0`.

        `parity.fake_model_calls` is the guard that catches a forged solve. It
        reads `physical_model_attempts`: reporting a number nobody measured would
        be a claim, and reporting `0` would be the worst one -- it asserts the run
        called nothing, which is not what is known. UNKNOWN must pass the guard by
        being absent, not by being a small integer.
        """
        stream = complete_stream("ANSWER: IdError::BadPrefix")
        _, out, _ = run_main(FakeCli(stdout=stream.encode()), payload())
        record = record_of(out)
        self.assertEqual(record["verdict"], "solved")
        self.assertIsNone(record["physical_model_attempts"])
        self.assertEqual(parity.fake_model_calls([record]), [])
        # And a zero -- the tempting "fix" -- is exactly what the guard rejects.
        forged = dict(record, physical_model_attempts=0)
        self.assertTrue(parity.fake_model_calls([forged]))

    def test_cli_cost_is_an_estimate_that_cannot_reach_a_cost_normalised_score(self):
        stream = (line({"type": "session", "cost": 0.0123,
                        "usage": {"input": 1200, "output": 90}})
                  + complete_stream("ANSWER: IdError::BadPrefix"))
        code, out, _ = run_main(FakeCli(stdout=stream.encode()), payload())
        record = record_of(out)
        self.assertAlmostEqual(record["cli_estimated_cost_usd"], 0.0123)
        self.assertEqual(record["cli_reported_usage"], {"input": 1200, "output": 90})
        self.assertIsNone(record["cost"]["total_usd"])
        self.assertFalse(record["cost"]["verified"])
        self.assertEqual(record["cost"]["source"], "UNKNOWN")
        summary = parity.summarise_arm([record])
        self.assertFalse(summary["cost"]["complete"])
        self.assertEqual(summary["cost"]["tasks_missing_cost"], 1)
        self.assertEqual(code, 0)

    def test_a_nonfinite_cli_cost_is_not_reported_as_a_number(self):
        stream = (line({"type": "session", "cost": "not-a-number"})
                  + complete_stream("ANSWER: IdError::BadPrefix"))
        _, out, _ = run_main(FakeCli(stdout=stream.encode()), payload())
        self.assertIsNone(record_of(out)["cli_estimated_cost_usd"])

    def test_the_arm_names_itself_and_never_claims_a_runtime_or_parity_result(self):
        cli = FakeCli(stdout=complete_stream("ANSWER: IdError::BadPrefix").encode())
        _, out, _ = run_main(cli, payload())
        record = record_of(out)
        self.assertEqual(record["arm"], "opencode-cli")
        self.assertFalse(record["is_windagent_runtime"])
        self.assertNotIn(record["score_kind"],
                         {"runtime_path_pass_rate", "claude_cli_path_pass_rate", "pass_rate"})
        self.assertTrue(any("NOT code repair" in note for note in record["limitations"]))

    def test_the_record_is_pure_ascii_so_any_code_page_can_carry_it(self):
        stream = complete_stream("ANSWER: IdError::BadPrefix — chú thích")
        _, out, _ = run_main(FakeCli(stdout=stream.encode()), payload())
        self.assertTrue(out.isascii())
        self.assertEqual(record_of(out)["verdict"], "solved")


if __name__ == "__main__":
    unittest.main(verbosity=2)
