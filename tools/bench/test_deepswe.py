"""Unit tests for tools/bench/deepswe.py (no harness/VM, temp dirs only)."""
import json
import os
import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import ab_context  # noqa: E402
import deepswe  # noqa: E402
import deepswe_report as report  # noqa: E402

PATH_LINE = ("export PATH=/usr/local/sbin:/usr/local/bin:/root/.local/bin:"
             "/root/.cargo/bin:/root/go/bin:/usr/local/go/bin:$PATH\n")


def fake_task(tmp: Path, dockerfile: str = "FROM x\nRUN echo setup\n") -> dict:
    tdir = tmp / "task"
    (tdir / "environment").mkdir(parents=True)
    (tdir / "environment" / "Dockerfile").write_text(dockerfile, encoding="utf-8")
    return {"id": "some-task", "dir": tdir, "language": "python",
            "repo_name": "repo", "slug": "o/repo", "base_commit": "abc1234",
            "instruction": "fix it"}


def eval_text(elapsed_ms: int, tail: str) -> str:
    return (f"== eval exit=Some(0) timed_out=false rejected=false truncated=false elapsed_ms={elapsed_ms} ==\n"
            "--- stdout ---\n__EVAL_LOG_TAIL_BEGIN__\n" + tail + "\n__EVAL_LOG_TAIL_END__\n")


MISSING_TAIL = ("[verifier] [p2p] tests.unit.test_a.test_one\n"
                "    missing from report (test did not run or produced no result)\n"
                "[verifier] [f2p] tests.unit.test_a.test_two\n"
                "    missing from report (test did not run or produced no result)\n"
                "P2P 0/1 pass 1 fail; F2P 0/1 pass 1 fail; PARTIAL 0.0; BINARY 0\n")
ZERO_REWARD = {"reward": 0, "f2p_total": 1, "f2p_passed": 0, "p2p_total": 1, "p2p_passed": 0}


class GuestPathTest(unittest.TestCase):
    def test_setup_scripts_and_eval_start_with_path_export(self):
        with tempfile.TemporaryDirectory() as td:
            task = fake_task(Path(td))
            for script in (deepswe.setup_script(task), deepswe.setup_script_v2(task)):
                self.assertTrue(script.startswith(PATH_LINE + "export HOME=/root\n"), script[:200])
            self.assertTrue(deepswe._eval_script().startswith(PATH_LINE + "export HOME=/root\n"))


class DockerfileStepsTest(unittest.TestCase):
    def test_porcelain_run_dropped_whole(self):
        # Exact cliffy-config-file-parsing line: segment-splitting left "false)".
        df = ("FROM x\n"
              "RUN test -z \"$(git status --porcelain)\" || (git status --porcelain && false)\n"
              "RUN echo keep-me\n")
        with tempfile.TemporaryDirectory() as td:
            steps = deepswe._dockerfile_steps(fake_task(Path(td), df))
        self.assertEqual(steps, ["echo keep-me"])
        self.assertNotIn("false)", "\n".join(steps))

    def test_porcelain_check_dropped_but_rest_of_run_kept(self):
        # awilix/katex: the CTRF reporter install shares a RUN with the check.
        df = ("FROM x\n"
              "RUN mkdir -p /opt/r && cd /opt/r && npm install rep \\\n"
              " && node -e \"require('/opt/r/node_modules/rep')\" \\\n"
              " && cd /app && git status --porcelain | (! grep -q .)\n"
              "RUN cd /app && git status --porcelain > /tmp/porcelain.before \\\n"
              " && npm install -g j2c && diff /tmp/porcelain.before /tmp/porcelain.after\n"
              "RUN git status --porcelain | tee /tmp/porcelain.txt && test ! -s /tmp/porcelain.txt\n"
              "RUN test -z \"$(git status --porcelain)\" || { echo dirty; git status --porcelain; exit 1; }\n"
              "RUN set -eu; go mod download all; git checkout -- go.sum; test -z \"$(git status --porcelain)\"\n")
        with tempfile.TemporaryDirectory() as td:
            steps = deepswe._dockerfile_steps(fake_task(Path(td), df))
        self.assertEqual(steps, [
            "mkdir -p /opt/r && cd /opt/r && npm install rep && "
            "node -e \"require('/opt/r/node_modules/rep')\"",
            "cd /tmp/work && npm install -g j2c",
            "set -eu ; go mod download all ; git checkout -- go.sum",
        ])


class DockerfileArgTest(unittest.TestCase):
    def test_arg_with_default_becomes_an_overridable_export(self):
        df = "FROM x\nARG NEXTEST_VERSION=0.9.97\nARG BARE\nRUN echo ${NEXTEST_VERSION}\n"
        with tempfile.TemporaryDirectory() as td:
            steps = deepswe._dockerfile_steps(fake_task(Path(td), df))
        self.assertEqual(steps, ['export NEXTEST_VERSION="${NEXTEST_VERSION:-0.9.97}"',
                                 "echo ${NEXTEST_VERSION}"])


class TaskEnvTest(unittest.TestCase):
    def test_dockerfile_env_reaches_eval_setup_file_and_prompt(self):
        with tempfile.TemporaryDirectory() as td:
            task = fake_task(Path(td), "FROM x\nENV DENO_DIR=/deno-cache\nRUN echo hi\n")
            task.setdefault("instruction", "fix it")
            self.assertIn("export DENO_DIR=/deno-cache\n", deepswe._eval_script(task))
            setup = deepswe.setup_script_v2(task)
            self.assertIn(f"cat > {deepswe.TASK_ENV_FILE} <<'DEEPSWE_ENV'\n"
                          "export DENO_DIR=/deno-cache\nDEEPSWE_ENV\n", setup)
            self.assertIn(deepswe.TASK_ENV_FILE, deepswe.agent_prompt(task))


class DockerfileExcludesTest(unittest.TestCase):
    def test_echo_and_printf_excludes_are_collected(self):
        df = ("FROM x\nRUN echo 'a/b.tar.gz' >> .git/info/exclude\n"
              "RUN echo \"lock.yaml\" >> /app/.git/info/exclude && true\n"
              "RUN printf 'x\\ny\\n' >> .git/info/exclude\n")
        with tempfile.TemporaryDirectory() as td:
            task = fake_task(Path(td), df)
            self.assertEqual(deepswe._dockerfile_excludes(task), ["a/b.tar.gz", "lock.yaml", "x", "y"])


class TmpEnvTest(unittest.TestCase):
    def test_env_caches_under_tmp_move_to_var_tmp(self):
        df = "FROM x\nENV GOCACHE=/tmp/gocache GOMODCACHE=/tmp/gomodcache W=/tmp/work/x\n"
        with tempfile.TemporaryDirectory() as td:
            steps = deepswe._dockerfile_steps(fake_task(Path(td), df))
        self.assertEqual(steps, ["export GOCACHE=/var/tmp/gocache "
                                 "GOMODCACHE=/var/tmp/gomodcache W=/tmp/work/x"])


class BenchEnvHonestyTest(unittest.TestCase):
    """P3.5 (A3-5): bench environment honesty, pure-text assertions."""

    def _script(self, dockerfile, language="python"):
        with tempfile.TemporaryDirectory() as td:
            task = fake_task(Path(td), dockerfile)
            task["language"] = language
            return deepswe.setup_script_v2(task)

    def test_eval_script_sets_ulimit(self):
        script = deepswe._eval_script()
        self.assertIn("ulimit -n 65536", script)
        # Raised before the verifier runs, and pagers can never block it.
        self.assertLess(script.index("ulimit -n 65536"), script.index("bash /tests/test.sh"))
        self.assertIn("export PAGER=cat MANPAGER=cat LESS=-R GIT_PAGER=cat", script)
        self.assertIn("export GOCACHE=/var/tmp/gocache", script)
        # A lower hard limit is reported in the eval diagnostics.
        self.assertIn("open-files-limit: $(ulimit -n)", script)

    def test_go_setup_warms_gocache(self):
        script = self._script("FROM x\nRUN go mod download\nRUN go test ./...\n", "go")
        self.assertIn("export GOCACHE=/var/tmp/gocache", script)
        self.assertIn("timeout 900 go test -run '^$' ./... >/tmp/gocache-warm.log 2>&1) || true", script)
        self.assertIn("tail -n 20 /tmp/gocache-warm.log", script)
        # Warm-up runs after the download step, best-effort (never aborts).
        self.assertLess(script.index("go mod download"), script.index("timeout 900 go test"))
        self.assertLess(script.index("export GOCACHE=/var/tmp/gocache"),
                        script.index("timeout 900 go test"))
        self.assertNotIn("gocache-warm", self._script("FROM x\nRUN echo hi\n"))

    def test_pnpm_404_retries_with_filter(self):
        script = self._script("FROM x\nRUN pnpm i --frozen-lockfile\n", "typescript")
        self.assertIn("_pnpm_install() {", script)
        self.assertIn("ERR_PNPM_FETCH_404", script)
        self.assertIn("SETUP_PNPM_EXCLUDED", script)
        # Exactly one retry, excluding the 404 package; the only bare
        # `pnpm i` invocations left are the helper's first try and its retry.
        self.assertEqual(script.count('--filter "!$_pkg"'), 1)
        self.assertEqual(script.count("pnpm i --frozen-lockfile"), 2)
        # The step calls the helper with no duplicate helper-owned flags
        # (pnpm rejects a repeated --frozen-lockfile).
        self.assertIn("( cd /tmp/work; _pnpm_install )", script)
        self.assertLess(script.index("_pnpm_install() {"),
                        script.index("( cd /tmp/work; _pnpm_install )"))
        # A `cd ... && pnpm install` step keeps its cd prefix segment and
        # its other arguments; `--ignore-scripts` is helper-owned, dropped.
        script2 = self._script("FROM x\nRUN cd /app && pnpm install --ignore-scripts --filter app\n", "typescript")
        self.assertIn("cd /tmp/work && _pnpm_install --filter app", script2)
        self.assertNotIn("_pnpm_install() {", self._script("FROM x\nRUN echo hi\n"))

    def test_setup_step_failure_aborts(self):
        # Default: reported, setup continues (guest image differs from the
        # task image); DEEP_SETUP_FAIL_FAST=1 aborts on the failed step.
        script = self._script("FROM x\nRUN false\nRUN echo after\n")
        self.assertIn("( cd /tmp/work; false ) || { echo 'SETUP_STEP_FAILED: false'; }", script)
        with mock.patch.dict(os.environ, {"DEEP_SETUP_FAIL_FAST": "1"}):
            script = self._script("FROM x\nRUN false\nRUN echo after\n")
        self.assertIn("'SETUP_STEP_FAILED: false'; exit 1; }", script)
        self.assertLess(script.index("SETUP_STEP_FAILED: false"), script.index("echo after"))
        # Allowlist: a lone `git config` and a self-guarded `|| true` step
        # are tolerated; a compound step starting with git config is not.
        tolerated = self._script(
            "FROM x\nRUN git config user.email a@b.c\nRUN apt-get install -y -qq foo || true\n")
        self.assertIn("( cd /tmp/work; git config user.email a@b.c ) || true", tolerated)
        self.assertIn("( cd /tmp/work; apt-get install -y -qq foo || true ) || true", tolerated)
        self.assertNotIn("SETUP_STEP_FAILED", tolerated)
        self.assertTrue(deepswe._setup_step_tolerated("git config user.email a@b.c"))
        self.assertFalse(deepswe._setup_step_tolerated("git config user.email a@b.c && make"))

    def test_env_rewrite_keeps_work_paths(self):
        df = ("FROM x\nENV GOCACHE=/tmp/gocache W=/tmp/work/x "
              "BIN=/tmp/work/bin OTHER=/tmp/other\n")
        with tempfile.TemporaryDirectory() as td:
            steps = deepswe._dockerfile_steps(fake_task(Path(td), df))
        self.assertEqual(steps, ["export GOCACHE=/var/tmp/gocache W=/tmp/work/x "
                                 "BIN=/tmp/work/bin OTHER=/var/tmp/other"])


