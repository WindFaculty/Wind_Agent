# WA01 B02 — Lost-submit sau RECOVERY_HOLD có đường resume non-interactive — PASS

Run: `20260917T181534Z-1fbd6a6`. Revision nguồn: `1fbd6a6` + working tree (xem `manifest.json`). Quyết định theo ADR-018 §8.1.

## Quyết định

Chọn **resume logical request** khi durable state chứng minh an toàn; nếu không, **fail closed** với lý do hữu hạn (không replay, không tạo turn mới):

- Chỉ turn non-terminal + `execution_phase = RECOVERY_HOLD` được resume.
- Blocker: model request non-terminal (runtime khác có thể đang sở hữu).
- Blocker: tool operation `DISPATCHING` / `DISPATCHED` / `OUTCOME_UNKNOWN` (effect chưa xác nhận).
- Blocker: `WAITING_APPROVAL` trên đường retry thường; đường `--resume-operation` vẫn resume được.
- Transition durable: `execution_phase -> NULL`, `state` giữ nguyên, event `turn.resumed`; gọi lần hai là no-op; turn terminal không bao giờ hồi sinh.

## Thay đổi

| File | Nội dung |
|---|---|
| `core/agent/wind-agent/src/domain/turn_state.rs` | `TransitionIntent::ClearHold` + guard non-terminal & đang held |
| `core/agent/wind-agent/src/ports/turn_repository.rs` | `ClearHoldRequest/Result`, `clear_turn_hold` |
| `core/agent/wind-agent/src/termination/termination_policy.rs` | `AgentRuntime::resume_held_turn`, event `turn.resumed` |
| `adapters/wind-adapters/src/persistence/agent/turn.rs` | `clear_phase_if_held` CAS một lần |
| `adapters/wind-adapters/src/agent/repository.rs` | adapter triển khai trong cùng transaction với event |
| `runtime/wind-runtime/src/facade/agents.rs` | `resume_held_if_safe` chạy trước `chat`/`coding_task`/`resume_coding` |

Tên symbol được chọn để không đổi vocabulary routing P18.4 (gate `p21_acceptance`).

## Evidence

| Kiểm chứng | Kết quả | Log |
|---|---|---|
| Fault harness `lost-submit` | PASS: retry exit 0, 1 turn, `model.request.started=2` | `logs/fault-harness-all.json` |
| Fault harness toàn bộ (restart-host, stale-file, replay-stream, router-restart) | PASS 19/19 check | `logs/fault-harness-all.json` |
| `turn_state_machine` (wind-agent) | 6/6 PASS | `logs/b02-targeted-suites.log` |
| `session_recovery` (wind-adapters) | 3/3 PASS, gồm resume CAS idempotent | `logs/b02-targeted-suites.log` |
| `durable_runtime`, `g03_chat`, `g04_e2e`, `p29`, `p27`, `g04_cli` | PASS, không hồi quy | `logs/b02-targeted-suites.log` |
| `p21_acceptance` routing gate | 5/5 PASS | `logs/check-b02.log` |
| `scripts/check.ps1` | PASS | `logs/check-b02.log` |

## Unknown còn lại

B03: turn held sau crash có tool effect chưa xác nhận vẫn non-terminal vĩnh viễn cho tới khi có đường finalize/reconcile tường minh (owner WA01.P1, backlog B03).
