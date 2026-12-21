"""PH23 acceptance drivers (E23, E14, E15, E18) over runtime-host JSON-RPC.

Examples:
  python -I tools/e23/driver.py prepare --out D:\\data\\...\\repo-e23 --run-tests
  python -I tools/e23/driver.py e14 --host-bin target/debug/windagent-runtime-host.exe
  python -I tools/e23/driver.py e15 --host-bin ...
  python -I tools/e23/driver.py e18 --host-bin ...
  python -I tools/e23/driver.py mock-profile --profile-root <dir> --mock-url http://127.0.0.1:17871/v1
  python -I tools/e23/driver.py e23 --host-bin ... --profile-root <owner profile> --repo <repo-e23> \
      --coordinator-model openrouter/recursive/flint-v1.1:free \
      --internal-model openrouter/recursive/flint-v1.1:free \
      --external-agent acp:opencode --external-model opencode/flint-v1.1-free

E14/E15/E18 start their own loopback mock provider and headless host; they
never open a window, never call a real model and never touch the network
outside loopback. E23 drives a real free-model run prepared by the owner
(OpenCode login/model required) and records any operator fallback action.
"""
from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import time
import traceback
import uuid
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))
import e23lib  # noqa: E402
import mock_provider  # noqa: E402
import prepare_repo  # noqa: E402
from redact import assert_no_obvious_secret, redact_text, redact_value  # noqa: E402


# ---------------------------------------------------------------------------
# Shared helpers
# ---------------------------------------------------------------------------


def prepare_out_dir(path: Path, force: bool = False) -> Path:
    if path.exists() and any(path.iterdir()) and not force:
        raise FileExistsError(f"evidence dir {path} is not empty; pass --force or choose another --out")
    path.mkdir(parents=True, exist_ok=True)
    return path


def dump_provider_evidence(provider: mock_provider.ScenarioMockProvider, out: Path) -> None:
    requests = provider.snapshot_requests()
    with (out / "provider-requests.jsonl").open("w", encoding="utf-8") as handle:
        for request in requests:
            line = {"request": request}
            text = json.dumps(redact_value(line), ensure_ascii=False)
            assert_no_obvious_secret(text)
            handle.write(text + "\n")
    with (out / "provider-decisions.json").open("w", encoding="utf-8") as handle:
        json.dump(
            redact_value(
                [
                    {"kind": kind, "value": value}
                    for kind, value in provider.decisions
                ]
            ),
            handle,
            ensure_ascii=False,
            indent=2,
        )


def dump_run_evidence(host: e23lib.HostRpc, run_id: str, out: Path, prefix: str = "") -> dict[str, Any]:
    detail = host.call("orch/run.get", {"run_id": run_id})
    messages = host.call("orch/message.list", {"run_id": run_id})
    e23lib.write_json(out / f"{prefix}run.json", detail)
    e23lib.write_json(out / f"{prefix}messages.json", messages)
    return {"run": detail, "messages": messages.get("messages", [])}


def snapshot_signature(detail: dict[str, Any]) -> tuple[Any, ...]:
    tasks = detail.get("tasks") or []
    dispatches = detail.get("dispatches") or []
    gates = detail.get("gates") or []
    return (
        tuple(sorted((t.get("id"), t.get("state")) for t in tasks)),
        tuple(sorted((d.get("id"), d.get("state")) for d in dispatches)),
        tuple(sorted((g.get("id"), g.get("state")) for g in gates)),
    )


def collect_transitions(
    host: e23lib.HostRpc,
    run_id: str,
    stop: Any,
    timeout: float,
    out: Path,
) -> dict[str, Any]:
    snapshots: list[dict[str, Any]] = []
    last_sig: tuple[Any, ...] | None = None
    deadline = time.time() + timeout
    final_detail: dict[str, Any] | None = None
    while final_detail is None:
        detail = host.call("orch/run.get", {"run_id": run_id})
        sig = snapshot_signature(detail)
        if sig != last_sig:
            last_sig = sig
            snapshots.append({"ts": round(time.time(), 3), "detail": detail})
        if stop(detail):
            final_detail = detail
            break
        if time.time() >= deadline:
            raise TimeoutError(f"scenario did not reach the expected state within {timeout}s")
        time.sleep(0.15)
    e23lib.write_json(out / "run-snapshots.json", snapshots)
    return final_detail


# ---------------------------------------------------------------------------
# E14 / E15 / E18 deterministic mock scenarios
# ---------------------------------------------------------------------------


def _start_mock_host(
    scenario: str,
    host_bin: Path,
    out: Path,
    profile_root: Path | None,
    workspace_dir: Path | None,
) -> tuple[mock_provider.ScenarioMockProvider, e23lib.HostRpc, dict[str, str], str, str]:
    provider = mock_provider.ScenarioMockProvider(scenario, port=0).start()
    if profile_root is None:
        profile = out / "profile"
        if profile.exists():
            shutil.rmtree(profile, ignore_errors=True)
    else:
        profile = Path(profile_root)
    model_ref = e23lib.write_mock_profile(profile, provider.base_url)
    workspace = workspace_dir if workspace_dir is not None else out / "workspace"
    workspace.mkdir(parents=True, exist_ok=True)
    host = e23lib.HostRpc(host_bin, profile, out_dir=out)
    try:
        e23lib.initialize(host)
        opened = host.call("workspace/open", {"path": str(workspace.resolve())})
        workspace_id = opened["workspace_id"]
    except Exception:
        host.close()
        provider.close()
        raise
    return provider, host, model_ref, workspace_id, str(workspace.resolve())