class PytestPinTest(unittest.TestCase):
    def _script(self, run):
        with tempfile.TemporaryDirectory() as td:
            task = fake_task(Path(td), f"FROM x\nRUN {run}\n")
            task["language"] = "python"
            return deepswe.setup_script_v2(task)

    def test_unpinned_python_tasks_get_pytest_8(self):
        self.assertIn("PIP_CONSTRAINT=/opt/py-constraints.txt", self._script("pip3 install -r r.txt"))

    def test_dependencies_resolve_as_of_the_dataset_date(self):
        script = self._script("pip3 install -r r.txt")
        self.assertIn(f"UV_EXCLUDE_NEWER={deepswe.DEPS_CUTOFF}", script)
        self.assertNotIn("NPM_CONFIG_BEFORE", script)
        self.assertIn(f"PIP_UPLOADED_PRIOR_TO={deepswe.DEPS_CUTOFF}", script)
        self.assertLess(script.index("PIP_UPLOADED_PRIOR_TO"), script.index("r.txt"))

    def test_mislabeled_pip_task_gets_the_python_venv(self):
        with tempfile.TemporaryDirectory() as td:
            task = fake_task(Path(td), "FROM x\nRUN python -m pip install -r requirements.txt\n")
            task["language"] = "typescript"
            self.assertIn("uv venv /opt/py", deepswe.setup_script_v2(task))

    def test_editable_repo_is_reinstalled_after_its_dependents(self):
        script = self._script("pip3 install -e . && pip3 install -r requirements-dev.txt")
        self.assertGreater(script.index("pip install --no-deps -e ."), script.index("requirements-dev.txt"))
        self.assertNotIn("--no-deps -e .", self._script("pip3 install -r r.txt"))

    def test_tasks_requiring_pytest_9_are_not_constrained(self):
        self.assertNotIn("PIP_CONSTRAINT", self._script("pip install 'pytest>=9.0.0'"))


class NodeVerifyTest(unittest.TestCase):
    def _script(self, run):
        with tempfile.TemporaryDirectory() as td:
            task = fake_task(Path(td), f"FROM x\nRUN {run}\n")
            task["language"] = "typescript"
            return deepswe.setup_script_v2(task)

    def test_bun_projects_install_bun(self):
        script = self._script("cd backend && bun install")
        self.assertIn("npm install -g bun", script)
        self.assertIn("nodejs npm", script)
        self.assertNotIn("npm install -g bun", self._script("npm install"))

    def test_npm_projects_do_not_require_pnpm(self):
        self.assertNotIn("pnpm --version", self._script("npm install"))

    def test_pnpm_projects_verify_pnpm(self):
        self.assertIn("pnpm --version", self._script("pnpm i --frozen-lockfile"))


class NodeForOtherLanguagesTest(unittest.TestCase):
    def _script(self, run):
        with tempfile.TemporaryDirectory() as td:
            task = fake_task(Path(td), f"FROM x\nRUN {run}\n")
            task["language"] = "rust"
            return deepswe.setup_script_v2(task)

    def test_rust_task_using_npm_gets_nodejs(self):
        self.assertIn("nodejs npm", self._script("node --version && npm install -g junit-to-ctrf"))

    def test_rust_task_without_node_does_not(self):
        self.assertNotIn("nodejs", self._script("cargo fetch"))


class ScratchSizeTest(unittest.TestCase):
    def test_rust_and_listed_big_tasks_get_12_gib(self):
        self.assertEqual(deepswe.scratch_gib({"id": "x", "language": "Rust"}), 12)
        self.assertEqual(deepswe.scratch_gib(
            {"id": "arktype-json-schema-refs-dependencies", "language": "typescript"}), 12)
        self.assertEqual(deepswe.scratch_gib({"id": "x", "language": "go"}), 6)


class PythonVenvSetupTest(unittest.TestCase):
    def _script(self, language):
        df = "FROM x\nRUN pip install -e .\n"
        with tempfile.TemporaryDirectory() as td:
            task = fake_task(Path(td), df)
            task["language"] = language
            return deepswe.setup_script_v2(task)

    def test_python_tasks_get_a_312_venv_before_the_dockerfile_steps(self):
        script = self._script("python")
        venv = script.index("uv venv /opt/py --python 3.12")
        self.assertLess(venv, script.index("pip install --break-system-packages -e ."))
        self.assertIn("exec /opt/py/bin/%s", script)
        self.assertNotIn("ln -sf /opt/py", script)
        # Console scripts are linked after the task's own pip installs.
        self.assertGreater(script.index("for f in /opt/py/bin/*"),
                           script.index("pip install --break-system-packages -e ."))

    def test_other_languages_keep_the_distro_python(self):
        self.assertNotIn("uv venv", self._script("go"))


class ToolchainGateTest(unittest.TestCase):
    def _script(self, test_sh=None):
        with tempfile.TemporaryDirectory() as td:
            task = fake_task(Path(td), "FROM x\nRUN pip install -e .\n")
            if test_sh is not None:
                tests = task["dir"] / "tests"
                tests.mkdir()
                (tests / "test.sh").write_text(test_sh, encoding="utf-8")
            return deepswe.setup_script_v2(task)

    def test_base_apt_line_installs_sync_and_archive_tools(self):
        self.assertIn("rsync unzip xz-utils", self._script())

    def test_require_cmd_gate_after_venv_scripts_and_final_verify(self):
        script = self._script(
            'require_cmd() { command -v "$1" >/dev/null 2>&1 || exit 127; }\n'
            "require_cmd node; require_cmd pnpm\n"
            "require_cmd node; require_cmd pytest\n")
        # Order-preserving and unique: the duplicate node collapses, and the
        # require_cmd() definition line itself declares no tool.
        self.assertIn("for _cmd in node pnpm pytest;", script)
        self.assertEqual(script.count("SETUP_TOOLCHAIN_MISSING $_cmd"), 1)
        self.assertTrue(script.rstrip().endswith('[ "$_deepswe_missing" -eq 0 ] || exit 1'))
        gate = script.index("SETUP_TOOLCHAIN_MISSING")
        self.assertGreater(gate, script.index("for f in /opt/py/bin/*"))  # venv scripts linked first
        self.assertGreater(gate, script.index("git config core.hooksPath /dev/null"))  # after final verify

    def test_no_require_cmd_no_gate(self):
        self.assertNotIn("SETUP_TOOLCHAIN_MISSING", self._script())
        self.assertNotIn("SETUP_TOOLCHAIN_MISSING", self._script("# no tools needed\n"))


class ClassifyEvalTest(unittest.TestCase):
    def test_all_missing_fast_is_invalid(self):
        # Modelled on runs/adaptix-name-mapping-aliases (elapsed_ms=206).
        status, reason = deepswe.classify_eval(eval_text(206, MISSING_TAIL), ZERO_REWARD)
        self.assertEqual(status, "invalid")
        self.assertIn("< 5s", reason)

    def test_all_missing_after_build_failure_is_valid_fail(self):
        # Modelled on runs/go-git-worktree-merge-conflicts: the patch broke the
        # build (eval 20 s), every test is missing -> a genuine failure.
        status, reason = deepswe.classify_eval(eval_text(20537, MISSING_TAIL), ZERO_REWARD)
        self.assertEqual((status, reason), ("valid", None))

    def test_verifier_error_is_invalid(self):
        text = eval_text(20000, "[verifier] ERROR: missing pytest; PATH=/usr/sbin:/usr/bin:/sbin:/bin\n")
        status, reason = deepswe.classify_eval(text, ZERO_REWARD)
        self.assertEqual((status, reason), ("invalid", "[verifier] ERROR in eval.out"))

    def test_missing_reward_is_invalid(self):
        status, reason = deepswe.classify_eval(eval_text(20000, "MISSING_REWARD_JSON"), None)
        self.assertEqual(status, "invalid")
        self.assertIn("missing reward", reason)
        status, _ = deepswe.classify_eval(eval_text(20000, "ok"), {"raw": "MISSING_REWARD_JSON"})
        self.assertEqual(status, "invalid")

    def test_fast_eval_is_invalid_only_without_passes(self):
        status, reason = deepswe.classify_eval(eval_text(900, "nothing ran\n"), ZERO_REWARD)
        self.assertEqual(status, "invalid")
        self.assertIn("< 5s", reason)
        # csstree: 16 715 p2p tests really pass in 2.6 s -> valid.
        fast = {"reward": 0, "f2p_total": 79, "f2p_passed": 0, "p2p_total": 16715, "p2p_passed": 16715}
        self.assertEqual(deepswe.classify_eval(eval_text(2600, "ok\n"), fast), ("valid", None))

    def test_valid_pass_and_valid_fail(self):
        # Modelled on runs/abs-module-cache-flags (elapsed_ms=14227, reward 1).
        ok = {"reward": 1, "f2p_total": 20, "f2p_passed": 20, "p2p_total": 3, "p2p_passed": 3}
        self.assertEqual(deepswe.classify_eval(eval_text(14227, "[verifier] all green\n"), ok),
                         ("valid", None))
        # Tests ran and failed: zero passes but not missing -> valid (resolved=False).
        fail_tail = "[verifier] [f2p] tests.x.test_y\n    AssertionError: boom\n"
        self.assertEqual(deepswe.classify_eval(eval_text(30000, fail_tail), ZERO_REWARD),
                         ("valid", None))


class AgentNeverRanTest(unittest.TestCase):
    def test_reasons_from_agent_result(self):
        reason = deepswe._agent_never_ran_reason
        self.assertEqual(
            reason({"harness_panic": "boom"}, {"calls": 0}, ""),
            "agent never ran: harness_panic: boom")
        self.assertEqual(
            reason({"error": "no windagent.json (rc=101)"}, {"calls": 0}, ""),
            "agent never ran: error: no windagent.json (rc=101)")
        self.assertEqual(
            reason({"aborted_after_setup": True}, {"calls": 0}, ""),
            "agent never ran: aborted_after_setup")
        self.assertEqual(
            reason({"turn": None}, {"calls": 3}, ""),
            "agent never ran: no turn")
        self.assertEqual(
            reason({"turn": {"state": "failed"}}, {"calls": 0}, ""),
            "agent never ran: usage.calls == 0")

    def test_agent_that_ran_or_produced_a_patch_is_graded(self):
        reason = deepswe._agent_never_ran_reason
        # Turn ran and made model calls: an empty patch is a genuine result.
        self.assertIsNone(reason({"turn": {"state": "completed"}}, {"calls": 2}, ""))
        # A non-empty patch is graded even when no turn was recorded.
        self.assertIsNone(reason({"error": "x"}, {"calls": 0}, "diff --git a/x b/x\n"))


