"""Writes tasks.json. Answers were checked by hand against commit 8f5d33b4 with plain text search
and the call targets of rust-analyzer / tsc, not with the tool under test."""

import json
from pathlib import Path

RH = "crates/runtime-host/src/"
UI = "apps/desktop/src/"
FN = "Trả lời bằng danh sách hàm, mỗi hàm dạng `đường/dẫn/tệp#Owner.tên` (hàm tự do hoặc hàm TypeScript: `đường/dẫn/tệp#tên`)."
FILES = "Trả lời bằng danh sách đường dẫn tệp tính từ gốc repo."
NOTEST = (
    "Không tính mã test (tệp trong bất kỳ thư mục `tests/` hoặc `__tests__/` nào, tệp chứa `.test.` hoặc "
    "`.spec.`, và mọi module/tệp chỉ biên dịch dưới `#[cfg(test)]`, kể cả `src/**/tests.rs` và block test "
    "trong tệp nguồn)."
)


def callers(what, answer, held=False):
    return ("callers", f"Những hàm nào gọi trực tiếp {what}? {NOTEST} {FN}", answer, held)


T = [
    callers("`WorkspaceRegistry::profile` (crate workspace)",
            [RH + "lsp/mod.rs#LspManager.discover", RH + "lsp/mod.rs#LspManager.install",
             "crates/workspace/src/changeset/recover.rs#WorkspaceRegistry.recover_all"]),
    callers("`Workspace::acquire` (crate workspace, khóa ghi của workspace)",
            ["crates/workspace/src/changeset/commit.rs#Workspace.commit",
             "crates/workspace/src/changeset/commit.rs#Workspace.commit_with_hook",
             "crates/workspace/src/changeset/recover.rs#recover_workspace_inner"]),
    callers("`BrowserManager::snapshot`",
            ["crates/agent/src/browser_agent.rs#run_browser_task",
             "crates/agent/src/tools/browser.rs#BrowserSnapshot.execute",
             "crates/agent/src/tools/browser.rs#BrowserTabs.execute",
             "crates/agent/src/tools/browser.rs#finish_with_snapshot"], True),
    callers("`ApprovalError::invalid_params` (orchestration/approvals.rs)",
            [RH + "orchestration/approvals.rs#" + n
             for n in ("coordinator_reply", "human_decide", "human_reply_rpc")]),
    callers("`TriggerService::notify`",
            [RH + "scheduler/trigger/mod.rs#" + n
             for n in ("TriggerService.reconfigure", "remove", "upsert")]),
    callers("`ModelCatalog::bump_generation`",
            ["crates/gateway/src/catalog.rs#ModelCatalog." + n
             for n in ("merge_remote", "remove_provider", "replace_codex", "upsert_model",
                       "upsert_provider_unchecked")]),
    callers("`WorkerExecutor::set_phase`",
            [RH + "orchestration/workers.rs#" + n
             for n in ("WorkerExecutor.finish", "finish_stop", "run_worker_inner",
                       "stop_tree_and_wait")]
            + [RH + "orchestration/workers/acp.rs#run_external_worker"], True),
    callers("`IndexReader::open` (crate store)",
            ["crates/guest-runtime/src/main.rs#step_sqlite", RH + "actors.rs#restore_changesets",
             RH + "state.rs#HostState.collect_garbage",
             RH + "state.rs#HostState.seed_rate_limits_from_index",
             RH + "state.rs#IndexHandle.reader", RH + "vm.rs#live_session_ids"]),
    ("flow", "Giao diện xóa một mục ghi nhớ bằng `deleteMemoryEntry` (memoryActions.ts). Hàm xử lý RPC nào ở "
     f"runtime-host nhận yêu cầu, và hàm nào của crate agent thật sự xóa mục đó? {FN}",
     [RH + "rpc/handlers/m3a.rs#memory_delete", "crates/agent/src/memory.rs#delete_entry"], False),
    ("flow", "Khi `applyCleanup` (worktreeActions.ts) chạy, hàm xử lý RPC nào nhận yêu cầu và hàm nào ngoài "
     f"thư mục rpc làm việc dọn? {FN}",
     [RH + "rpc/handlers/m3b.rs#worktree_cleanup_apply", RH + "worktree_cleanup.rs#apply_cleanup"], False),
    ("flow", "Trong VmScreen.tsx, hàm `cancel` dừng một lệnh đang chạy trong máy ảo. Hàm xử lý RPC nào nhận yêu "
     f"cầu, và với máy ảo riêng của phiên thì method nào của `VmService` hủy lệnh? {FN}",
     [RH + "rpc/handlers/vm_live.rs#exec_cancel", RH + "vm.rs#VmService.cancel_exec"], True),
    ("flow", "Đổi tên phiên từ lịch sử (`renameHistorySession`) đi qua hàm xử lý RPC nào và method nào của "
     f"`Session` ghi tên mới? {FN}",
     [RH + "rpc/handlers/session.rs#rename", "crates/agent/src/session/mod.rs#Session.rename"], False),
    ("flow", "Nút đăng nhập một MCP server gọi `loginMcpServer`. Hàm xử lý RPC nào nhận yêu cầu và method nào "
     f"của `McpManager` bắt đầu đăng nhập? {FN}",
     [RH + "rpc/handlers/m3a.rs#mcp_login", RH + "mcp/mod.rs#McpManager.start_login"], False),
    ("flow", "Hook `useVmConsole` lấy nội dung console máy ảo. Hàm xử lý RPC nào nhận yêu cầu, và hai method nào "
     f"đọc console (một cho máy ảo dùng chung, một cho máy ảo riêng)? {FN}",
     [RH + "rpc/handlers/vm_live.rs#console", RH + "agent_vm.rs#AgentVmService.console_tail",
      "crates/vm/src/manager.rs#VmManager.console_tail"], False),
    ("flow", "`revokeWorkspaceWrite` thu hồi quyền ghi workspace. Hàm xử lý RPC nào nhận yêu cầu và hàm nào của "
     f"crate platform thu hồi quyền? {FN}",
     [RH + "rpc/handlers/workspace.rs#revoke_write",
      "crates/platform/src/sandbox.rs#revoke_workspace_write"], True),
    ("reverse_flow", "Những hàm nào trong apps/desktop/src gửi RPC `session/load`? Không tính test và mock. "
     f"Lấy hàm có tên gần nhất bao quanh lời gọi; lời gọi nằm trong closure không tên thì tính cho hàm có tên chứa closure đó. {FN}",
     [UI + "features/history/historyActions.ts#resolveInterruptedTurn",
      UI + "features/manager/RunDetails.tsx#loadRunSession",
      UI + "features/orchestration/orchestrationActions.ts#loadWorkerTokens",
      UI + "state/runtime.ts#sessionLoader", UI + "state/runtime.ts#historyLoader"], False),
    ("reverse_flow", "Những hàm giao diện nào gọi RPC `providers/test` (hàm xử lý `providers_test` ở runtime-host)? "
     f"Không tính test và mock. Lấy hàm bao ngoài có tên ở gần lời gọi nhất. {FN}",
     [UI + "features/models/ProviderDashboardPanel.tsx#refresh",
      UI + "features/models/ProvidersPanel.tsx#testKey"], True),
    ("chain", "Khi `SessionActor::close_session` đóng một phiên, method nào của `Session` được nó gọi trực tiếp để "
     f"đóng phần lưu trữ, và method nào của `BatchWriter` (crate store) được method đó gọi? {FN}",
     ["crates/agent/src/session/mod.rs#Session.close_without_hook",
      "crates/store/src/eventlog.rs#BatchWriter.close"], False),
    ("chain", "`VmService::bind_guestd_session` lưu token guestd xuống đĩa. Hàm nào ghi token, và method nào của "
     f"`SessionPaths` (crate vm) được hàm đó gọi để tạo thư mục? {FN}",
     [RH + "vm.rs#write_guestd_token", "crates/vm/src/paths.rs#SessionPaths.create_dirs"], False),
    ("chain", "Khi người dùng lưu một skill qua hàm xử lý RPC `skills_upsert`, method nào của `SkillManager` được "
     f"handler gọi trực tiếp để ghi skill, và hàm nào của crate agent được method đó gọi để kiểm tra phần mô tả? {FN}",
     [RH + "skills.rs#SkillManager.upsert_authored_with",
      "crates/agent/src/skills.rs#validate_skill_description"], True),
    ("chain", "Từ `HostState::ensure_session`, chỉ mục phiên được mở qua method nào của `IndexHandle`, và method đó "
     f"gọi hàm nào của `IndexReader`? {FN}",
     [RH + "state.rs#IndexHandle.reader", "crates/store/src/index.rs#IndexReader.open"], False),
    ("impact", "Nếu đổi chữ ký `job::spawn_in_job_piped` (crate platform, không phải bản `_stdin`; không tính định "
     f"nghĩa trong `crates/platform/src/job.rs`), những tệp nào có lời gọi trực tiếp phải sửa, kể cả test? {FILES}",
     ["crates/agent/src/exec.rs", "crates/agent/src/external/mod.rs", "crates/platform/tests/job.rs",
      "crates/platform/tests/sandbox.rs", RH + "skills.rs", RH + "supervisor.rs"], False),
    ("impact", "Nếu đổi chữ ký `SafetyJudge::new`, những tệp nào có lời gọi trực tiếp phải sửa, kể cả test và "
     f"example? {FILES}",
     ["crates/gateway/src/safety/tests.rs", "crates/runtime-host/examples/safety_eval.rs",
      RH + "safety.rs"], True),
    ("impact", f"Những hàm test nào gọi trực tiếp `complete_worker_dispatch`? {FN}",
     [RH + "orchestration/workers.rs#complete_worker_dispatch_sends_once_and_rejects_second_done",
      RH + "orchestration/workers.rs#failed_completion_with_low_threshold_trips_breaker_and_escalates"], False),
    ("impact", "Nếu đổi chữ ký `merge_worktree_changes`, những tệp nào có lời gọi trực tiếp phải sửa? Tính cả tệp "
     f"khai báo nếu có hàm khác trong tệp đó gọi nó. {FILES}",
     [RH + "orchestration/workers.rs", RH + "scheduler/executor.rs", RH + "subagents.rs"], False),
    ("impact", f"Đổi cách tính của `estimate_input_tokens` ảnh hưởng trực tiếp tới những hàm nào? {NOTEST} {FN}",
     ["crates/gateway/src/scheduler/call.rs#Inner.call",
      "crates/gateway/src/scheduler/candidates.rs#Inner.eligible_candidate",
      "crates/gateway/src/scheduler/candidates.rs#auto_input_from_request"], True),
    ("locate", f"Hàm nào rút số issue từ tên nhánh Git (ví dụ `issue-123`)? {FN}",
     [RH + "git/template.rs#linked_issue_from_branch"], False),
    ("locate", "Hàm nào phát hiện Agent gọi tool lặp theo chu kỳ hai hoặc ba bước ở cuối lịch sử? " + FN,
     ["crates/agent/src/repeat_guard.rs#RepeatGuard.detect_cycle"], True),
    ("locate", "Hàm nào dừng cả cây dispatch: chuyển các worker phụ sang trạng thái đang dừng rồi hủy trước khi "
     f"hủy dispatch cha? {FN}", [RH + "orchestration/workers.rs#stop_tree_and_wait"], False),
    ("locate", "Hàm nào từ chối đường dẫn có NTFS alternate data stream (dấu `:` sau phần ổ đĩa)? " + FN,
     ["crates/workspace/src/paths.rs#check_alternate_data_stream"], True),
]

if __name__ == "__main__":
    rows = [
        {"id": f"cg{i:02}", "kind": kind, "held_out": held, "question": question, "answer": answer}
        for i, (kind, question, answer, held) in enumerate(T, 1)
    ]
    assert len(rows) == 30 and sum(r["held_out"] for r in rows) == 10
    Path(__file__).with_name("tasks.json").write_text(
        json.dumps(rows, ensure_ascii=False, indent=1) + "\n", encoding="utf-8", newline="\n")
