# WA01 B03 — Turn non-terminal vĩnh viễn sau crash: FIXED (evidence PASS)

Run: `20260917T181954Z-d2b6764`. Revision nguồn: `d2b6764` + working tree (xem `manifest.json`).

## Quyết định

Startup recovery phân loại mọi turn đang `RECOVERY_HOLD` sau khi tool ledger đã reconcile:

| Điều kiện | Hành vi |
|---|---|
| Không operation nào chạm side effect (`Created/Validated/Authorized/WaitingApproval` hoặc terminal) | Giữ hold — retry cùng idempotency key resume theo B02 |
| Có operation `DISPATCHING`/`DISPATCHED`/`OUTCOME_UNKNOWN` | Finalize turn `FAILED` với lý do nêu tên operation; operation giữ `OUTCOME_UNKNOWN` (không replay, không xóa) |

Một authority cho trạng thái blocker: `operation_blocks_resume` (dùng chung bởi recovery và facade resume).

## Evidence

| Kiểm chứng | Kết quả | Log |
|---|---|---|
| Crash `after_tool_effect` + reopen (restart-host) | turn `FAILED`, phase `NULL`, operation `OUTCOME_UNKNOWN` giữ nguyên | `logs/restart-host-session-show.json` |
| `wind session show` sau reopen | `state=ACTIVE`, `nonterminal_turns=0`, `unknown_operations=1` | `logs/restart-host-session-show.json` |
| `session complete` sau finalize | Accepted (assert trong e2e_07) | `logs/b03-targeted-suites.log` |
| Fault harness toàn bộ | 5/5 PASS, không replay, user edit giữ nguyên | `logs/fault-harness-all.json` |
| g04_e2e / durable_runtime / g03_chat / session_recovery / p21_acceptance / p29 / p27 | PASS | `logs/b03-targeted-suites.log` |
| `scripts/check.ps1` | PASS | `logs/check-b03.log` |

## Unknown còn lại

Operation `OUTCOME_UNKNOWN` chưa có verb reconcile tường minh cho người dùng; reconciliation theo postcondition/operation ID thuộc WA01.P4 (giữ nhãn unknown đúng P4.T5).