class ZipTopTest(unittest.TestCase):
    FULL = "68dafce500a85227b996d8fcab466d7a0c88809e"  # eicrud short-hash case

    def _fake_zip(self, dest: Path) -> Path:
        zp = dest / f"eicrud-{self.FULL}.zip"
        with zipfile.ZipFile(zp, "w") as zf:
            zf.writestr(f"eicrud-{self.FULL}/hello.txt", "hi\n")
        return zp

    def test_short_commit_resolves_full_top(self):
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            zp = self._fake_zip(tmp)
            src = tmp / "src"
            src.mkdir()
            with zipfile.ZipFile(zp) as zf:
                zf.extractall(src)
            top = deepswe._resolve_zip_top(src, "eicrud", "68dafce")
            self.assertEqual(top, src / f"eicrud-{self.FULL}")
            # A stray dir next to the top must not derail prefix resolution.
            (src / "stray").mkdir()
            self.assertEqual(deepswe._resolve_zip_top(src, "eicrud", "68dafce"), top)
            self.assertIsNone(deepswe._resolve_zip_top(tmp / "nope", "eicrud", "68dafce"))

    def test_prepare_snapshot_reuses_extracted_top(self):
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            downloads = tmp / "downloads"
            downloads.mkdir()
            zp = self._fake_zip(downloads)
            task = {"id": "eicrud-keyset-pagination-cursor", "repo_name": "eicrud",
                    "slug": "eicrud/eicrud", "base_commit": "68dafce"}
            with mock.patch.object(deepswe, "RUNS", tmp / "runs"), \
                    mock.patch.object(deepswe, "DOWNLOADS", downloads):
                t1 = deepswe.prepare_snapshot(task, tmp / "ws1")
                self.assertEqual((t1 / "hello.txt").read_text(encoding="utf-8"), "hi\n")
                zp.unlink()  # second call must reuse the extracted top, not re-extract
                t2 = deepswe.prepare_snapshot(task, tmp / "ws2")
                self.assertEqual((t2 / "hello.txt").read_text(encoding="utf-8"), "hi\n")

    def test_snapshot_keeps_crlf_bytes_and_ignores_windagent_files(self):
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            downloads = tmp / "downloads"
            downloads.mkdir()
            zp = downloads / f"eicrud-{self.FULL}.zip"
            with zipfile.ZipFile(zp, "w") as zf:
                zf.writestr(f"eicrud-{self.FULL}/LICENSE", "a\r\nb\r\n")
            glob_cfg = tmp / "gitconfig"
            glob_cfg.write_text("[core]\n\tautocrlf = true\n", encoding="utf-8")
            task = {"id": "eicrud-keyset-pagination-cursor", "repo_name": "eicrud",
                    "slug": "eicrud/eicrud", "base_commit": "68dafce"}
            with mock.patch.object(deepswe, "RUNS", tmp / "runs"), \
                    mock.patch.object(deepswe, "DOWNLOADS", downloads), \
                    mock.patch.dict(os.environ, {"GIT_CONFIG_GLOBAL": str(glob_cfg)}):
                ws = deepswe.prepare_snapshot(task, tmp / "ws")
                self.assertEqual(deepswe.git(ws, "ls-files", "--eol", "LICENSE").stdout.split()[0],
                                 "i/crlf")
                (ws / ".windagent").mkdir()
                (ws / ".windagent" / "gateway.json").write_text("{}", encoding="utf-8")
                self.assertEqual(deepswe.git(ws, "status", "--porcelain").stdout, "")


class PatchSelectTest(unittest.TestCase):
    def _write_guest(self, td: Path, data: bytes) -> Path:
        out = td / "agent-out"
        out.mkdir(parents=True, exist_ok=True)
        (out / "guest.patch").write_bytes(data)
        return out

    def test_guest_preferred_when_exit0_untruncated(self):
        with tempfile.TemporaryDirectory() as td:
            out = self._write_guest(Path(td), b"diff --guest\n")
            patch, source, gb, hb = deepswe._select_patch(
                "diff --host\n", out, {"phases": {"guest_patch": {"exit": 0, "bytes": 13, "truncated": False}}})
            self.assertEqual((patch, source), ("diff --guest\n", "guest"))
            self.assertEqual((gb, hb), (13, 12))

    def test_fallbacks(self):
        with tempfile.TemporaryDirectory() as td:
            out = self._write_guest(Path(td), b"diff --guest\n")
            for phase in ({"exit": 1, "truncated": False}, {"exit": 0, "truncated": True}, {}):
                patch, source, gb, hb = deepswe._select_patch(
                    "diff --host\n", out, {"phases": {"guest_patch": phase}})
                self.assertEqual((patch, source), ("diff --host\n", "host"))
                self.assertEqual((gb, hb), (13, 12))
            patch, source, gb, hb = deepswe._select_patch("diff --host\n", Path(td) / "missing", {})
            self.assertEqual((source, gb), ("host", 0))


class HostPatchTest(unittest.TestCase):
    def test_scratch_path_classification(self):
        for path in ("scratch.txt", "src/probe_a.py", "a/.scratch/b.py", ".scratch/x",
                     "tmp/out.py", "repro.py", "src/debug_main.py", "src\\tmp_x.py"):
            self.assertTrue(deepswe._is_scratch_path(path), path)
        for path in ("src/feature.py", "new_feature.py", "src/attempt.py", ".windagent/x"):
            self.assertFalse(deepswe._is_scratch_path(path), path)

    def test_host_patch_tracked_committed_and_untracked_non_scratch_only(self):
        with tempfile.TemporaryDirectory() as td:
            ws = Path(td)
            deepswe.git(ws, "init", "-q")
            deepswe.git(ws, "config", "user.email", "swe@localhost")
            deepswe.git(ws, "config", "user.name", "swe")
            deepswe.git(ws, "config", "core.autocrlf", "false")
            (ws / ".gitignore").write_text("ignored.txt\nbuild/\n", encoding="utf-8")
            (ws / "tracked.txt").write_text("base\n", encoding="utf-8")
            deepswe.git(ws, "add", "-A")
            deepswe.git(ws, "commit", "-q", "-m", "base")
            deepswe.git(ws, "tag", deepswe.BASE_TAG)
            # Committed after the tag, and an uncommitted tracked modification.
            (ws / "committed.txt").write_text("committed-file\n", encoding="utf-8")
            deepswe.git(ws, "add", "committed.txt")
            deepswe.git(ws, "commit", "-q", "-m", "agent wip")
            (ws / "tracked.txt").write_text("base\nmodified-line\n", encoding="utf-8")
            # Intended new untracked files.
            (ws / "new_feature.py").write_text("feature = 1\n", encoding="utf-8")
            (ws / "sub").mkdir()
            (ws / "sub" / "real.py").write_text("real = 2\n", encoding="utf-8")
            # Scratch-like and ignored leftovers that must stay out.
            for name in ("scratch_notes.txt", "probe_test.py", "tmp_out.txt",
                         "repro.py", "debug_x.py"):
                (ws / name).write_text(f"junk {name}\n", encoding="utf-8")
            (ws / ".scratch").mkdir()
            (ws / ".scratch" / "thing.py").write_text("junk scratchdir\n", encoding="utf-8")
            (ws / "sub" / "tmp_leftover.py").write_text("junk sub-tmp\n", encoding="utf-8")
            (ws / "ignored.txt").write_text("junk ignored\n", encoding="utf-8")
            (ws / "build").mkdir()
            (ws / "build" / "out.txt").write_text("junk build\n", encoding="utf-8")

            patch = deepswe._host_patch(ws)

            self.assertIn("modified-line", patch)
            self.assertIn("committed.txt", patch)
            self.assertIn("new_feature.py", patch)
            self.assertIn("sub/real.py", patch)
            for excluded in ("scratch_notes.txt", "probe_test.py", "tmp_out.txt",
                             "repro.py", "debug_x.py", ".scratch/thing.py",
                             "tmp_leftover.py", "ignored.txt", "build/out.txt",
                             "junk scratchdir", "junk ignored"):
                self.assertNotIn(excluded, patch)


class RipgrepSetupTest(unittest.TestCase):
    def _script(self, language):
        with tempfile.TemporaryDirectory() as td:
            task = fake_task(Path(td))
            task["language"] = language
            return deepswe.setup_script_v2(task)

    def test_setup_v2_installs_ripgrep_best_effort_for_every_language(self):
        for language in ("python", "go", "rust", "typescript"):
            script = self._script(language)
            self.assertIn("apt-get install -y -qq ripgrep || true\n", script, language)
            # Best-effort line runs after the main apt install, not inside it.
            self.assertLess(script.index("apt-get install -y -qq git"),
                            script.index("apt-get install -y -qq ripgrep || true"))