def run_e14(args: argparse.Namespace) -> dict[str, Any]:
    host_bin = e23lib.find_host_bin(args.host_bin)
    out = prepare_out_dir(Path(args.out), force=args.force)
    checks: dict[str, Any] = {}
    provider, host, model_ref, workspace_id, workspace = _start_mock_host(
        "e14", host_bin, out, Path(args.profile_root) if args.profile_root else None, Path(args.workspace_dir) if args.workspace_dir else None
    )
    try:
        host.step = "e14:session"
        created = host.call(
            "session/new",
            {
                "workspace_id": workspace_id,
                "model_ref": model_ref,
                "title": "E23 driver E14",
                "mode": "orchestrate",
                "execution": "host",
            },
        )
        session_id = created["session_id"]
        host.step = "e14:prompt"
        _prompt_with_retry(host, session_id, "Bắt đầu kịch bản E14: tạo DAG 3 task và hoàn thành tất cả.")
        host.step = "e14:wait-run"
        runs = e23lib.wait_until(
            lambda: (host.call("orch/run.list", {}) or {}).get("runs") or [],
            timeout=30,
            description="E14 run.list",
        )
        run_id = runs[0]["id"]

        def stop(detail: dict[str, Any]) -> bool:
            tasks = detail.get("tasks") or []
            dispatches = detail.get("dispatches") or []
            return (
                len(tasks) == 3
                and all(task.get("state") == "completed" for task in tasks)
                and len(dispatches) == 3
                and all(dispatch.get("state") == "completed" for dispatch in dispatches)
                and provider.has_decision_text("Đã hoàn thành kịch bản E14")
            )

        host.step = "e14:wait-done"
        detail = collect_transitions(host, run_id, stop, timeout=args.timeout, out=out)
        tasks = detail["tasks"]
        by_title = {task.get("title"): task for task in tasks}
        for title in ("Task A", "Task B", "Task C"):
            assert title in by_title, f"missing task {title}: {sorted(by_title)}"
        task_a = by_title["Task A"]
        for title in ("Task B", "Task C"):
            assert task_a["id"] in (by_title[title].get("deps") or []), f"{title} must depend on Task A"
        checks["tasks_completed"] = len(tasks) == 3 and all(t["state"] == "completed" for t in tasks)
        checks["dispatches_completed"] = len(detail["dispatches"]) == 3 and all(
            d["state"] == "completed" for d in detail["dispatches"]
        )
        checks["dag_deps_verified"] = True
        checks["orchestration_tools_called"] = {
            name: provider.tool_call_count(name)
            for name in ("orch_plan", "orch_status", "orch_start", "orch_done")
        }
        assert checks["orchestration_tools_called"]["orch_plan"] >= 1
        assert checks["orchestration_tools_called"]["orch_start"] >= 3
        assert checks["orchestration_tools_called"]["orch_done"] >= 3
        dump_run_evidence(host, run_id, out, prefix="final-")
        dump_provider_evidence(provider, out)
        return {
            "scenario": "e14",
            "ok": True,
            "run_id": run_id,
            "session_id": session_id,
            "workspace": workspace,
            "host_bin": str(host_bin),
            "checks": checks,
            "evidence_dir": str(out),
        }
    finally:
        host.close()
        provider.close()


def run_e15(args: argparse.Namespace) -> dict[str, Any]:
    host_bin = e23lib.find_host_bin(args.host_bin)
    out = prepare_out_dir(Path(args.out), force=args.force)
    checks: dict[str, Any] = {}
    provider, host, model_ref, workspace_id, workspace = _start_mock_host(
        "e15", host_bin, out, Path(args.profile_root) if args.profile_root else None, Path(args.workspace_dir) if args.workspace_dir else None
    )
    try:
        host.step = "e15:session"
        created = host.call(
            "session/new",
            {
                "workspace_id": workspace_id,
                "model_ref": model_ref,
                "title": "E23 driver E15",
                "mode": "orchestrate",
                "execution": "host",
            },
        )
        session_id = created["session_id"]
        host.step = "e15:prompt"
        _prompt_with_retry(host, session_id, "Bắt đầu kịch bản E15: tạo 1 task và mở gate.")
        host.step = "e15:wait-gate"

        def gate_pending() -> Any:
            runs = (host.call("orch/run.list", {}) or {}).get("runs") or []
            if not runs:
                return None
            detail = host.call("orch/run.get", {"run_id": runs[0]["id"]})
            gates = detail.get("gates") or []
            tasks = detail.get("tasks") or []
            if len(tasks) == 1 and len(gates) == 1 and gates[0].get("state") == "pending" and tasks[0].get("state") == "blocked":
                return detail
            return None

        detail_before = e23lib.wait_until(gate_pending, timeout=30, description="E15 gate pending")
        run_id = detail_before["run"]["id"]
        gate = detail_before["gates"][0]
        gate_id = gate["id"]
        e23lib.write_json(out / "gate-before.json", detail_before)

        host.step = "e15:resolve"
        resolved = host.call(
            "orch/gate.resolve",
            {"gate_id": gate_id, "resolution": "A", "request_id": "e15-resolve-1"},
        )
        assert resolved["gate"]["state"] == "resolved" and resolved["gate"]["resolution"] == "A"
        after = host.call("orch/run.get", {"run_id": run_id})
        e23lib.write_json(out / "gate-after.json", after)
        assert after["tasks"][0]["state"] == "ready", f"task must be ready after gate resolve: {after['tasks']}"

        host.step = "e15:conflict"
        _result2, error2 = host.try_call(
            "orch/gate.resolve",
            {"gate_id": gate_id, "resolution": "B", "request_id": "e15-resolve-2"},
        )
        assert error2 is not None, "second different resolution must be rejected"
        code = e23lib.error_code(error2)
        e23lib.write_json(out / "gate-conflict.json", {"error": error2, "code": code})
        assert code == "answer_conflict", f"expected answer_conflict, got {code}: {error2}"

        host.step = "e15:idempotent"
        same = host.call(
            "orch/gate.resolve",
            {"gate_id": gate_id, "resolution": "A", "request_id": "e15-resolve-3"},
        )
        assert same["gate"]["state"] == "resolved" and same["gate"]["resolution"] == "A"

        host.step = "e15:continue"
        _prompt_with_retry(host, session_id, "Gate đã giải với đáp án A. Tiếp tục.")

        def stop(detail: dict[str, Any]) -> bool:
            tasks = detail.get("tasks") or []
            dispatches = detail.get("dispatches") or []
            return (
                len(tasks) == 1
                and tasks[0].get("state") == "completed"
                and len(dispatches) == 1
                and dispatches[0].get("state") == "completed"
                and provider.has_decision_text("Đã hoàn thành kịch bản E15")
            )

        host.step = "e15:wait-done"
        final = collect_transitions(host, run_id, stop, timeout=args.timeout, out=out)
        checks["gate_resolved"] = True
        checks["second_answer_conflict"] = code == "answer_conflict"
        checks["idempotent_same_answer"] = True
        checks["task_completed_after_resolve"] = final["tasks"][0]["state"] == "completed"
        checks["dispatch_completed"] = final["dispatches"][0]["state"] == "completed"
        checks["gate_open_tool_called"] = provider.tool_call_count("orch_gate") >= 1
        dump_run_evidence(host, run_id, out, prefix="final-")
        dump_provider_evidence(provider, out)
        return {
            "scenario": "e15",
            "ok": True,
            "run_id": run_id,
            "session_id": session_id,
            "gate_id": gate_id,
            "workspace": workspace,
            "host_bin": str(host_bin),
            "checks": checks,
            "evidence_dir": str(out),
        }
    finally:
        host.close()
        provider.close()


