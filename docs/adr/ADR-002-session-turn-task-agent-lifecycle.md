# ADR-002 — Session/turn/task/agent lifecycle

- Trạng thái: **accepted**
- Owner: session runtime + agent runtime + task runtime
- Ngày: 2026-09-11
- Cập nhật FX01: 2026-09-21
- Giai đoạn sử dụng: G02–G04
- Nguồn: [turn execution](../02-turn-execution.md), [agent/task model](../03-agent-and-task-model.md), [G00 §6.1](../development/phase-01/g00-architecture-and-contracts.md)

## 1. Vấn đề

Cần chốt ranh giới hoàn tất logic, thời điểm commit, và quy tắc resume/cancel để không giữ transaction dài hoặc mở lại terminal state sai.

## 2. Ràng buộc

- Invariants 3–6: session là durable boundary; turn là atomic conversational boundary; task là đơn vị công việc; agent là actor không phải persistence authority.
- Invariant 58: task chỉ COMPLETED sau verification PASS.
- Một active turn/session ở MVP; đa agent ở G07.

## 3. Quyết định

1. **Turn là ranh giới hoàn tất logic**; mỗi bước chuyển dùng transaction ngắn, không giữ SQLite transaction khi chờ model/tool/approval/Python.
2. **State machine** (chi tiết transition ở [lifecycle-contracts](../architecture/lifecycle-contracts.md)):
   - Session: CREATED, ACTIVE, PAUSED, COMPLETED, CANCELLED, FAILED; `archived_at` là thuộc tính riêng, archive không xóa dữ liệu.
   - Turn: CREATED, RUNNING, COMPLETED, CANCELLED, FAILED; `execution_phase`: WAITING_MODEL, WAITING_TOOL, WAITING_APPROVAL, VERIFYING, PAUSED, RECOVERY_HOLD.
   - Task: PENDING, QUEUED, CLAIMED, RUNNING, BLOCKED, READY, WAITING_APPROVAL, WAITING_CHILDREN, VERIFYING, RETRY_PENDING, COMPLETED, FAILED, CANCELLED; COMPLETED bắt buộc qua VERIFYING→PASS.
   - Agent: CREATED/READY/RUNNING/WAITING_MODEL/WAITING_TOOL/WAITING_APPROVAL/WAITING_CHILD/WAITING_INTELLIGENCE/PAUSED/RECOVERING + terminal (COMPLETED/CANCELLED/FAILED).
   - Tool attempt: PREPARED, DISPATCHING, RUNNING + terminal; `effect_status` độc lập biểu diễn UNKNOWN/PARTIAL.
3. **MVP: một turn chưa terminal/session**; submit mới khi turn đang chạy trả conflict (không xếp hàng ngầm rồi chạy song song).
4. **Resume** tiếp tục execution dang dở, không mở lại terminal turn/task/agent; session terminal chỉ đọc hoặc fork sang session mới.
5. **Cancel turn** khác cancel session: cancel turn để session dùng tiếp; cancel session dừng toàn bộ run/tool thuộc sở hữu.
6. Session hoàn thành một turn **không tự** chuyển COMPLETED.
7. `execution_phase` phục vụ hiển thị/recovery; state chính vẫn là bảng riêng.
8. Claim/attempt rõ ràng ngay cả khi chạy đơn (MVP): task có attempt ID, không suy ra từ agent trong bộ nhớ.
9. Control protocol v2 tách receipt chấp nhận (`QUEUED`) khỏi kết quả execution. Acceptance
   tạo turn và control-execution row trong cùng transaction; worker claim bằng generation
   fence, rồi commit terminal result chỉ khi generation còn hiệu lực.
10. Lease hết hạn không cho phép takeover một execution `RUNNING`: process/side effect cũ
    có thể vẫn sống. Restart chuyển trạng thái mơ hồ sang `NEEDS_RECONCILIATION`; chỉ
    `QUEUED` được tự động khởi động lại.
11. Execution terminal không tự đóng session. Đóng session là transition riêng và submit
    sau terminal session bị từ chối.

## 4. Phương án đã cân nhắc

- **Turn không phải ranh giới, commit theo task**: bác bỏ — chat-only không có task, khó recovery.
- **Giữ transaction mở suốt turn**: bác bỏ — writer bị chặn, stream chậm, crash kéo dài WAL.
- **Cho xếp hàng turn mới**: để sau (G07 scheduler); MVP trả conflict để đơn giản và rõ ràng.

## 5. Ảnh hưởng

- G02 cài transition + receipt + event; G04 thêm WAITING_APPROVAL/RECOVERY_HOLD.
- CLI hiển thị state/phase; recovery đọc `execution_phase` để quyết định hành động.

## 6. Invariants liên quan

3, 4, 5, 6, 7, 49, 50, 51, 52, 58, 59.

## 7. Evidence

- [SP-03](../architecture/spikes/SP-03-sqlite-durability.md): state+event cùng transaction, crash trước/sau commit all-or-nothing.
- [SP-02](../architecture/spikes/SP-02-process-tree.md): cancel chủ động và kill-on-close.
- Thiết kế transition chưa implement — kiểm chứng thật ở G02.

## 8. Điều kiện còn lại

- Transition table đầy đủ + invalid transition tests ở G02.
- Chính sách queue/conflict khi có nhiều submit cần test UC-01 liên quan.