class BaseEnvTest(unittest.TestCase):
    def test_defaults_and_overrides(self):
        with tempfile.TemporaryDirectory() as td:
            p = Path(td)
            with mock.patch.dict(os.environ, {}, clear=True):
                env = deepswe.base_env("t", "agent", p, p, p, 1800, 3600, 1800)
            self.assertEqual(env["DEEP_WALL_CAP_SECS"], "14400")
            self.assertEqual(env["DEEP_FALLBACK_MODEL"],
                             "openrouter/meta/muse-ember-1.1:free")
            self.assertEqual(env["DEEP_IMPORT_TIMEOUT_SECS"], "900")
            self.assertEqual(env["DEEP_PAUSE_ON_PROVIDER_WAIT"], "1")
            self.assertEqual(env["DEEP_TURN_RETRIES"], "6")
            self.assertIn("WINDAGENT_GATEWAY_FIRST_BYTE_TIMEOUT_SECS=120", env["DEEP_HOST_ENV"])
            self.assertIn("WINDAGENT_FINISH_GATE=1", env["DEEP_HOST_ENV"])
            self.assertIn("WINDAGENT_TURN_DEADLINE_SECS=", env["DEEP_HOST_ENV"])
            with mock.patch.dict(os.environ, {"DEEP_WALL_CAP_SECS": "42", "DEEP_TURN_RETRIES": "2"}):
                env = deepswe.base_env("t", "agent", p, p, p, 1800, 3600, 1800)
            self.assertEqual(env["DEEP_WALL_CAP_SECS"], "42")
            self.assertEqual(env["DEEP_TURN_RETRIES"], "2")
            # An explicit empty string still means "no fallback".
            with mock.patch.dict(os.environ, {"DEEP_FALLBACK_MODEL": ""}):
                env = deepswe.base_env("t", "agent", p, p, p, 1800, 3600, 1800)
            self.assertEqual(env["DEEP_FALLBACK_MODEL"], "")
            with mock.patch.dict(os.environ,
                                   {"DEEP_FALLBACK_MODEL": "openrouter/other:free"}):
                env = deepswe.base_env("t", "agent", p, p, p, 1800, 3600, 1800)
            self.assertEqual(env["DEEP_FALLBACK_MODEL"], "openrouter/other:free")

    def test_base_env_passes_snapshot_dir(self):
        # P3.6: snapshot mode is off by default (env byte-identical to before);
        # when the driver env enables it, base_env forwards the value and
        # _run_task addresses the per-task <run>/setup-snapshot dir.
        with tempfile.TemporaryDirectory() as td:
            p = Path(td)
            with mock.patch.dict(os.environ, {}, clear=True):
                env = deepswe.base_env("t", "agent", p, p, p, 1800, 3600, 1800)
                self.assertNotIn("DEEP_SETUP_SNAPSHOT_DIR", env)
                self.assertNotIn("DEEP_SAVE_SETUP_SNAPSHOT", env)
                self.assertNotIn("DEEP_SNAPSHOT_ONLY", env)
                self.assertIsNone(deepswe._setup_snapshot_dir(p))
            with mock.patch.dict(os.environ,
                                   {"DEEP_SETUP_SNAPSHOT_DIR": "/snapshots"}):
                env = deepswe.base_env("t", "agent", p, p, p, 1800, 3600, 1800)
                self.assertEqual(env["DEEP_SETUP_SNAPSHOT_DIR"], "/snapshots")
                self.assertEqual(deepswe._setup_snapshot_dir(p), p / "setup-snapshot")
            with mock.patch.dict(os.environ, {"DEEP_SETUP_SNAPSHOT_DIR": ""}):
                env = deepswe.base_env("t", "agent", p, p, p, 1800, 3600, 1800)
                self.assertNotIn("DEEP_SETUP_SNAPSHOT_DIR", env)
                self.assertIsNone(deepswe._setup_snapshot_dir(p))


def session_line(n: int) -> str:
    return json.dumps({"type": "model_call_finished",
                       "payload": {"input_tokens": n, "output_tokens": 1, "reasoning_tokens": 0}})


class WorkflowUsageTest(unittest.TestCase):
    """P4.5: autonomous prompt, workflow_usage metrics, 2h timeout, report."""

    def _call(self, cid, tool, args):
        return {"kind": "assistant_message", "tool_calls": [
            {"tool_call_id": cid, "tool": tool, "arguments": json.dumps(args)}]}

    def _result(self, cid, tool, text, is_error=False):
        return {"kind": "tool_result", "tool_call_id": cid, "tool": tool,
                "text": text, "is_error": is_error}

    def _note(self, text):
        return {"kind": "note", "text": text}

    def _write_items(self, path: Path, items):
        lines = [json.dumps({"type": "item_completed", "seq": i + 1,
                             "payload": {"kind": it["kind"], "item": it}})
                 for i, it in enumerate(items)]
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("\n".join(lines) + "\n", encoding="utf-8")
        return path

    def test_agent_prompt_names_autonomous_workflow(self):
        with tempfile.TemporaryDirectory() as td:
            prompt = deepswe.agent_prompt(fake_task(Path(td)))
        self.assertIn("autonomous mode", prompt.lower())
        self.assertIn("2 hours", prompt)
        order = [prompt.index(tok) for tok in
                 ("spec_write", "run_probe", "run_tests", "request_review", "submit")]
        self.assertEqual(order, sorted(order), prompt)
        self.assertIn("todo_write", prompt)
        for skill in ("repo-orientation", "writing-spec", "working-checklist",
                      "test-first-bugfix",
                      "verification-before-completion", "requesting-review"):
            self.assertIn(skill, prompt)
        self.assertIn("activate_skill", prompt)

    def test_spec_write_patches_replay_into_rows(self):
        p1, p2 = "python3 /tmp/probe-s1.py", "python3 /tmp/probe-s2.py"
        items = [
            self._call("s1", "spec_write", {"rows": [
                {"id": "S1", "spec_ref": "a", "expected": "x", "probe": p1, "kind": "spec"},
                {"id": "S2", "spec_ref": "b", "expected": "y", "probe": p2, "kind": "falsy"},
                {"id": "S3", "spec_ref": "c", "expected": "ValueError", "probe": "python3 /tmp/p3.py",
                 "kind": "error"}]}),
            self._result("s1", "spec_write", "Spec updated: 3 rows."),
            # A rejected call changes nothing.
            self._call("s2", "spec_write", {"remove": ["S1"]}),
            self._result("s2", "spec_write", "spec_write rejected", is_error=True),
            # Status-only patch, a row the runtime rejects (blocked without
            # reason), a masked probe (rejected), a cleared field, an update of
            # an unknown id, a new row without `expected` and a remove.
            self._call("s3", "spec_write", {"update": [
                {"id": "S1", "status": "completed"},
                {"id": "S3", "status": "blocked"},
                {"id": "S2", "probe": p2 + " | tail -5"},
                {"id": "S2", "expected": ""},
                {"id": "S7", "status": "pending"}],
                "rows": [{"id": "S8", "probe": "python3 /tmp/p8.py", "kind": "spec"}],
                "remove": ["S9"]}),
            self._result("s3", "spec_write", "Spec updated: 3 rows."),
            # Later todo_write items never override the spec.
            self._call("t1", "todo_write", {"items": [
                {"id": "T1", "text": "do it", "status": "in_progress"}]}),
            self._result("t1", "todo_write", "Checklist updated: 1 items"),
        ]
        with tempfile.TemporaryDirectory() as td:
            path = self._write_items(Path(td) / "session.jsonl", items)
            rows = {r["id"]: r for r in deepswe.session_registry_rows(path)}
            usage = deepswe.workflow_usage(path)
        self.assertEqual(sorted(rows), ["S1", "S2", "S3"])
        self.assertEqual(rows["S1"]["status"], "completed")
        self.assertEqual(rows["S1"]["probe"], p1)
        self.assertEqual(rows["S2"]["probe"], p2)
        self.assertEqual(rows["S2"]["expected"], "")
        self.assertEqual(rows["S3"]["status"], "pending")
        self.assertEqual(usage["rows"], 3)
        self.assertEqual(usage["kinds"], {"spec": 1, "falsy": 1, "error": 1})

    def test_workflow_usage_counts_rows_and_bounces(self):
        p1, p2 = "python3 -m pytest tests/test_a.py -q", "python3 /tmp/probe2.py"
        items = [
            # A rejected todo_write must not become the latest rows.
            self._call("todo0", "todo_write", {"items": [
                {"id": "R9", "status": "completed", "kind": "spec", "probe": "false"}]}),
            self._result("todo0", "todo_write", "todo_write rejected", is_error=True),
            self._call("todo1", "todo_write", {"items": [
                {"id": "R1", "status": "completed", "kind": "spec", "probe": p1},
                {"id": "R2", "status": "completed", "kind": "falsy", "probe": p2},
                {"id": "R3", "status": "pending", "kind": "api",
                 "probe": "python3 /tmp/probe3.py"}]}),
            self._result("todo1", "todo_write", "Đã cập nhật 3 việc."),
            # R2 green only before the edit -> uncovered at end, and never red.
            self._call("run2", "run_tests", {"path": "tests"}),
            self._result("run2", "run_tests",
                         f"exit code: 0\ncommand: {p2}\nTESTS: 1 passed\n"),
            # R1 red before the edit, green after it -> covered, not never-red.
            self._call("run1a", "run_command", {"command": p1}),
            self._result("run1a", "run_command", "exit code: 1\nFAILED tests/test_a.py::test_a\n"),
            self._call("edit1", "write_file", {"path": "src/a.py", "content": "x"}),
            self._result("edit1", "write_file", "ok"),
            self._call("run1b", "run_command", {"command": p1}),
            self._result("run1b", "run_command", "exit code: 0\n1 passed\n"),
            self._call("rev1", "request_review", {"focus": "R2"}),
            self._result("rev1", "request_review",
                         "REVIEW rev=1 verdict=ready findings=0 dropped=0 "
                         "pre_existing=0 timeout=false raw=.windagent/review/rev-1.md\n"),
            self._call("rev2", "request_review", {}),
            self._result("rev2", "request_review",
                         "REVIEW rev=2 verdict=fix-first findings=1 dropped=0 "
                         "pre_existing=0 timeout=false raw=.windagent/review/rev-2.md\n"),
            self._note("Workflow gate (autonomous): phase implement. Still blocking:\n"
                       "- Open rows: R3 (pending). Run each probe green.\n"
                       "Fix every blocker, then finish again."),
            self._note("Review gate: autonomous mode requires one independent review "
                       "this turn. Call `request_review`."),
            self._call("sub1", "submit", {"summary": "s"}),
            self._result("sub1", "submit",
                         "Submit rejected (the turn is not finished). Fix this, then "
                         "call submit again:\n"
                         "Workflow gate (autonomous): phase verify. Still blocking:\n"
                         "- Missing row kinds implied by the spec: api. Add a row.\n",
                         is_error=True),
            self._call("sub2", "submit", {"summary": "s"}),
            self._result("sub2", "submit",
                         "Submission accepted: 1 verified, 0 unverified, "
                         "0 spec-silent, 0 blocked; known failures: none."),
        ]
        with tempfile.TemporaryDirectory() as td:
            usage = deepswe.workflow_usage(self._write_items(Path(td) / "session.jsonl", items))
            self.assertEqual(usage["rows"], 3)
            self.assertEqual(usage["kinds"], {"spec": 1, "falsy": 1, "api": 1})
            self.assertEqual(usage["completed_covered"], 1)
            self.assertEqual(usage["uncovered_at_end"], 1)
            self.assertEqual(usage["never_red"], 1)
            self.assertEqual(usage["gate_bounces"], 3)
            self.assertEqual((usage["gate_bounces_hard"], usage["gate_bounces_soft"],
                              usage["gate_bounces_review"]), (1, 1, 1))
            self.assertEqual(usage["review_runs"], 2)
            self.assertEqual(usage["review_verdicts"], {"ready": 1, "fix-first": 1})
            # Last gate *note* wins; the phase inside the submit rejection
            # text and the accepted submit after it do not override it.
            self.assertEqual(usage["phase_at_end"], "implement")

            # No gate note but an accepted submit -> done; missing log -> zeros.
            done = deepswe.workflow_usage(self._write_items(
                Path(td) / "done.jsonl", items[:4] + items[-2:]))
            self.assertEqual(done["phase_at_end"], "done")
            missing = deepswe.workflow_usage(Path(td) / "nope.jsonl")
            self.assertEqual((missing["rows"], missing["gate_bounces"],
                              missing["phase_at_end"]), (0, 0, "unknown"))

    def test_workflow_report_columns_render(self):
        workflow = {"rows": 3, "completed_covered": 1, "uncovered_at_end": 1,
                    "never_red": 1, "kinds": {"spec": 1, "falsy": 1, "api": 1},
                    "gate_bounces": 3, "gate_bounces_hard": 1, "gate_bounces_soft": 1,
                    "gate_bounces_review": 1, "review_runs": 2,
                    "review_verdicts": {"ready": 1, "fix-first": 1},
                    "phase_at_end": "implement"}
        with tempfile.TemporaryDirectory() as td:
            run = Path(td) / "task-a"
            run.mkdir(parents=True)
            (run / "result.json").write_text(json.dumps({"workflow": workflow}),
                                              encoding="utf-8")
            text = report.build_report(Path(td), first=None)
        self.assertIn("## Workflow metrics (autonomous, final attempt)", text)
        self.assertIn("| gate bounces | 3 (hard 1, soft 1, review 1) |", text)
        self.assertIn("| wf rows | covered | uncovered | never-red | kinds |"
                      " gate bounces | reviews | phase |", text)
        self.assertIn("3 (h1/s1/r1)", text)
        self.assertIn("2 (fix-first:1, ready:1)", text)
        self.assertIn("spec:1", text)
        self.assertIn("| implement |", text)

    def test_agent_timeout_default_is_two_hours(self):
        with tempfile.TemporaryDirectory() as td:
            tasks = Path(td) / "tasks"
            (tasks / "some-task").mkdir(parents=True)
            with mock.patch.object(deepswe, "TASKS_ROOT", tasks), \
                    mock.patch.object(deepswe, "already_done", return_value=False), \
                    mock.patch.object(deepswe, "run_task", return_value={}) as run_task, \
                    mock.patch.object(sys, "argv", ["deepswe.py", "--first", "1"]):
                self.assertEqual(deepswe.main(), 0)
            self.assertEqual(run_task.call_args.args[1], 7200)

        import deepswe_queue
        seen = {}

        class FakeDriver:
            def run_task(self, *args, **kwargs):
                seen["args"] = args
                return {"resolved": True}

        with mock.patch.object(deepswe_queue, "_load_deepswe",
                               return_value=FakeDriver()):
            deepswe_queue.run_one(("some-task", "normal"))
        self.assertEqual(seen["args"][1], 7200)