def build_review_prompt(notes: list[dict[str, Any]]) -> str | None:
    """Mirrors apps/desktop/src/features/review/reviewPrompt.ts::buildReviewPrompt."""
    open_notes = [note for note in notes if not note.get("resolved")]
    open_notes.sort(
        key=lambda n: (n["path"], int(n["start_line"]), int(n["end_line"]), n["id"])
    )
    if not open_notes:
        return None
    lines = [
        "Hãy xử lý các ghi chú review sau cho ChangeSet này (chỉ gồm ghi chú chưa giải quyết).",
        "Sửa đúng theo từng ghi chú và giữ nguyên các phần còn lại.",
        "",
    ]
    current_path = None
    index = 0
    for note in open_notes:
        if note["path"] != current_path:
            current_path = note["path"]
            lines.append(f"## {note['path']}")
        index += 1
        anchor = note["anchor"]
        outdated = " [outdated: dòng neo không còn khớp]" if anchor.get("outdated") else ""
        lines.append(
            f"{index}. {note['path']}:{note['start_line']}-{note['end_line']} ({note['side']}){outdated}"
        )
        lines.append("   Mã được neo:")
        lines.append("   ```")
        for line in [*anchor.get("context_before", []), anchor["line_text"], *anchor.get("context_after", [])]:
            lines.append(f"   {line}")
        lines.append("   ```")
        lines.append(f"   Ghi chú: {note['body']}")
        lines.append("")
    return "\n".join(lines).rstrip()


def sample_review_notes() -> list[dict[str, Any]]:
    return [
        {
            "id": "n3",
            "path": "src/util.py",
            "start_line": 12,
            "end_line": 12,
            "side": "new",
            "body": "Bỏ biến tạm không dùng.",
            "resolved": False,
            "anchor": {
                "line_text": "    tmp = value.strip()",
                "context_before": ["def clean(value):"],
                "context_after": ["    return tmp"],
                "outdated": False,
            },
        },
        {
            "id": "n2",
            "path": "src/app.py",
            "start_line": 4,
            "end_line": 5,
            "side": "new",
            "body": "Đổi tên hàm cho rõ nghĩa.",
            "resolved": False,
            "anchor": {
                "line_text": "def do(x):",
                "context_before": ["import sys"],
                "context_after": ["    return x + 1"],
                "outdated": False,
            },
        },
        {
            "id": "n1",
            "path": "src/app.py",
            "start_line": 1,
            "end_line": 1,
            "side": "new",
            "body": "Thêm docstring module.",
            "resolved": False,
            "anchor": {
                "line_text": "import os",
                "context_before": [],
                "context_after": ["import sys"],
                "outdated": False,
            },
        },
        {
            "id": "n-resolved",
            "path": "src/app.py",
            "start_line": 9,
            "end_line": 9,
            "side": "new",
            "body": "Ghi chú đã giải quyết không được gửi.",
            "resolved": True,
            "anchor": {
                "line_text": "x = 1",
                "context_before": [],
                "context_after": [],
                "outdated": False,
            },
        },
    ]


def run_e18(args: argparse.Namespace) -> dict[str, Any]:
    host_bin = e23lib.find_host_bin(args.host_bin)
    out = prepare_out_dir(Path(args.out), force=args.force)
    checks: dict[str, Any] = {}
    provider, host, model_ref, workspace_id, workspace = _start_mock_host(
        "e18", host_bin, out, Path(args.profile_root) if args.profile_root else None, Path(args.workspace_dir) if args.workspace_dir else None
    )
    try:
        prompt = build_review_prompt(sample_review_notes())
        assert prompt is not None
        (out / "review-prompt.txt").write_text(prompt + "\n", encoding="utf-8")
        host.step = "e18:session"
        created = host.call(
            "session/new",
            {
                "workspace_id": workspace_id,
                "model_ref": model_ref,
                "title": "E23 driver E18",
                "mode": "normal",
                "execution": "host",
            },
        )
        session_id = created["session_id"]
        host.step = "e18:prompt"
        _prompt_with_retry(host, session_id, prompt)
        e23lib.wait_until(
            lambda: len(provider.requests) >= 1,
            timeout=30,
            description="E18 mock provider request",
        )
        e23lib.wait_until(
            lambda: any(
                s.get("session_id") == session_id and s.get("last_turn_state") == "completed"
                for s in (host.call("session/list", {"workspace_id": workspace_id}) or {}).get("sessions", [])
            ),
            timeout=30,
            description="E18 turn completed",
        )
        requests = provider.snapshot_requests()
        assert len(requests) == 1, f"expected exactly one model request, got {len(requests)}"
        user_messages = [m for m in requests[0].get("messages", []) if m.get("role") == "user"]
        assert len(user_messages) == 1, f"expected one user message, got {len(user_messages)}"
        content = user_messages[0]["content"]
        assert content == prompt, "session prompt differs from buildReviewPrompt"
        for needle in (
            "## src/app.py",
            "## src/util.py",
            "1. src/app.py:1-1 (new)",
            "2. src/app.py:4-5 (new)",
            "3. src/util.py:12-12 (new)",
            "Thêm docstring module.",
            "Đổi tên hàm cho rõ nghĩa.",
            "Bỏ biến tạm không dùng.",
        ):
            assert needle in content, f"missing {needle!r} in sent prompt"
        assert "Ghi chú đã giải quyết không được gửi." not in content
        assert provider.has_decision_text("Đã nhận 3 ghi chú review cùng lúc.")
        checks["model_requests"] = 1
        checks["user_messages"] = 1
        checks["notes_grouped_and_ordered"] = True
        checks["resolved_note_excluded"] = True
        dump_provider_evidence(provider, out)
        return {
            "scenario": "e18",
            "ok": True,
            "session_id": session_id,
            "workspace": workspace,
            "host_bin": str(host_bin),
            "checks": checks,
            "evidence_dir": str(out),
        }
    finally:
        host.close()
        provider.close()


