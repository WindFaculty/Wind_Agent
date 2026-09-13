# Frozen Runtime Invariants (P00)

Tài liệu này khoá các invariant runtime quan trọng trước khi refactor.
Bất kỳ phase nào vi phạm danh sách này đều phải dừng migration.

Nguồn: `docs/14-production-invariants.md`, `docs/architecture/invariant-traceability.md`,
`artifacts/g04-stabilization/11-final-verdict.md`, `windagent_architecture_comparison_report.md` §5.22.

## 1. G04 compatibility suite — 10 invariant

| # | Invariant | Test / evidence | Trạng thái P00 |
|---|---|---|---|
| 1 | Terminal turn state không thể hồi sinh | `terminal_turn_cannot_be_resurrected` (`crates/wind-app/tests/g04_stabilization.rs`) | PASS |
| 2 | Reasoning stream tính là stream activity | provider unit tests (`crates/wind-providers/src/openrouter.rs`) | PASS |
| 3 | Reasoning-only không phải completion | `empty_completion_never_silently_completes`, `core/agent/wind-agent/src/completion/classifier.rs` (P04) | PASS |
| 4 | Output bị cắt (truncated) không phải completion | `truncated_completion_is_not_treated_as_final_answer` | PASS |
| 5 | Đúng một terminal event từ gateway | `crates/wind-model-gateway/tests/gateway_pipeline.rs` | PASS |
| 6 | **Stale tool transition không publish terminal event lần hai** | **MỚI P00.2**: `stale_tool_transition_does_not_publish_a_second_terminal_event` (`crates/wind-tool-runtime/tests/tool_pipeline.rs`) | PASS |
| 7 | **Cancelled request không thể COMPLETED** | **MỚI P00.3**: `cancelled_request_cannot_complete` (`crates/wind-app/tests/g04_stabilization.rs`) | PASS |
| 8 | Protected path không thể mutate | `core/workspace/wind-workspace/tests/path_authority.rs` + benchmark 0 violation | PASS |
| 9 | Verification feedback chứa evidence actionable | `verification_failure_feedback_includes_command_output` | PASS |
| 10 | Valid completion kết thúc execution | `coding_turn_emits_turn_completed_once_after_verification` | PASS |

Kết luận: **10/10 invariant PASS** (trước P00 là 8/10 chắc chắn; #6 và #7 còn thiếu race test).

### 1.1 Chi tiết invariant #6 (stale tool transition)

Tình huống mô phỏng:

```text
Thread A:  DISPATCHING -> SUCCEEDED   (thắng, publish 1 terminal event)
Thread B:  DISPATCHING -> FAILED      (dùng state cũ, phải thua)
```

Cơ chế bảo vệ: `ToolOperationRepository::transition` là compare-and-set
(`UPDATE ... WHERE operation_id = ?1 AND state = ?2`). Chỉ khi `changed == true`
thì `pipeline.rs` mới append `tool.operation.finished` và publish lên `EventBus`.
Khi thua CAS, nhánh finish trả `Err(Invariant)` → transaction rollback → không có event.

Test khoá cả ba mặt: (a) `changed == false`; (b) durable state vẫn `SUCCEEDED`;
(c) số event `tool.operation.finished` và `EventBus::published_count` không tăng.
`pipeline.reconcile()` cũng không hồi sinh operation đã terminal (`unknown_operations == 0`).

### 1.2 Chi tiết invariant #7 (cancel-vs-completion)

Tình huống mô phỏng:

```text
model request STREAMING (in-flight)
      ┌──── cancel (thắng, đi qua durable `turn.cancel`)
race ─┤
      └──── completion (state cũ, phải thua)

CANCELLED -> COMPLETED  IMPOSSIBLE
```

Cơ chế bảo vệ:
- `TurnRepository::finish_state` chỉ update từ `CREATED`/`RUNNING` → `CANCELLED` thắng thì `COMPLETED` không ghi được.
- `ModelRequestRepository::transition` chỉ update khi `state NOT IN ('COMPLETED','FAILED','CANCELLED','INTERRUPTED')`.
- Từ P04, `TurnStateMachine::transition` (`core/agent/wind-agent/src/domain/turn_state.rs`)
  từ chối intent khi turn đã terminal; repository chỉ CAS và mọi terminal event chỉ
  được emit khi `TransitionResult.changed == true`.

Test xác nhận: sau khi cancel, `finish_state(Completed)` và `ModelRequestRepository::complete`
đều trả `false`; trạng thái turn/request vẫn `CANCELLED`; không có event `turn.completed`
hay `model.request.completed`; có `turn.cancelled`.

## 2. Mapping 20 invariant production (I01–I20)

Nguồn chốt: `artifacts/g04-stabilization/11-final-verdict.md` (§Production invariants).

| ID | Nội dung | Trạng thái |
|---|---|---|
| I01 | Agent không sở hữu provider API key | PASS |
| I02 | Không bypass gateway khi gateway khả dụng | PASS |
| I03 | Không stitch stream sau commitment | PASS |
| I04 | Provider field được schema validate | PASS |
| I05 | Gateway không thực thi tool | PASS |
| I06 | Tool call invalid không bao giờ được dispatch | PASS |
| I07 | Workspace authority resolve đúng một lần | PASS |
| I08 | Terminal turn không trở lại non-terminal | PASS |
| I09 | Cancellation không thể COMPLETED | PASS |
| I10 | Coding chỉ COMPLETED sau verification PASS | PASS |
| I11 | Transport retry ≠ semantic repair budget | PASS |
| I12 | Không lặp mù side effect của tool | PASS (P00.2 bổ sung race test) |
| I13 | Fragmentation không đổi canonical output | PASS |
| I14 | Missing usage = UNKNOWN, không bịa zero | PASS |
| I15 | Empty/malformed output không thể complete âm thầm | PASS |
| I16 | Reasoning không biến mất qua biến thể field | PASS |
| I17 | `model.response.completed` ≠ `turn.completed` | PASS |
| I18 | Không hardcode benchmark | PASS |
| I19 | Không credential trong log/artifact | PASS |
| I20 | Mọi test production-critical pass | PASS |

## 3. Quy tắc bất biến cho toàn bộ migration

1. Không phase nào được làm giảm số test pass dưới baseline (390 trước P00, 392 từ P00).
2. Protected-file violation tiếp tục bằng 0.
3. Không được xuất hiện architecture debt mới từ P01 trở đi.
4. Chỉ `changed == true` mới publish state-change/terminal event.
5. Authority chuyển state cuối cùng thuộc `core/agent`; adapter chỉ bảo đảm atomic compare-and-set.
6. P15 là phase đầu tiên được phép thay đổi behavior; P00→P13 chỉ move/extract/rename.