class PreserveAttemptTest(unittest.TestCase):
    def test_preserve_and_all_attempts_usage(self):
        with tempfile.TemporaryDirectory() as td:
            run = Path(td)
            self.assertEqual(deepswe._preserve_previous_attempt(run), 1)  # first run
            (run / "agent-out").mkdir()
            (run / "agent-out" / "session.jsonl").write_text(session_line(10) + "\n", encoding="utf-8")
            (run / "agent.stdout.log").write_text("log1\n", encoding="utf-8")
            self.assertEqual(deepswe._preserve_previous_attempt(run), 2)
            self.assertTrue((run / "agent-out.attempt1" / "session.jsonl").exists())
            self.assertEqual((run / "agent.stdout.attempt1.log").read_text(encoding="utf-8"), "log1\n")
            self.assertFalse((run / "agent-out").exists())
            (run / "agent-out").mkdir()
            (run / "agent-out" / "session.jsonl").write_text(session_line(5) + "\n", encoding="utf-8")
            (run / "agent.stdout.log").write_text("log2\n", encoding="utf-8")
            self.assertEqual(deepswe._preserve_previous_attempt(run), 3)
            (run / "agent-out").mkdir()
            (run / "agent-out" / "session.jsonl").write_text(session_line(1) + "\n", encoding="utf-8")
            usage = deepswe.all_attempts_usage(run)
            self.assertEqual((usage["input"], usage["calls"], usage["output"]), (16, 3, 3))


def _call_line(**payload) -> str:
    return json.dumps({"type": "model_call_finished", "payload": payload})