# ---------------------------------------------------------------------------
# E23 real free-model acceptance driver
# ---------------------------------------------------------------------------


def parse_model_ref(text: str) -> dict[str, str]:
    if "/" not in text:
        raise ValueError(f"model_ref must be provider/model, got {text!r}")
    provider, model = text.split("/", 1)
    if not provider.strip() or not model.strip():
        raise ValueError(f"invalid model_ref {text!r}")
    return {"provider_id": provider.strip(), "model_id": model.strip()}


def e23_plan_prompt(
    coordinator_model: dict[str, str],
    internal_model: dict[str, str],
    external_agent: str,
    external_model: dict[str, str],
) -> str:
    ext_agent = external_agent if external_agent.startswith("acp:") else f"acp:{external_agent}"
    ext_model = f"{external_model['provider_id']}/{external_model['model_id']}"
    int_model = f"{internal_model['provider_id']}/{internal_model['model_id']}"
    return (
        "Bạn là coordinator của kịch bản nghiệm thu E23. Hãy gọi `orch_plan` đúng một lần với "
        "objective `Thêm lệnh notes stats thống kê theo tag` và đúng 4 task sau (giữ nguyên title/key/deps):\n"
        "1) key `core`, title `stats-core`, deps `[]`, spec: `Chỉ sửa noteslib.py. Thêm hàm summarize_notes(notes) "
        "trả về dict gồm count (số ghi chú) và by_tag (dict tag -> số ghi chú chứa tag; tag là token bắt đầu bằng #, "
        "không phân biệt hoa thường, đếm một lần cho mỗi tag trong một ghi chú). Không sửa tệp nào khác.`\n"
        "2) key `cli`, title `stats-cli`, deps `[\"core\"]`, spec: `Chỉ sửa notes.py. Thêm subcommand stats in JSON "
        "từ summarize_notes. TRƯỚC KHI sửa mã, bắt buộc gọi công cụ ask để hỏi coordinator: Khoá JSON cho số đếm tag "
        "nên là by_tag hay tags? Chỉ tiếp tục sau khi nhận câu trả lời.`\n"
        "3) key `tests`, title `stats-tests`, deps `[\"core\",\"cli\"]`, spec: `Chỉ thêm tệp tests/test_stats.py kiểm tra "
        "thống kê rỗng, nhiều tag, hoa/thường, tag trùng trong một ghi chú; chạy python -m unittest discover -s tests -v. "
        "QUAN TRỌNG: nếu tệp .e23-fail-once tồn tại trong worktree: xóa tệp đó, gọi orch_done với outcome failed và "
        "summary đúng là: retry thử nghiệm: marker .e23-fail-once còn tồn tại; không làm gì khác. Nếu tệp không còn: "
        "hoàn thành task như bình thường.`\n"
        "4) key `docs`, title `stats-docs`, deps `[\"core\",\"cli\"]`, spec: `Chỉ sửa README.md và thêm examples/notes.json "
        "mô tả lệnh stats cùng ví dụ JSON dùng khoá by_tag. Không sửa tệp mã nguồn.`\n"
        "Sau khi orch_plan trả kết quả, gọi `orch_start` cho task stats-core với agent `internal`, "
        f"isolation `worktree`, model_ref `{int_model}`. Task stats-cli và stats-docs dùng agent `{ext_agent}`, "
        f"isolation `worktree`, model_ref `{ext_model}`. Các task còn lại chưa chạy: kết thúc turn, chờ được đánh thức. "
        "Khi được đánh thức, đọc thư, gọi orch_status. KHÔNG BAO GIỜ tự start stats-cli khi chưa có gate được giải: "
        "nếu stats-cli ready mà chưa có gate, hãy gọi orch_gate action open cho nó và dừng. Chỉ khi gate đã resolved "
        "mới start stats-cli. Chỉ start stats-tests/stats-docs khi cả hai ready. Khi worker hỏi (question), trả lời "
        "bằng orch_reply body `Dùng by_tag`. Khi dispatch stats-tests failed, gọi orch_retry."
    )


def e23_nudge_prompt(kind: str, **data: Any) -> str:
    if kind == "start_core":
        return (
            f"Task stats-core (id {data['task_id']}) đang ready và chưa có dispatch. Hãy gọi orch_start cho task này: "
            f"agent `internal`, isolation `worktree`, model_ref `{data['internal_model']}`."
        )
    if kind == "open_gate":
        return (
            f"Task stats-cli (id {data['task_id']}) đang ready và chưa có gate. Hãy gọi orch_gate action open cho task này "
            "với question `Chọn cú pháp tag cho stats?` và options [\"#tag\", \"metadata\"], rồi dừng turn."
        )
    if kind == "start_cli":
        return (
            f"Gate đã được giải với đáp án `{data['resolution']}`. Task stats-cli (id {data['task_id']}) đang ready. "
            f"Hãy gọi orch_start cho task này: agent `{data['agent']}`, isolation `worktree`, model_ref `{data['external_model']}`."
        )
    if kind == "start_tests_docs":
        return (
            f"Hãy gọi orch_start cho các task đang ready: stats-tests (id {data['tests_id']}) agent `internal`, "
            f"isolation `worktree`, model_ref `{data['internal_model']}`; stats-docs (id {data['docs_id']}) agent "
            f"`{data['agent']}`, isolation `worktree`, model_ref `{data['external_model']}`."
        )
    if kind == "continue":
        return str(data.get("text") or "Hãy đọc thư mới và tiếp tục theo hướng dẫn.")
    raise ValueError(kind)


