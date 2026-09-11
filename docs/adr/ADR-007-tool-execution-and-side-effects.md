# ADR-007 — Tool execution và side effect ledger

- Trạng thái: **accepted có điều kiện** (cơ chế process/sandbox có evidence; ledger/reconcile implement ở G04)
- Owner: tool runtime + policy + approval + sandbox
- Ngày: 2026-09-11
- Giai đoạn sử dụng: G04
- Nguồn: [tool execution](../08-tool-execution.md), [G00 §6.2](../development/phase-01/g00-architecture-and-contracts.md), [G04](../development/phase-01/g04-tools-and-coding-mvp.md)

## 1. Vấn đề

DB transaction không rollback được một lệnh shell hay request đã gửi. Crash giữa dispatch và receipt để lại kết quả không rõ (UNKNOWN). Retry mù có thể nhân bản side effect.

## 2. Ràng buộc

- Invariants 14–19: pipeline quyền bắt buộc; executor chỉ chạy operation đã authorize.
- Invariants 60–64: side effect audited; tool call ID unique; ToolResult tham chiếu đúng một ToolCall; approval gắn operation cụ thể.
- Invariant 77/78: restart không nhân bản side effect; side effect nên có idempotency metadata.

## 3. Quyết định

1. **Operation/attempt ledger** trong SQLite: `tool_calls` (requested), `tool_attempts` (PREPARED → DISPATCHING → RUNNING → terminal), `effect_status` độc lập (`NONE | COMMITTED | PARTIAL | UNKNOWN`).
2. **Persist trước dispatch**: ghi attempt DISPATCHING + operation hash trước khi gọi executor; chỉ sau đó mới thực thi.
3. **Receipt sau thực thi**: lưu kết quả/effect status trong transaction mới; result tham chiếu call/attempt ID.
4. **UNKNOWN cần reconcile**: sau crash, attempt ở DISPATCHING/RUNNING chuyển RECOVERY_HOLD; không retry tự động trừ khi operation chứng minh idempotent (có idempotency key ở endpoint) hoặc người dùng/agent quyết định sau khi kiểm tra.
5. **Pipeline duy nhất**: validate schema → workspace check → policy allow/ask/deny → approval nếu cần → sandbox → execute → normalize → persist result/artifact → audit. DENY/denied/expired dừng trước executor.
6. **Approval gắn operation**: operation hash + principal + workspace + scope + expiry + decision version; input/quyền đổi phải đánh giá lại; token không dùng cho thao tác khác.
7. **Cancel/timeout**: gọi `TerminateJobObject` cho run (SP-02); effect status `PARTIAL` hoặc `UNKNOWN` nếu không xác minh được.
8. **Git commit/branch/worktree** đi cùng pipeline; chỉ bật khi có test và quyền cụ thể.
9. **Precondition cho edit/patch**: hash/version file phải khớp trước khi ghi (UC-09), nếu không trả `PRECONDITION_MISMATCH`.

## 4. Phương án đã cân nhắc

- **Gọi executor rồi mới ghi ledger**: bác bỏ — crash trước ghi để lại side effect vô chủ.
- **Retry tự động mọi UNKNOWN**: bác bỏ — nguy hiểm với side effect không idempotent.
- **Rollback bằng transaction DB**: bác bỏ — không rollback được thế giới bên ngoài.

## 5. Ảnh hưởng

- G04 cài registry + pipeline + ledger + approval + sandbox profiles.
- Recovery G02 phát hiện attempt dở; G04 xử lý.
- Audit event cho mọi dispatch/deny/approval.

## 6. Invariants liên quan

14, 15, 16, 17, 18, 19, 58, 59, 60, 61, 62, 63, 64, 72, 77, 78, 91, 92, 93.

## 7. Evidence

- [SP-02](../architecture/spikes/SP-02-process-tree.md): job per run, TerminateJobObject, kill-on-close, hai run độc lập — cơ chế cleanup khi cancel/timeout.
- [SP-01](../architecture/spikes/SP-01-windows-sandbox.md): profile OS cho filesystem/network.
- [SP-04](../architecture/spikes/SP-04-artifact-atomic-write.md): artifact output commit an toàn.
- Ledger/approval/reconcile chưa implement — kiểm chứng UC-04/05/06/07/09/10 ở G04.

## 8. Điều kiện còn lại

- Chưa test crash sau side effect trước receipt trên operation thật (C6 trong `fixtures/crash/points.md`) — G04 bắt buộc.
- Chưa có idempotency metadata cho shell/git; cần inventory operation nào an toàn retry.