class TokenAggregationTest(unittest.TestCase):
    """P1.5: cache/TTFB aggregation, item-kind bytes, A/B refusal."""

    def _write(self, path: Path, lines: list[str]) -> Path:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("\n".join(lines) + "\n", encoding="utf-8")
        return path

    def test_cache_and_ttfb_shares(self):
        with tempfile.TemporaryDirectory() as td:
            lines = [
                _call_line(input_tokens=1000, cache_read_tokens=800, output_tokens=10,
                           first_byte_ms=200, started=0, ended=1200, masked_results=2),
                _call_line(input_tokens=3000, cache_read_tokens=600, output_tokens=10,
                           first_byte_ms=300, started=2000, ended=5000),
                # No first_byte_ms: duration still counts, numerator does not.
                _call_line(input_tokens=1000, cache_read_tokens=1000, output_tokens=10,
                           started=6000, ended=7000),
            ]
            path = self._write(Path(td) / "session.jsonl", lines)
            usage = deepswe.token_usage(path)
            self.assertEqual((usage["input"], usage["cached"], usage["calls"]), (5000, 2400, 3))
            self.assertEqual(usage["max_ctx"], 3000)
            self.assertEqual(usage["first_byte_ms"], 500)
            self.assertEqual(usage["model_time_ms"], 5200)
            self.assertEqual(usage["ttfb_ms"], 500)
            self.assertAlmostEqual(deepswe.cache_share(usage), 2400 / 5000)
            self.assertAlmostEqual(deepswe.ttfb_share(usage), 500 / 5200)

            stats = report.parse_session(path)
            self.assertEqual(stats["masked_results"], 2)
            self.assertTrue(stats["masked_logged"])
            self.assertAlmostEqual(report.cache_share(stats), 2400 / 5000)
            self.assertAlmostEqual(report.ttfb_share(stats), 500 / 5200)

            # all_attempts_usage sums the new fields across attempts too.
            run = Path(td) / "run"
            self._write(run / "agent-out" / "session.jsonl", lines[:1])
            self._write(run / "agent-out.attempt1" / "session.jsonl", lines[1:2])
            total = deepswe.all_attempts_usage(run)
            self.assertEqual((total["cached"], total["max_ctx"]), (1400, 3000))
            self.assertEqual(total["ttfb_ms"], 500)
            self.assertAlmostEqual(deepswe.cache_share(total), 1400 / 4000)

    def test_tool_result_share_by_item_kind(self):
        lines = [
            json.dumps({"type": "item_completed", "payload": {
                "kind": "tool_result",
                "item": {"kind": "tool_result", "text": "x" * 800}}}),
            json.dumps({"type": "item_completed", "payload": {
                "kind": "assistant_message",
                "item": {"kind": "assistant_message", "text": "a" * 100,
                         "tool_calls": [{"tool": "grep", "arguments": "{}"}]}}}),
            json.dumps({"type": "item_completed", "payload": {
                "kind": "user_message",
                "item": {"kind": "user_message",
                         "content": [{"type": "text", "text": "u" * 200}]}}}),
            # Old logs without the full item fall back to text_preview.
            json.dumps({"type": "item_completed", "payload": {
                "kind": "note", "text_preview": "n" * 94}}),
            json.dumps({"type": "compaction_started", "payload": {"tokens_before": 130000}}),
            _call_line(input_tokens=10, started=0, ended=10, stop_reason="error",
                       error="Provider trả lỗi: provider error 400: "
                             "maximum context length exceeded"),
        ]
        with tempfile.TemporaryDirectory() as td:
            path = self._write(Path(td) / "session.jsonl", lines)
            stats = report.parse_session(path)
            self.assertEqual(stats["item_bytes"]["tool_result"], 800)
            self.assertEqual(stats["item_bytes"]["assistant_message"], 106)
            self.assertEqual(stats["item_bytes"]["user_message"], 200)
            self.assertEqual(stats["item_bytes"]["note"], 94)
            self.assertAlmostEqual(report.tool_result_share(stats), 800 / 1200)
            self.assertEqual(stats["compactions"], 1)
            self.assertEqual(stats["overflow_errors"], 1)

            run = Path(td) / "task-a"
            self._write(run / "agent-out" / "session.jsonl", lines)
            (run / "result.json").write_text("{}", encoding="utf-8")
            text = report.build_report(Path(td), first=None)
            self.assertIn("## Context metrics (A1 §3.12, final attempt)", text)
            self.assertIn("tool-result share of item bytes | 66.7%", text)
            self.assertIn("context-overflow model errors | 1", text)

    def _make_side(self, root: Path, tasks: dict) -> Path:
        for tid, model in tasks.items():
            provider, _, model_id = (model or "").partition("/")
            lines = []
            if model:
                lines.append(json.dumps({"type": "session_created", "payload": {
                    "model_ref": {"provider_id": provider, "model_id": model_id}}}))
            lines.append(_call_line(input_tokens=100, cache_read_tokens=50,
                                    started=0, ended=1000, first_byte_ms=100,
                                    provider_id=provider or None,
                                    model_id=model_id or None))
            self._write(root / tid / "agent-out" / "session.jsonl", lines)
        return root

    def test_ab_refuses_mismatched_runs(self):
        import io
        from contextlib import redirect_stderr

        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            model = "meta/muse-ember-1.1"
            off = self._make_side(base / "off", {"task-a": model, "task-b": model})

            # Different task sets.
            on_short = self._make_side(base / "on-short", {"task-a": model})
            with self.assertRaises(ab_context.MismatchError):
                ab_context.compare(off, on_short)
            with redirect_stderr(io.StringIO()):
                self.assertEqual(ab_context.main(["--off", str(off), "--on", str(on_short)]), 2)

            # Same tasks, different model.
            on_other = self._make_side(base / "on-other", {"task-a": "other/model-9",
                                                           "task-b": "other/model-9"})
            with self.assertRaises(ab_context.MismatchError):
                ab_context.compare(off, on_other)
            with redirect_stderr(io.StringIO()) as err:
                self.assertEqual(ab_context.main(["--off", str(off), "--on", str(on_other)]), 2)
            self.assertIn("refusing to compare", err.getvalue())

            # No model anywhere: also refused.
            on_blank = self._make_side(base / "on-blank", {"task-a": None, "task-b": None})
            with self.assertRaises(ab_context.MismatchError):
                ab_context.compare(off, on_blank)

    def test_ab_prints_delta_table_for_matched_runs(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            model = "meta/muse-ember-1.1"
            off = self._make_side(base / "off", {"task-a": model})
            on = self._make_side(base / "on", {"task-a": model})
            text = ab_context.compare(off, on)
            self.assertIn("model: `meta/muse-ember-1.1`", text)
            self.assertIn("avg input tokens/call", text)
            self.assertIn("prompt-cache share", text)
            self.assertIn("TTFB share of model time", text)
            self.assertIn("tool-result share of item bytes", text)


class CandidateVariantTest(unittest.TestCase):
    """P5.4: prompt variants cycle by index and append; baseline appends nothing."""

    def test_variants_cycle_and_append(self):
        with tempfile.TemporaryDirectory() as td:
            base = deepswe.agent_prompt(fake_task(Path(td)))
        with mock.patch.dict(os.environ, {}, clear=True):
            name0, text0 = deepswe.candidate_variant(0)
            name1, text1 = deepswe.candidate_variant(1)
            name2, text2 = deepswe.candidate_variant(2)
            self.assertEqual((name0, text0), ("baseline", ""))
            self.assertEqual(name1, "localise-first")
            self.assertIn("location table", text1)
            self.assertEqual(name2, "adversarial")
            self.assertIn("hostile case", text2)
            # Cycle: index 3 wraps to baseline, whose prompt is the base prompt.
            self.assertEqual(deepswe.candidate_variant(3), (name0, text0))
            self.assertEqual(base + text0, base)
            self.assertIn(text1, base + "\n\n" + text1)
            self.assertEqual([deepswe.candidate_temperature(i) for i in range(4)],
                             [0.0, 0.7, 1.0, 0.0])
        # Env overrides: temperatures outside 0..=2 are dropped, names cycle.
        with mock.patch.dict(os.environ,
                             {"DEEPSWE_CANDIDATE_TEMPERATURES": "0.2,9,1.5",
                              "DEEPSWE_CANDIDATE_VARIANTS": "baseline,adversarial"}):
            self.assertEqual([deepswe.candidate_temperature(i) for i in range(3)],
                             [0.2, 1.5, 0.2])
            self.assertEqual(deepswe.candidate_variant(1)[0], "adversarial")
            self.assertEqual(deepswe.candidate_variant(2)[0], "baseline")


class BudgetSplitTest(unittest.TestCase):
    """P5.4: A5 vectors — 90 min K=2: 4500 s parallel / 2250 s sequential."""

    def test_parallel_and_sequential_splits(self):
        self.assertEqual(deepswe.budget_split(90, 2, True), 4500)
        self.assertEqual(deepswe.budget_split(90, 2, False), 2250)
        self.assertEqual(deepswe.budget_split(120, 2, True), 6300)
        self.assertEqual(deepswe.budget_split(120, 2, False), 3150)
        self.assertEqual(deepswe.budget_split(120, 3, True), 6300)
        self.assertEqual(deepswe.budget_split(120, 3, False), 2100)
        # K=1 reserves nothing for selection.
        self.assertEqual(deepswe.budget_split(120, 1, False), 7200)
        with self.assertRaises(ValueError):
            deepswe.budget_split(10, 2, False)  # reserve eats the whole budget

    def test_plan_resolution_and_env(self):
        with mock.patch.dict(os.environ, {}, clear=True):
            plan = deepswe.resolve_candidate_plan(None, 90)
            self.assertEqual((plan["k"], plan["parallel"], plan["per_candidate_secs"]),
                             (2, False, 2250))
            self.assertEqual(plan["reserve_secs"], deepswe.SELECT_RESERVE_SECS)
        with mock.patch.dict(os.environ,
                             {"DEEP_CANDIDATES": "3", "DEEP_CANDIDATES_PARALLEL": "1",
                              "DEEPSWE_SELECT_TIMEOUT_SECS": "300"}):
            plan = deepswe.resolve_candidate_plan(None, 120)
            self.assertEqual((plan["k"], plan["parallel"], plan["per_candidate_secs"]),
                             (3, True, 6900))
        with self.assertRaises(ValueError):
            deepswe.resolve_candidate_plan(3, 90)  # K=3 needs >= 120 min
        with self.assertRaises(ValueError):
            deepswe.resolve_candidate_plan(4, 120)  # max 3


class CandidateEnvTest(unittest.TestCase):
    """P5.4: per-candidate dirs/settings are distinct; deadline+temperature ride along."""

    def test_distinct_dirs_and_model_settings(self):
        run = Path("runs") / "some-task"
        dirs = [deepswe._candidate_dirs(run, i) for i in range(2)]
        with mock.patch.dict(os.environ, {}, clear=True):
            envs = [deepswe._candidate_env(
                "some-task", d, 1800, 2250, 1800, None, Path("setup.sh"),
                deepswe.candidate_temperature(i), 6) for i, d in enumerate(dirs)]
        for key in ("DEEP_WS", "DEEP_OUT", "DEEP_VM_DATA_ROOT"):
            self.assertNotEqual(envs[0][key], envs[1][key], key)
            self.assertTrue(envs[0][key].startswith(str(run / "candidate-0")), key)
        self.assertEqual(envs[0]["DEEP_MODEL"], deepswe.MODEL)
        self.assertEqual(envs[1]["DEEP_MODEL"], deepswe.MODEL)
        for env in envs:
            self.assertEqual(env["DEEP_TIMEOUT_SECS"], "2250")
            self.assertIn("WINDAGENT_TURN_DEADLINE_SECS=2250", env["DEEP_HOST_ENV"])
        self.assertTrue(envs[0]["DEEP_HOST_ENV"].endswith("WINDAGENT_TEMPERATURE=0"))
        self.assertTrue(envs[1]["DEEP_HOST_ENV"].endswith("WINDAGENT_TEMPERATURE=0.7"))
        self.assertNotEqual(envs[0]["DEEP_PROMPT_FILE"], envs[1]["DEEP_PROMPT_FILE"])


class DiskGuardTest(unittest.TestCase):
    """P5.4: no headroom (K x scratch + 20 GiB) refuses before any harness run."""

    def test_refuses_when_no_headroom(self):
        from collections import namedtuple
        usage = namedtuple("usage", ["total", "used", "free"])(10 ** 12, 0, 0)
        with tempfile.TemporaryDirectory() as td:
            run = Path(td)
            with mock.patch.object(deepswe.shutil, "disk_usage", return_value=usage):
                with self.assertRaises(RuntimeError) as cm:
                    deepswe._ensure_disk_headroom(run, 2, 6)
                self.assertIn("disk guard", str(cm.exception))

                task = fake_task(Path(td))
                harness = mock.Mock(return_value={})
                with mock.patch.object(deepswe, "RUNS", Path(td) / "runs"), \
                        mock.patch.object(deepswe, "HOME", Path(td)), \
                        mock.patch.object(deepswe, "load_task", return_value=task), \
                        mock.patch.object(deepswe, "ensure_template", return_value=Path(td) / "tpl"), \
                        mock.patch.object(deepswe, "prepare_snapshot",
                                          side_effect=lambda t, target: target), \
                        mock.patch.object(deepswe, "run_harness", harness), \
                        mock.patch.dict(os.environ, {}, clear=True):
                    with self.assertRaises(RuntimeError):
                        deepswe._run_task("some-task", 7200, 1800, 1800, False, False,
                                          candidates=2, budget_min=90)
                harness.assert_not_called()


class RunTaskCandidatesTest(unittest.TestCase):
    """P5.4: two candidates run with distinct everything, then the P5.5
    selection env is handed to eval; K=1 reproduces the legacy single run."""

    def _run(self, td: Path, candidates: int, budget_min: int, agent_timeout=7200,
             extra_env: dict | None = None, analyze: bool = False,
             selection_choice: int | None = None):
        from collections import namedtuple
        task = fake_task(td)
        tests = task["dir"] / "tests"
        tests.mkdir()
        (tests / "test.sh").write_text("true\n", encoding="utf-8")
        envs = []

        def fake_harness(env, log_path):
            envs.append(dict(env))
            out = Path(env["DEEP_OUT"])
            out.mkdir(parents=True, exist_ok=True)
            if "DEEP_EVAL_FILE" in env:
                artifact = Path(env["DEEP_WS"]) / ".bench-artifacts" / "model.patch"
                if "DEEP_SELECT_DIRS" in env and selection_choice is not None:
                    # Simulate the P5.5 selector: overwrite the artifact
                    # patch with the chosen candidate and drop selection.json.
                    artifact.write_text(f"patch-{selection_choice}\n", encoding="utf-8")
                    (out / "selection.json").write_text(json.dumps({
                        "chosen": selection_choice, "fallback": False, "reason": None,
                        "tie": False, "budget": {"commands_run": 3, "capped": False},
                        "candidates": []}), encoding="utf-8")
                graded = artifact.read_text(encoding="utf-8") if artifact.exists() else ""
                reward = {"reward": 1 if graded.startswith("patch-1") else 0,
                          "f2p_passed": 1, "f2p_total": 1,
                          "p2p_passed": 0, "p2p_total": 0}
                (out / "eval.out").write_text(
                    "__REWARD_JSON_BEGIN__\n" + json.dumps(reward) +
                    "\n__REWARD_JSON_END__\n", encoding="utf-8")
                return {"phases": {"eval": {"elapsed_secs": 10.0}}}
            (out / "session.jsonl").write_text(session_line(10) + "\n", encoding="utf-8")
            (out / "subagent-child.jsonl").write_text(session_line(5) + "\n", encoding="utf-8")
            return {"turn": {"state": "completed"}, "agent_elapsed_secs": 3.0,
                    "phases": {"guest_patch": {"exit": 1}}}

        def fake_prepare(_task, target):
            target.mkdir(parents=True, exist_ok=True)
            (target / "f.txt").write_text("x\n", encoding="utf-8")
            return target

        free = namedtuple("usage", ["total", "used", "free"])(10 ** 15, 0, 10 ** 15)
        runs = td / "runs"
        with mock.patch.object(deepswe, "RUNS", runs), \
                mock.patch.object(deepswe, "RESULTS", runs / "results.jsonl"), \
                mock.patch.object(deepswe, "HOME", td), \
                mock.patch.object(deepswe, "load_task", return_value=task), \
                mock.patch.object(deepswe, "ensure_template",
                                  return_value=td / "tpl"), \
                mock.patch.object(deepswe, "prepare_snapshot",
                                  side_effect=fake_prepare), \
                mock.patch.object(deepswe, "run_harness",
                                  side_effect=fake_harness), \
                mock.patch.object(deepswe, "_host_patch",
                                  side_effect=lambda ws: "patch-1\n" if "candidate-1" in str(ws) else "patch-0\n"), \
                mock.patch.object(deepswe.shutil, "disk_usage", return_value=free), \
                mock.patch.dict(os.environ, extra_env or {}, clear=True):
            rec = deepswe._run_task("some-task", agent_timeout, 1800, 1800, False, False,
                                    candidates=candidates, budget_min=budget_min,
                                    analyze_selection=analyze)
        run_dir = runs / "some-task"
        agent_envs = [e for e in envs if "DEEP_EVAL_FILE" not in e]
        snapshot = {
            "base_prompt": deepswe.agent_prompt(task),
            "prompts": [Path(e["DEEP_PROMPT_FILE"]).read_text(encoding="utf-8")
                        for e in agent_envs],
            "model_patch": (run_dir / "model.patch").read_text(encoding="utf-8"),
            "patch_files_exist": [Path(c["patch_path"]).exists()
                                  for c in rec.get("candidates", [])],
        }
        return rec, envs, run_dir, task, snapshot

    def test_two_candidates_then_selection_env(self):
        with tempfile.TemporaryDirectory() as td:
            rec, envs, run_dir, task, snap = self._run(Path(td), candidates=2, budget_min=90)
            bundle_patch_exists = (run_dir / "select" / "c0" / "model.patch").exists()
            bundle_registry_exists = (run_dir / "select" / "c1" / "registry.json").exists()
        agent_envs = [e for e in envs if "DEEP_EVAL_FILE" not in e]
        eval_envs = [e for e in envs if "DEEP_EVAL_FILE" in e]
        self.assertEqual(len(agent_envs), 2)
        self.assertEqual(len(eval_envs), 1)
        for key in ("DEEP_WS", "DEEP_OUT", "DEEP_VM_DATA_ROOT", "DEEP_PROMPT_FILE"):
            self.assertEqual(len({e[key] for e in agent_envs}), 2, key)
        for env in agent_envs:  # sequential 90 min: (5400 - 900) / 2
            self.assertEqual(env["DEEP_TIMEOUT_SECS"], "2250")
            self.assertIn("WINDAGENT_TURN_DEADLINE_SECS=2250", env["DEEP_HOST_ENV"])
        self.assertTrue(agent_envs[0]["DEEP_HOST_ENV"].endswith("WINDAGENT_TEMPERATURE=0"))
        self.assertTrue(agent_envs[1]["DEEP_HOST_ENV"].endswith("WINDAGENT_TEMPERATURE=0.7"))
        self.assertEqual(snap["prompts"][0], snap["base_prompt"])
        self.assertIn("location table", snap["prompts"][1])

        # Every candidate patch is collected; candidate 0 fronts the legacy
        # fields (and the graded patch) until P5.5 selection lands.
        self.assertEqual([c["variant"] for c in rec["candidates"]],
                         ["baseline", "localise-first"])
        self.assertEqual([c["temperature"] for c in rec["candidates"]], [0.0, 0.7])
        self.assertEqual([c["patch_bytes"] for c in rec["candidates"]], [8, 8])
        self.assertEqual(snap["patch_files_exist"], [True, True])
        self.assertEqual(rec["selection"]["candidate_patches"],
                         [c["patch_path"] for c in rec["candidates"]])
        self.assertEqual(rec["budget"]["per_candidate_secs"], 2250)
        self.assertEqual(snap["model_patch"], "patch-0\n")
        # usage_all_attempts sums parent + review-child logs of both candidates.
        self.assertEqual(rec["usage_all_attempts"]["input"], 2 * (10 + 5))

        # P5.5: eval harness receives the staged select bundles + the
        # reserve; the fake harness writes no selection.json, so the
        # record falls back to candidate 0 with the reason recorded.
        sel_dirs = eval_envs[0]["DEEP_SELECT_DIRS"].split(os.pathsep)
        self.assertEqual(sel_dirs, [str(run_dir / "select" / "c0"), str(run_dir / "select" / "c1")])
        self.assertEqual(eval_envs[0]["DEEP_SELECT_TIMEOUT_SECS"], "900")
        self.assertTrue(bundle_patch_exists)
        self.assertTrue(bundle_registry_exists)
        self.assertEqual(rec["selection"]["status"], "fallback")
        self.assertEqual(rec["selection"]["reason"], "no-selection-json")
        self.assertNotIn("analysis", rec["selection"])

    def test_analyze_selection_grades_other_candidates(self):
        # --analyze-selection: the selector picks candidate 1 (its patch
        # is what the main eval grades); candidate 0 is then graded with
        # the hidden verifier in a selector-free rerun and both rewards
        # land under selection.analysis only.
        with tempfile.TemporaryDirectory() as td:
            rec, envs, run_dir, _task, snap = self._run(
                Path(td), candidates=2, budget_min=90, analyze=True, selection_choice=1)
            sel_json = json.loads(
                (run_dir / "eval-out" / "selection.json").read_text(encoding="utf-8"))
        self.assertEqual(rec["selection"]["chosen"], 1)
        self.assertFalse(rec["selection"]["fallback"])
        self.assertEqual(rec["selection"]["analysis"],
                         {"hidden_reward": {"0": 0, "1": 1}, "oracle_best": 1})
        self.assertTrue(rec["resolved"])
        self.assertEqual(snap["model_patch"], "patch-1\n")
        eval_envs = [e for e in envs if "DEEP_EVAL_FILE" in e]
        self.assertEqual(len(eval_envs), 2)  # main eval + analysis rerun
        self.assertIn("DEEP_SELECT_DIRS", eval_envs[0])
        self.assertNotIn("DEEP_SELECT_DIRS", eval_envs[1])
        self.assertEqual(sel_json["analysis"]["oracle_best"], 1)

    def test_parallel_candidates_get_full_window(self):
        with tempfile.TemporaryDirectory() as td:
            rec, envs, _run_dir, _task, _snap = self._run(
                Path(td), candidates=2, budget_min=90,
                extra_env={"DEEP_CANDIDATES_PARALLEL": "1"})
        agent_envs = [e for e in envs if "DEEP_EVAL_FILE" not in e]
        self.assertEqual(len(agent_envs), 2)
        for env in agent_envs:  # parallel: each gets budget*60 - reserve = 4500 s
            self.assertEqual(env["DEEP_TIMEOUT_SECS"], "4500")
            self.assertIn("WINDAGENT_TURN_DEADLINE_SECS=4500", env["DEEP_HOST_ENV"])
        self.assertTrue(rec["budget"]["parallel"])
        self.assertEqual(rec["budget"]["per_candidate_secs"], 4500)

    def test_k1_reproduces_legacy_single_run(self):
        with tempfile.TemporaryDirectory() as td:
            rec, envs, run_dir, _task, _snap = self._run(Path(td), candidates=1, budget_min=120)
        agent_envs = [e for e in envs if "DEEP_EVAL_FILE" not in e]
        eval_envs = [e for e in envs if "DEEP_EVAL_FILE" in e]
        self.assertEqual(len(agent_envs), 1)
        env = agent_envs[0]
        self.assertEqual(env["DEEP_OUT"], str(run_dir / "agent-out"))
        self.assertEqual(env["DEEP_WS"], str(run_dir / "agent-ws"))
        self.assertEqual(env["DEEP_VM_DATA_ROOT"], str(run_dir / "vm-agent"))
        self.assertEqual(env["DEEP_TIMEOUT_SECS"], "7200")  # --agent-timeout, no reserve
        self.assertNotIn("WINDAGENT_TEMPERATURE", env["DEEP_HOST_ENV"])
        self.assertNotIn("DEEP_SELECT_DIRS", eval_envs[0])
        for key in ("candidates", "selection", "budget"):
            self.assertNotIn(key, rec)


class SelectBundleTest(unittest.TestCase):
    """P5.5: select bundle staging — patch + registry extracted from the
    session log (latest successful todo_write) + reconstructed probe
    files; unstageable probes (shell heredoc, oversize) are marked,
    never guessed."""

    @staticmethod
    def _call(cid, tool, args):
        return {"kind": "assistant_message", "tool_calls": [
            {"tool_call_id": cid, "tool": tool, "arguments": json.dumps(args)}]}

    @staticmethod
    def _result(cid, tool, text, is_error=False):
        return {"kind": "tool_result", "tool_call_id": cid, "tool": tool,
                "text": text, "is_error": is_error}

    @staticmethod
    def _write_items(path: Path, items):
        lines = [json.dumps({"type": "item_completed", "seq": i + 1,
                             "payload": {"kind": it["kind"], "item": it}})
                 for i, it in enumerate(items)]
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("\n".join(lines) + "\n", encoding="utf-8")
        return path

    def _candidate(self, run_dir: Path, index: int, patch: str, items) -> dict:
        base = run_dir / f"candidate-{index}"
        out = base / "agent-out"
        self._write_items(out / "session.jsonl", items)
        patch_path = base / "model.patch"
        patch_path.parent.mkdir(parents=True, exist_ok=True)
        patch_path.write_text(patch, encoding="utf-8")
        return {"index": index, "variant": "baseline" if index == 0 else "localise-first",
                "temperature": 0.0 if index == 0 else 0.7,
                "dir": str(base), "out": str(out), "patch_path": str(patch_path)}

    def test_bundle_has_patch_registry_and_probe_files(self):
        patch0 = ("diff --git a/src/a.py b/src/a.py\n--- a/src/a.py\n+++ b/src/a.py\n"
                  "+value = 3\n")
        patch1 = ("diff --git a/src/b.py b/src/b.py\n+++ b/src/b.py\n+other = 1\n"
                  "diff --git a/src/c.py b/src/c.py\n+++ b/src/c.py\n+third = 2\n")
        items0 = [
            # Rejected todo_write must not become the registry.
            self._call("todo0", "todo_write", {"items": [
                {"id": "R9", "status": "completed", "kind": "spec", "probe": "false"}]}),
            self._result("todo0", "todo_write", "todo_write rejected", is_error=True),
            self._call("todo1", "todo_write", {"items": [
                {"id": "R1", "status": "completed", "kind": "spec",
                 "probe": "python3 /tmp/probe_r1.py", "expected": "prints 3"},
                {"id": "R2", "status": "completed", "kind": "regression",
                 "probe": "python3 -m pytest tests/test_a.py -q", "expected": "suite green"},
                {"id": "R3", "status": "completed", "kind": "falsy",
                 "probe": "python3 /tmp/heredoc_only.py", "expected": "x"},
                {"id": "R4", "status": "pending", "kind": "api",
                 "probe": "python3 /var/tmp/helper.py", "expected": "y"},
            ]}),
            self._result("todo1", "todo_write", "Đã cập nhật 4 việc."),
            # Final content wins: v1, then v2, then an exact edit on top.
            self._call("w1", "write_file", {"path": "/tmp/probe_r1.py", "content": "v1\n"}),
            self._result("w1", "write_file", "ok"),
            self._call("w2", "write_file",
                       {"path": "/tmp/probe_r1.py", "content": "value = 3\nprint(value)\n"}),
            self._result("w2", "write_file", "ok"),
            self._call("e1", "edit", {"path": "/tmp/probe_r1.py",
                                      "old_string": "3", "new_string": "3  # final"}),
            self._result("e1", "edit", "ok"),
            # An edit that cannot be applied exactly taints the file.
            self._call("w3", "write_file", {"path": "/tmp/partial.py", "content": "a\nb\n"}),
            self._result("w3", "write_file", "ok"),
            self._call("e2", "edit", {"path": "/tmp/partial.py",
                                      "old_string": "zzz", "new_string": "q"}),
            self._result("e2", "edit", "ok"),
            self._call("w4", "write_file", {"path": "/var/tmp/helper.py", "content": "helper\n"}),
            self._result("w4", "write_file", "ok"),
            # Created by shell heredoc: not reconstructable, never guessed.
            self._call("sh1", "run_command",
                       {"command": "cat > /tmp/heredoc_only.py <<'EOF'\nprint(1)\nEOF\n"}),
            self._result("sh1", "run_command", "exit code: 0\n"),
            self._call("rev1", "request_review", {}),
            self._result("rev1", "request_review",
                         "REVIEW rev=2 verdict=ready findings=1 dropped=0 "
                         "pre_existing=0 timeout=false raw=.windagent/review/rev-2.md\n"
                         "F1 severity=Critical path=src/a.py line=3 confidence=9 "
                         "spec=\"must print 3\" claim=\"prints 4\"\n"),
        ]
        items1 = [
            self._call("todo1", "todo_write", {"items": [
                {"id": "R1", "status": "completed", "kind": "spec",
                 "probe": "python3 /tmp/probe_r1.py", "expected": "prints 1"}]}),
            self._result("todo1", "todo_write", "ok"),
            self._call("w1", "write_file", {"path": "/tmp/probe_r1.py", "content": "print(1)\n"}),
            self._result("w1", "write_file", "ok"),
        ]
        with tempfile.TemporaryDirectory() as td:
            run_dir = Path(td)
            records = [self._candidate(run_dir, 0, patch0, items0),
                       self._candidate(run_dir, 1, patch1, items1)]
            dirs = deepswe.stage_select_bundle(run_dir, records)
            self.assertEqual(dirs, [run_dir / "select" / "c0", run_dir / "select" / "c1"])
            bundle0, bundle1 = dirs
            self.assertEqual((bundle0 / "model.patch").read_text(encoding="utf-8"), patch0)
            meta0 = json.loads((bundle0 / "registry.json").read_text(encoding="utf-8"))
            self.assertEqual(meta0["candidate"], 0)
            self.assertEqual(meta0["variant"], "baseline")
            self.assertEqual([r["id"] for r in meta0["rows"]], ["R1", "R2", "R3", "R4"])
            self.assertEqual(meta0["rows"][0]["kind"], "spec")
            self.assertEqual(meta0["rows"][0]["expected"], "prints 3")
            self.assertEqual(meta0["rows"][0]["status"], "completed")
            self.assertFalse(meta0["rows"][0]["unstageable"])
            self.assertFalse(meta0["rows"][1]["unstageable"])
            self.assertEqual(meta0["rows"][2]["status"], "completed")
            self.assertTrue(meta0["rows"][2]["unstageable"])
            self.assertTrue(meta0["rows"][2]["unstageable_reason"]
                            .startswith("missing-probe-file:/tmp/heredoc_only.py"))
            self.assertFalse(meta0["rows"][3]["unstageable"])
            self.assertEqual((bundle0 / "tmp" / "probe_r1.py").read_text(encoding="utf-8"),
                             "value = 3  # final\nprint(value)\n")
            self.assertEqual((bundle0 / "var" / "tmp" / "helper.py").read_text(encoding="utf-8"),
                             "helper\n")
            self.assertFalse((bundle0 / "tmp" / "heredoc_only.py").exists())
            self.assertFalse((bundle0 / "tmp" / "partial.py").exists())
            self.assertEqual(meta0["review"],
                             {"rev": 2, "verdict": "ready", "findings": 1, "open_critical": 1})
            self.assertEqual(meta0["diffstat"]["files"], 1)
            self.assertEqual(meta0["diffstat"]["added"], 1)
            meta1 = json.loads((bundle1 / "registry.json").read_text(encoding="utf-8"))
            self.assertEqual(meta1["diffstat"]["files"], 2)
            self.assertIsNone(meta1["review"])
            self.assertEqual((bundle1 / "tmp" / "probe_r1.py").read_text(encoding="utf-8"),
                             "print(1)\n")

            # Selection env points at the bundles; analysis env only on flag.
            env = deepswe.selection_env(run_dir, records, dirs)
            self.assertEqual(env["DEEP_SELECT_DIRS"].split(os.pathsep),
                             [str(bundle0), str(bundle1)])
            self.assertEqual(env["DEEP_SELECT_TIMEOUT_SECS"], "900")
            self.assertNotIn("DEEP_ANALYZE_SELECTION", env)
            with mock.patch.dict(os.environ, {}, clear=True):
                env = deepswe.selection_env(run_dir, records, dirs, analyze_selection=True)
            self.assertEqual(env["DEEP_ANALYZE_SELECTION"], "1")

    def test_bundle_caps_make_oversize_probe_unstageable(self):
        huge = "x" * (deepswe.SELECT_BUNDLE_MAX_FILE_BYTES + 1)
        items = [
            self._call("todo1", "todo_write", {"items": [
                {"id": "R1", "status": "completed", "kind": "spec",
                 "probe": "python3 /tmp/huge.py", "expected": "ok"},
                {"id": "R2", "status": "completed", "kind": "spec",
                 "probe": "python3 /tmp/small.py | tail -1", "expected": "ok"},
            ]}),
            self._result("todo1", "todo_write", "ok"),
            self._call("w1", "write_file", {"path": "/tmp/huge.py", "content": huge}),
            self._result("w1", "write_file", "ok"),
            self._call("w2", "write_file", {"path": "/tmp/small.py", "content": "print(1)\n"}),
            self._result("w2", "write_file", "ok"),
        ]
        with tempfile.TemporaryDirectory() as td:
            run_dir = Path(td)
            records = [self._candidate(run_dir, 0, "diff --git a/x b/x\n+x\n", items)]
            bundle = deepswe.stage_select_bundle(run_dir, records)[0]
            meta = json.loads((bundle / "registry.json").read_text(encoding="utf-8"))
            self.assertFalse((bundle / "tmp" / "huge.py").exists())
            self.assertTrue((bundle / "tmp" / "small.py").exists())
            self.assertTrue(meta["rows"][0]["unstageable"])
            self.assertFalse(meta["rows"][1]["unstageable"])
            # Masked pipeline is flagged for the selector (never run green).
            self.assertTrue(meta["rows"][1]["masked"])

    def test_read_selection_fallbacks(self):
        with tempfile.TemporaryDirectory() as td:
            run_dir = Path(td)
            records = [{"dir": str(run_dir / "candidate-0"), "patch_path": "p0"},
                       {"dir": str(run_dir / "candidate-1"), "patch_path": "p1"}]
            eval_out = run_dir / "eval-out"
            eval_out.mkdir()
            missing = deepswe.read_selection(eval_out, records)
            self.assertEqual((missing["chosen"], missing["fallback"], missing["reason"]),
                             (0, True, "no-selection-json"))
            (eval_out / "selection.json").write_text("{broken", encoding="utf-8")
            bad = deepswe.read_selection(eval_out, records)
            self.assertEqual(bad["reason"], "bad-selection-json")
            (eval_out / "selection.json").write_text(json.dumps(
                {"chosen": 1, "fallback": False, "reason": None, "tie": False,
                 "budget": {"commands_run": 5}, "candidates": [{"index": 0}, {"index": 1}]}),
                encoding="utf-8")
            done = deepswe.read_selection(eval_out, records)
            self.assertEqual((done["chosen"], done["fallback"], done["status"]), (1, False, "done"))
            self.assertEqual(done["candidates"], [{"index": 0}, {"index": 1}])
            self.assertEqual(done["candidate_patches"], ["p0", "p1"])
            # Out-of-range chosen falls back to candidate 0.
            (eval_out / "selection.json").write_text(json.dumps(
                {"chosen": 9, "fallback": False, "candidates": []}), encoding="utf-8")
            oob = deepswe.read_selection(eval_out, records)
            self.assertEqual((oob["chosen"], oob["fallback"]), (0, True))


class RmtreeTest(unittest.TestCase):
    def test_rmtree_failure_is_non_fatal(self):
        with tempfile.TemporaryDirectory() as td:
            victim = Path(td) / "vm-agent"
            victim.mkdir()
            with mock.patch.object(deepswe.shutil, "rmtree", side_effect=OSError("boom")):
                deepswe.rmtree(victim)  # must log + continue, not raise
            self.assertTrue(victim.exists())


class SetupSnapshotCleanupTests(unittest.TestCase):
    def _snap(self, run_dir):
        snap = run_dir / "setup-snapshot"
        (snap / "work" / "deep").mkdir(parents=True)
        (snap / "meta.json").write_text("{}", encoding="utf-8")
        (snap / "scratch.ext4").write_bytes(b"x" * 1000)
        (snap / "work" / "deep" / "f.txt").write_text("abc", encoding="utf-8")
        return snap

    def test_removed_after_valid_eval(self):
        with tempfile.TemporaryDirectory() as td:
            run_dir = Path(td)
            snap = self._snap(run_dir)
            rec = {"eval_status": "valid", "setup_snapshot": {"dir": str(snap), "prepared": True}}
            with mock.patch.dict(os.environ, {}, clear=True):
                deepswe._cleanup_setup_snapshot(run_dir, rec, keep_vm=False)
            self.assertFalse(snap.exists())
        self.assertTrue(rec["setup_snapshot"]["removed"])
        self.assertTrue(rec["setup_snapshot"]["prepared"])
        self.assertEqual(rec["setup_snapshot"]["freed_bytes"], 1000 + 2 + 3)

    def test_kept_when_eval_not_valid(self):
        for status in ("invalid", "skipped", None):
            with tempfile.TemporaryDirectory() as td:
                run_dir = Path(td)
                snap = self._snap(run_dir)
                rec = {} if status is None else {"eval_status": status}
                with mock.patch.dict(os.environ, {}, clear=True):
                    deepswe._cleanup_setup_snapshot(run_dir, rec, keep_vm=False)
                self.assertTrue((snap / "meta.json").exists(), status)
                self.assertNotIn("setup_snapshot", rec)

    def test_kept_with_keep_vm_or_env(self):
        for keep_vm, env in ((True, {}), (False, {"DEEP_KEEP_SETUP_SNAPSHOT": "1"})):
            with tempfile.TemporaryDirectory() as td:
                run_dir = Path(td)
                snap = self._snap(run_dir)
                rec = {"eval_status": "valid"}
                with mock.patch.dict(os.environ, env, clear=True):
                    deepswe._cleanup_setup_snapshot(run_dir, rec, keep_vm=keep_vm)
                self.assertTrue((snap / "meta.json").exists())
                self.assertFalse(rec["setup_snapshot"]["removed"])

    def test_no_snapshot_is_a_no_op(self):
        with tempfile.TemporaryDirectory() as td:
            rec = {"eval_status": "valid"}
            deepswe._cleanup_setup_snapshot(Path(td), rec, keep_vm=False)
        self.assertNotIn("setup_snapshot", rec)


if __name__ == "__main__":
    unittest.main()


class ClaimTaskTest(unittest.TestCase):
    def test_claim_is_exclusive_and_released(self):
        import tempfile
        with tempfile.TemporaryDirectory() as d:
            run_dir = Path(d) / "task"
            self.assertTrue(deepswe.claim_task(run_dir))
            self.assertTrue(deepswe.claim_task(run_dir))  # same process: still ours
            deepswe.release_task(run_dir)
            self.assertFalse((run_dir / ".claim").exists())

    def test_live_foreign_claim_blocks_and_dead_claim_is_taken(self):
        import tempfile
        with tempfile.TemporaryDirectory() as d:
            run_dir = Path(d) / "task"
            run_dir.mkdir()
            proc = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"])
            try:
                (run_dir / ".claim").write_text(str(proc.pid), encoding="utf-8")
                self.assertTrue(deepswe._pid_alive(proc.pid))
                self.assertFalse(deepswe.claim_task(run_dir))
            finally:
                proc.kill()
                proc.wait()
            self.assertFalse(deepswe._pid_alive(proc.pid))
            self.assertTrue(deepswe.claim_task(run_dir))
            self.assertEqual((run_dir / ".claim").read_text(encoding="utf-8"), str(os.getpid()))