def _task_by_title(tasks: list[dict[str, Any]], needle: str) -> dict[str, Any] | None:
    needle = needle.lower()
    for task in tasks:
        if needle in str(task.get("title", "")).lower() or needle in str(task.get("spec", "")).lower():
            return task
    return None


def _prompt_with_retry(host: e23lib.HostRpc, session_id: str, text: str, timeout: float = 30.0) -> None:
    deadline = time.time() + timeout
    last_error: Any = None
    while time.time() < deadline:
        result, error = host.try_call(
            "session/prompt",
            {
                "session_id": session_id,
                "client_request_id": str(uuid.uuid4()),
                "content": [{"type": "text", "text": text}],
            },
            timeout=30.0,
        )
        if error is None:
            return
        last_error = error
        code = e23lib.error_code(error)
        message = e23lib.error_text(error).lower()
        if code in ("workspace_busy", "lifecycle_conflict") or "busy" in message or "đang có lượt" in message:
            time.sleep(0.5)
            continue
        raise e23lib.RpcError("session/prompt", error)
    raise TimeoutError(f"session/prompt stayed busy: {last_error}")


def copy_profile_evidence(profile_root: Path, out: Path) -> list[str]:
    copied: list[str] = []
    for sub, patterns in (("sessions", ("*.jsonl",)), ("logs", ("*",)), ("audit", ("*.jsonl",))):
        source = profile_root / sub
        if not source.exists():
            continue
        for path in sorted(source.rglob("*")):
            if not path.is_file():
                continue
            if sub == "sessions" and path.suffix != ".jsonl":
                continue
            relative = path.relative_to(profile_root)
            target = out / "profile-redacted" / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            try:
                raw = path.read_text(encoding="utf-8", errors="replace")
            except OSError:
                continue
            lines_out = []
            for line in raw.splitlines():
                try:
                    value = json.loads(line)
                    lines_out.append(json.dumps(redact_value(value), ensure_ascii=False))
                except json.JSONDecodeError:
                    lines_out.append(redact_text(line))
            target.write_text("\n".join(lines_out) + ("\n" if lines_out else ""), encoding="utf-8")
            copied.append(str(target.relative_to(out)))
    return copied


