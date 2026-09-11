# ADR-012 — Schema và migration lifecycle

- Trạng thái: **accepted có điều kiện** (nguồn schema chốt; migration runner implement G01/G02)
- Owner: storage + domain/contracts
- Ngày: 2026-09-11
- Giai đoạn sử dụng: G01–G04
- Nguồn: [storage model](../04-storage-model.md), [G01 §4](../development/phase-01/g01-foundation-and-ci.md), [G02 §4](../development/phase-01/g02-durable-runtime.md)

## 1. Vấn đề

Schema SQLite thay đổi qua nhiều giai đoạn. Cần một nguồn schema duy nhất, migration bất biến sau phát hành, và CI phát hiện lệch schema.

## 2. Ràng buộc

- Invariant 30 (SQLite authoritative) + 88 (SQLite không rò vào domain).
- G01: schema generation lặp lại không tạo diff trong CI.
- G02: nâng cấp schema từ phiên bản fixture trước đó phải thành công.

## 3. Quyết định

1. **Một nguồn schema**: định nghĩa bảng/cột/index trong `migrations/sqlite/NNNN_*.sql` (đánh số tăng dần); `wind-domain`/`wind-contracts` giữ kiểu dữ liệu logic, không SQL.
2. **Migration bất biến sau phát hành**: file đã phát hành không sửa; thay đổi mới thêm file mới. Không sửa migration cũ kể cả khi chưa có người dùng thật ngoài dev — trừ khi đánh dấu rõ trong PR.
3. **Bảng `schema_versions`** lưu version đã áp dụng; runner idempotent, chạy trong transaction; migration lỗi → dừng bootstrap, không tiếp tục.
4. **Schema MVP** (thứ tự dự kiến): principals/workspaces/repositories → sessions/turns → command_receipts/events → tasks/task_attempts → agents/agent_runs → tool_calls/tool_results/approvals → artifact_metadata → model_requests/model_usage → leases/checkpoints → schema_versions. Các bảng memory/skill/plugin/mcp để G06/G09.
5. **Ràng buộc**: `UNIQUE(session_id, sequence)` cho events; `PRIMARY KEY(scope, idempotency_key)` cho receipts; foreign keys bật; index theo khóa truy vấn chính.
6. **CI**: sinh schema SQL từ migration head và so sánh (hoặc chạy migrate trên DB trắng), phát hiện diff; test migrate từ DB fixture version cũ.
7. **Không SQL trực tiếp ngoài `wind-storage`**; repository là nơi duy nhất biết schema.

## 4. Phương án đã cân nhắc

- **ORM auto-migrate**: bác bỏ — khó kiểm soát transaction và invariant; ưu tiên SQL tường minh.
- **Một file schema.sql duy nhất**: bác bỏ — không có lịch sử nâng cấp.
- **Cho phép sửa migration cũ khi chưa release**: hạn chế; chỉ khi chưa có dữ liệu ngoài dev và ghi chú.

## 5. Ảnh hưởng

- G01 tạo migration runner skeleton + version table; G02 thêm bảng MVP.
- Test `tests/rust/sqlite/` kiểm migrate/rollback/foreign keys.
- `schemaversion` hiển thị trong `doctor`.

## 6. Invariants liên quan

30, 34, 35, 88.

## 7. Evidence

- [SP-03](../architecture/spikes/SP-03-sqlite-durability.md): schema version 1 áp dụng thật (`schema_versions`), foreign keys bật, UNIQUE constraints hoạt động, crash/reopen an toàn.
- Chưa có migration runner/upgrade path — điều kiện còn lại chính của ADR này.

## 8. Điều kiện còn lại

- Migration runner + test nâng cấp từ version fixture (G01/G02).
- Quy trình rollback migration (chỉ forward-only; backup/restore thay rollback) cần chốt ở G02.