def run_e23(args: argparse.Namespace) -> dict[str, Any]:
    host_bin = e23lib.find_host_bin(args.host_bin)
    out = prepare_out_dir(Path(args.out), force=args.force)
    repo = Path(args.repo).resolve()
    if not repo.exists() or not any(repo.iterdir()):
        repo_info = prepare_repo.prepare_repo(repo)
    else:
        marker = repo / ".e23-fixture.json"
        if not marker.exists():
            raise RuntimeError(f"{repo} is not an e23-notes fixture repo (missing .e23-fixture.json)")
        repo_info = {"repo": str(repo), "revision": e23lib.git_revision(repo)}
    profile_root = Path(args.profile_root).resolve()
    coordinator_model = parse_model_ref(args.coordinator_model)
    internal_model = parse_model_ref(args.internal_model)
    external_model = parse_model_ref(args.external_model)
    external_agent = args.external_agent if args.external_agent.startswith("acp:") else f"acp:{args.external_agent}"
    agent_name = external_agent.split(":", 1)[1] if ":" in external_agent else external_agent
    internal_ref = f"{internal_model['provider_id']}/{internal_model['model_id']}"
    external_ref = f"{external_model['provider_id']}/{external_model['model_id']}"

    e23lib.write_real_profile_settings(profile_root, coordinator_model, internal_model)
    operator_actions: list[dict[str, Any]] = []
    checks: dict[str, Any] = {}
    started = time.time()

    def operator_action(action: str, detail: Any = None) -> None:
        entry = {"ts": round(time.time() - started, 3), "action": action, "detail": detail}
        operator_actions.append(entry)
        with (out / "operator-actions.jsonl").open("a", encoding="utf-8") as handle:
            handle.write(json.dumps(redact_value(entry), ensure_ascii=False) + "\n")

    host = e23lib.HostRpc(host_bin, profile_root, out_dir=out)
    try:
        host.step = "e23:init"
        e23lib.initialize(host)
        e23lib.write_json(
            out / "env.json",
            {
                "host_bin": str(host_bin),
                "host_revision": e23lib.git_revision(e23lib.repo_root()),
                "repo": str(repo),
                "repo_revision": repo_info.get("revision"),
                "profile_root": str(profile_root),
                "coordinator_model": coordinator_model,
                "internal_model": internal_model,
                "external_agent": external_agent,
                "external_model": external_model,
                "gate_resolution": args.gate_resolution,
                "question_answer": args.question_answer,
                "operator_fallback": args.operator_fallback,
            },
        )
        host.step = "e23:workspace"
        workspace_id = host.call("workspace/open", {"path": str(repo)})["workspace_id"]

        host.step = "e23:probe-opencode"
        probe, probe_error = host.try_call("acp/agents/probe", {"agent_id": agent_name})
        e23lib.write_json(out / "acp-probe.json", {"result": probe, "error": probe_error})
        probe_ok = probe_error is None and isinstance(probe, dict) and bool(probe.get("reachable"))
        checks["acp_probe_reachable"] = probe_ok
        if not probe_ok and not args.skip_acp_probe:
            raise RuntimeError(
                f"ACP agent {agent_name!r} is not reachable; log into OpenCode and probe first "
                f"(or pass --skip-acp-probe). probe={probe} error={probe_error}"
            )

        host.step = "e23:session"
        session_id = host.call(
            "session/new",
            {
                "workspace_id": workspace_id,
                "model_ref": coordinator_model,
                "title": "E23 acceptance",
                "mode": "orchestrate",
                "execution": "host",
            },
        )["session_id"]
        host.step = "e23:prompt-plan"
        _prompt_with_retry(
            host,
            session_id,
            e23_plan_prompt(coordinator_model, internal_model, external_agent, external_model),
        )

        run_id_box: dict[str, str] = {}

        def find_run() -> dict[str, Any] | None:
            runs = (host.call("orch/run.list", {}) or {}).get("runs") or []
            if not runs:
                return None
            run_id = run_id_box.setdefault("id", runs[0]["id"])
            detail = host.call("orch/run.get", {"run_id": run_id})
            tasks = detail.get("tasks") or []
            return detail if len(tasks) >= 4 else None

        host.step = "e23:wait-plan"
        detail = e23lib.wait_until(find_run, timeout=min(args.plan_timeout, args.timeout), description="E23 plan with 4 tasks")
        run_id = run_id_box["id"]
        e23lib.write_json(out / "run-plan.json", detail)
        tasks_by_role: dict[str, str] = {}
        for role, needle in (("core", "stats-core"), ("cli", "stats-cli"), ("tests", "stats-tests"), ("docs", "stats-docs")):
            task = _task_by_title(detail.get("tasks") or [], needle)
            if task is None:
                raise RuntimeError(f"planned run is missing task {needle}")
            tasks_by_role[role] = task["id"]
        checks["planned_tasks"] = tasks_by_role

        last_nudge: dict[str, float] = {}

        def nudge(key: str, text: str, after: float) -> None:
            now = time.time()
            if not args.operator_fallback:
                return
            previous = last_nudge.get(key)
            if previous is None or now - previous >= after:
                last_nudge[key] = now
                _prompt_with_retry(host, session_id, text)
                operator_action("nudge", {"key": key, "prompt": text})

        def stage_prompt(stage: str, text: str) -> None:
            _prompt_with_retry(host, session_id, text)
            operator_action("scripted_prompt", {"stage": stage, "prompt": text})

        def current() -> dict[str, Any]:
            return host.call("orch/run.get", {"run_id": run_id})

        def wait_task_state(role: str, states: set[str], timeout: float) -> dict[str, Any]:
            def check() -> Any:
                detail_now = current()
                task = _task_by_title(detail_now.get("tasks") or [], role)
                return detail_now if task and task.get("state") in states else None

            return e23lib.wait_until(check, timeout=timeout, description=f"{role} in {sorted(states)}")

        # --- Phase 1: stats-core (internal) ---
        host.step = "e23:wait-core"
        core_deadline = time.time() + args.timeout
        while True:
            detail = current()
            core = _task_by_title(detail["tasks"], "core")
            assert core is not None
            if core["state"] == "completed":
                break
            dispatches = [d for d in detail.get("dispatches") or [] if d.get("task_id") == core["id"]]
            if not dispatches:
                nudge(
                    "start_core",
                    e23_nudge_prompt("start_core", task_id=core["id"], internal_model=internal_ref),
                    args.fallback_after,
                )
            if time.time() > core_deadline:
                raise TimeoutError("stats-core did not complete")
            time.sleep(0.5)
        checks["core_completed"] = True
        e23lib.write_json(out / "after-core.json", current())

        # --- Phase 2: gate on stats-cli ---
        host.step = "e23:prompt-gate"
        stage_prompt(
            "open_gate",
            e23_nudge_prompt("open_gate", task_id=tasks_by_role["cli"]),
        )
        last_nudge["open_gate"] = time.time()
        host.step = "e23:wait-gate"
        gate_already_resolved = False
        while True:
            detail = current()
            cli = _task_by_title(detail["tasks"], "cli")
            assert cli is not None
            gates = detail.get("gates") or []
            if gates and gates[0].get("state") == "pending":
                if cli["state"] != "ready":
                    raise RuntimeError(f"stats-cli must be blocked (not {cli['state']}) while its gate is pending")
                break
            if gates and gates[0].get("state") == "resolved":
                if gates[0].get("resolution") == args.gate_resolution:
                    gate_already_resolved = True
                    break
                raise RuntimeError(f"gate resolved with unexpected answer {gates[0].get('resolution')!r}")
            if cli["state"] != "ready":
                raise RuntimeError(f"stats-cli must be ready before opening the gate, got {cli['state']}")
            nudge(
                "open_gate",
                e23_nudge_prompt("open_gate", task_id=cli["id"]),
                args.fallback_after,
            )
            if time.time() > core_deadline:
                raise TimeoutError("coordinator did not open the gate on stats-cli")
            time.sleep(0.5)
        gate = (current().get("gates") or [])[0]
        gate_id = gate["id"]
        if gate_already_resolved:
            e23lib.write_json(out / "gate-before.json", {"note": "resolved by coordinator model", "gate": gate})
            e23lib.write_json(out / "gate-after.json", current())
            checks["gate_resolved_by"] = "coordinator"
        else:
            e23lib.write_json(out / "gate-before.json", current())
            host.step = "e23:resolve-gate"
            resolved = host.call(
                "orch/gate.resolve",
                {"gate_id": gate_id, "resolution": args.gate_resolution, "request_id": "e23-gate-1"},
            )
            operator_action("resolve_gate_rpc", {"gate_id": gate_id, "resolution": args.gate_resolution})
            e23lib.write_json(out / "gate-after.json", {"resolved": resolved, "run": current()})
            checks["gate_resolved_by"] = "operator_rpc"
        checks["gate_id"] = gate_id
        checks["gate_resolved"] = True
        host.step = "e23:prompt-cli"
        stage_prompt(
            "start_cli",
            e23_nudge_prompt(
                "start_cli",
                task_id=tasks_by_role["cli"],
                resolution=args.gate_resolution,
                agent=external_agent,
                external_model=external_ref,
            ),
        )
        last_nudge["start_cli"] = time.time()

        # --- Phase 3: stats-cli (external OpenCode) + question ---
        host.step = "e23:wait-cli"
        cli_prompt_sent = False
        question_handled: set[str] = set()
        while True:
            detail = current()
            cli = _task_by_title(detail["tasks"], "cli")
            assert cli is not None
            if cli["state"] == "completed":
                break
            dispatches = [d for d in detail.get("dispatches") or [] if d.get("task_id") == cli["id"]]
            if not dispatches:
                nudge(
                    "start_cli",
                    e23_nudge_prompt(
                        "start_cli",
                        task_id=cli["id"],
                        resolution=args.gate_resolution,
                        agent=external_agent,
                        external_model=external_ref,
                    ),
                    args.fallback_after,
                )
            messages = (host.call("orch/message.list", {"run_id": run_id}) or {}).get("messages") or []
            answers = {m.get("thread_id") for m in messages if m.get("kind") == "answer"}
            questions = [
                m
                for m in messages
                if m.get("kind") == "question"
                and str(m.get("from", "")).startswith("agent:")
                and m.get("id") not in answers
                and (m.get("thread_id") or m.get("id")) not in answers
            ]
            if questions and args.operator_fallback:
                question = questions[0]
                qkey = question["id"]
                if qkey not in last_nudge:
                    last_nudge[qkey] = time.time()
                elif time.time() - last_nudge[qkey] >= args.fallback_after and qkey not in question_handled:
                    _result, err = host.try_call(
                        "orch/message.reply",
                        {
                            "message_id": qkey,
                            "body": args.question_answer,
                            "request_id": f"e23-question-{qkey}",
                        },
                    )
                    if err is None:
                        question_handled.add(qkey)
                        operator_action(
                            "reply_question_rpc",
                            {"message_id": qkey, "body": args.question_answer},
                        )
            if time.time() > core_deadline:
                raise TimeoutError("stats-cli did not complete")
            time.sleep(0.5)
        checks["cli_completed"] = True
        messages = (host.call("orch/message.list", {"run_id": run_id}) or {}).get("messages") or []
        question_messages = [m for m in messages if m.get("kind") == "question"]
        answer_messages = [m for m in messages if m.get("kind") == "answer"]
        checks["question_count"] = len(question_messages)
        checks["answer_count"] = len(answer_messages)
        e23lib.write_json(out / "after-cli.json", current())

        # --- Phase 4: stats-tests (fail-once + retry) and stats-docs in parallel ---
        host.step = "e23:prompt-tests-docs"
        stage_prompt(
            "start_tests_docs",
            e23_nudge_prompt(
                "start_tests_docs",
                tests_id=tasks_by_role["tests"],
                docs_id=tasks_by_role["docs"],
                internal_model=internal_ref,
                agent=external_agent,
                external_model=external_ref,
            ),
        )
        last_nudge["start_tests_docs"] = time.time()
        host.step = "e23:wait-tests-docs"
        retried = False
        retry_request_id = "e23-retry-t3-1"
        while True:
            detail = current()
            tests_task = _task_by_title(detail["tasks"], "tests")
            docs_task = _task_by_title(detail["tasks"], "docs")
            assert tests_task is not None and docs_task is not None
            if tests_task["state"] == "completed" and docs_task["state"] == "completed":
                break
            tests_dispatches = [d for d in detail.get("dispatches") or [] if d.get("task_id") == tests_task["id"]]
            docs_dispatches = [d for d in detail.get("dispatches") or [] if d.get("task_id") == docs_task["id"]]
            if not tests_dispatches or not docs_dispatches:
                nudge(
                    "start_tests_docs",
                    e23_nudge_prompt(
                        "start_tests_docs",
                        tests_id=tests_task["id"],
                        docs_id=docs_task["id"],
                        internal_model=internal_ref,
                        agent=external_agent,
                        external_model=external_ref,
                    ),
                    args.fallback_after,
                )
            elif tests_task["state"] == "ready" and not retried:
                failed = [d for d in tests_dispatches if d.get("state") == "failed"]
                if failed and args.operator_fallback:
                    key = f"retry:{failed[0]['id']}"
                    if key not in last_nudge:
                        last_nudge[key] = time.time()
                    elif time.time() - last_nudge[key] >= args.fallback_after and not any(
                        d.get("retry_of") == failed[0]["id"] for d in tests_dispatches
                    ):
                        _result, err = host.try_call(
                            "orch/worker.retry",
                            {"dispatch_id": failed[0]["id"], "request_id": retry_request_id},
                        )
                        if err is None:
                            retried = True
                            operator_action("retry_dispatch_rpc", {"dispatch_id": failed[0]["id"]})
            if time.time() > core_deadline:
                raise TimeoutError("stats-tests/stats-docs did not complete")
            time.sleep(0.5)

        host.step = "e23:final"
        final = current()
        e23lib.write_json(out / "final-run.json", final)
        e23lib.write_json(out / "final-messages.json", host.call("orch/message.list", {"run_id": run_id}))
        e23lib.write_json(out / "approvals.json", host.call("approvals/list", {"workspace_id": workspace_id}))
        changesets = host.call("changeset/list", {"workspace_id": workspace_id})
        e23lib.write_json(out / "changesets.json", changesets)

        final_tasks = final.get("tasks") or []
        final_dispatches = final.get("dispatches") or []
        expected_titles = ("stats-core", "stats-cli", "stats-tests", "stats-docs")
        checks["all_tasks_completed"] = all(
            any(needle in str(t.get("title", "")).lower() or needle in str(t.get("spec", "")).lower() for t in final_tasks)
            and next(
                t for t in final_tasks
                if needle in str(t.get("title", "")).lower() or needle in str(t.get("spec", "")).lower()
            ).get("state") == "completed"
            for needle in expected_titles
        )
        tests_task = _task_by_title(final_tasks, "tests")
        tests_dispatches = [d for d in final_dispatches if tests_task and d.get("task_id") == tests_task["id"]]
        failed_dispatches = [d for d in tests_dispatches if d.get("state") == "failed"]
        retry_dispatches = [
            d for d in tests_dispatches if failed_dispatches and d.get("retry_of") == failed_dispatches[0]["id"]
        ]
        checks["tests_retry_failed_then_completed"] = bool(failed_dispatches) and any(
            d.get("state") == "completed" for d in retry_dispatches
        )
        checks["changesets_count"] = len(changesets.get("changesets") or [])
        checks["changeset_merged"] = checks["changesets_count"] >= 1
        checks["question_seen"] = len(question_messages) >= 1 and len(answer_messages) >= 1
        checks["gate_resolved_ok"] = checks.get("gate_resolved", False)
        checks["retry_request_id"] = retry_request_id

        test_output = ""
        if not args.skip_repo_tests:
            result = subprocess.run(
                [sys.executable, "-m", "unittest", "discover", "-s", "tests", "-v"],
                cwd=str(repo),
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=300,
            )
            test_output = result.stdout + result.stderr
            (out / "repo-tests.txt").write_text(test_output, encoding="utf-8")
            checks["repo_tests_ok"] = result.returncode == 0
            if result.returncode != 0:
                raise RuntimeError("fixture repository tests failed; see repo-tests.txt")
        else:
            checks["repo_tests_ok"] = None

        copied = copy_profile_evidence(profile_root, out)
        checks["profile_evidence_files"] = copied
        if operator_actions:
            e23lib.write_json(out / "operator-actions.json", operator_actions)
        return {
            "scenario": "e23",
            "ok": True,
            "run_id": run_id,
            "session_id": session_id,
            "workspace_id": workspace_id,
            "repo": str(repo),
            "host_bin": str(host_bin),
            "coordinator_model": coordinator_model,
            "internal_model": internal_model,
            "external_agent": external_agent,
            "external_model": external_model,
            "operator_actions": operator_actions,
            "checks": checks,
            "evidence_dir": str(out),
            "duration_s": round(time.time() - started, 1),
        }
    finally:
        host.close()


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------


def cmd_prepare(args: argparse.Namespace) -> dict[str, Any]:
    info = prepare_repo.prepare_repo(args.out, force=args.force)
    if args.run_tests:
        result = prepare_repo.run_tests(info["repo"])
        info["tests_ok"] = result.returncode == 0
        info["tests_output"] = (result.stdout + result.stderr).strip()
        if result.returncode != 0:
            raise RuntimeError("fixture tests failed")
    return {"scenario": "prepare", "ok": True, **info}


def cmd_mock_profile(args: argparse.Namespace) -> dict[str, Any]:
    root = Path(args.profile_root)
    if root.exists() and any(root.iterdir()) and not args.force:
        # Updating an existing mock profile is fine only when it already has our catalog/settings or --force.
        raise FileExistsError(f"{root} is not empty; pass --force to overwrite settings/catalog")
    model_ref = e23lib.write_mock_profile(root, args.mock_url)
    return {
        "scenario": "mock-profile",
        "ok": True,
        "profile_root": str(root),
        "mock_url": args.mock_url,
        "model_ref": model_ref,
    }


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    prepare = sub.add_parser("prepare", help="create the e23-notes fixture repo")
    prepare.add_argument("--out", default=os.environ.get("E23_REPO_DIR", str(e23lib.default_evidence_dir() / "repo-e23")))
    prepare.add_argument("--force", action="store_true")
    prepare.add_argument("--run-tests", action="store_true")

    mock_profile = sub.add_parser("mock-profile", help="write catalog/settings for the mock provider")
    mock_profile.add_argument("--profile-root", required=True)
    mock_profile.add_argument("--mock-url", required=True)
    mock_profile.add_argument("--force", action="store_true")

    for name in ("e14", "e15", "e18"):
        cmd = sub.add_parser(name, help=f"run deterministic {name.upper()} driver with the mock provider")
        cmd.add_argument("--host-bin", default=None)
        cmd.add_argument("--out", default=str(e23lib.default_evidence_dir() / f"driver-{name}"))
        cmd.add_argument("--profile-root", default=None)
        cmd.add_argument("--workspace-dir", default=None)
        cmd.add_argument("--timeout", type=float, default=90.0)
        cmd.add_argument("--force", action="store_true")

    e23 = sub.add_parser("e23", help="run the real free-model E23 acceptance scenario")
    e23.add_argument("--host-bin", default=None)
    e23.add_argument("--profile-root", required=True)
    e23.add_argument("--repo", default=str(e23lib.default_evidence_dir() / "repo-e23"))
    e23.add_argument("--out", default=str(e23lib.default_evidence_dir() / "e23-real"))
    e23.add_argument(
        "--coordinator-model",
        default=e23lib.DEFAULT_E23_COORDINATOR_MODEL,
        help=f"provider/model cho coordinator (mặc định {e23lib.DEFAULT_E23_COORDINATOR_MODEL})",
    )
    e23.add_argument(
        "--internal-model",
        default=e23lib.DEFAULT_E23_INTERNAL_MODEL,
        help=f"provider/model cho worker nội bộ (mặc định {e23lib.DEFAULT_E23_INTERNAL_MODEL})",
    )
    e23.add_argument("--external-agent", default="opencode")
    e23.add_argument(
        "--external-model",
        required=True,
        help=(
            "provider/model của OpenCode worker; repo catalog/gateway không định nghĩa id opencode/..., "
            f"hãy truyền đúng id OpenCode quảng cáo trên máy owner (ví dụ {e23lib.OPENCODE_FLINT_EXAMPLE})"
        ),
    )
    e23.add_argument("--gate-resolution", default="#tag")
    e23.add_argument("--question-answer", default="Dùng by_tag")
    e23.add_argument("--timeout", type=float, default=1800.0)
    e23.add_argument("--plan-timeout", type=float, default=180.0)
    e23.add_argument("--fallback-after", type=float, default=60.0)
    e23.add_argument("--operator-fallback", action="store_true")
    e23.add_argument("--skip-acp-probe", action="store_true")
    e23.add_argument("--skip-repo-tests", action="store_true")
    e23.add_argument("--force", action="store_true")
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    out_dir: Path | None = None
    if hasattr(args, "out"):
        out_dir = Path(args.out)
    try:
        if args.command == "prepare":
            result = cmd_prepare(args)
        elif args.command == "mock-profile":
            result = cmd_mock_profile(args)
        elif args.command == "e14":
            result = run_e14(args)
        elif args.command == "e15":
            result = run_e15(args)
        elif args.command == "e18":
            result = run_e18(args)
        elif args.command == "e23":
            result = run_e23(args)
        else:
            parser.error(f"unknown command {args.command}")
            return 2
    except Exception as error:  # noqa: BLE001
        result = {
            "scenario": args.command,
            "ok": False,
            "error": f"{type(error).__name__}: {error}",
            "traceback": traceback.format_exc(),
        }
        if args.command in ("e14", "e15", "e18", "e23") and out_dir is not None:
            out_dir.mkdir(parents=True, exist_ok=True)
            e23lib.write_json(out_dir / "result.json", result)
        print(json.dumps(redact_value(result), ensure_ascii=False, indent=2))
        return 1
    if args.command in ("e14", "e15", "e18", "e23") and out_dir is not None:
        e23lib.write_json(out_dir / "result.json", result)
    print(json.dumps(redact_value(result), ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
