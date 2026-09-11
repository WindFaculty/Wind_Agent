# ADR-003 — State, durable event và idempotency

- Trạng thái: **accepted** (SP-03 pass 7/7)
- Owner: storage + event runtime
- Ngày: 2026-09-11
- Giai đoạn sử dụng: G02
- Nguồn: [event model](../05-event-model.md), [storage model](../04-storage-model.md), [G00 §6.2](../development/phase-01/g00-architecture-and-contracts.md)

## 1. Vấn đề

Nếu state đổi nhưng event mất (hoặc ngược lại), projection/replay sai. Nếu retry command tạo mutation mới, side effect bị nhân bản. Crash tại mọi điểm phải cho kết quả all-or-nothing.

## 2. Ràng buộc

- Invariants 35, 37, 38, 39, 40, 41: durable writes transactional; idempotency; event append-only; sequence tăng theo session; snapshot derived; recovery không cần Python.
- UC-10: cùng key/cùng payload trả receipt cũ; payload khác conflict; key tách theo principal/workspace.

## 3. Quyết định

1. **Authority table + durable event + command receipt nằm trong cùng một transaction ngắn** (`BEGIN IMMEDIATE → mutation → event → receipt → COMMIT`).
2. **CommandReceipt** lưu `(scope, idempotency_key)` là khóa; scope = principal + workspace (hoặc session khi command thuộc session). Payload hash lưu cùng receipt.
   - Cùng key + cùng payload → trả nguyên receipt, không mutation mới.
   - Cùng key + payload khác → `IDEMPOTENCY_PAYLOAD_MISMATCH` (conflict), không mutation.
   - Key không dùng xuyên principal/workspace.
3. **Event append-only**, có `UNIQUE(session_id, sequence)`; sequence tăng đơn điệu trong session; event có `event_id`, `kind`, `schema_version`, `correlation_id`/`causation_id`, `occurred_at`.
4. **Publish sau commit**; subscriber nhận cursor để đọc bù; event replay chỉ cung cấp dữ liệu, không gọi executor.
5. **Snapshot là derived**: có version/checksum/event cursor; recovery ưu tiên authority state rồi dựng lại projection.
6. **Token delta có thể batch** (không bắt buộc durable từng token); state transition và kết quả đã cam kết phải durable (ADR-008).
7. **Receipt phân biệt accepted vs operation hoàn tất**: command có thể accepted trước khi side effect xong; trạng thái operation nằm ở ledger (ADR-007).

## 4. Phương án đã cân nhắc

- **Event sourcing thuần**: bác bỏ cho MVP — phức tạp, cần projection mọi nơi.
- **Publish trước commit**: bác bỏ — subscriber có thể đọc state chưa commit.
- **Idempotency ở tầng HTTP/CLI**: bác bỏ — phải nằm cùng transaction với mutation.
- **Sequence toàn cục**: bác bỏ — replay theo session cần sequence theo session; ordering liên session dùng occurred_at khi cần.

## 5. Ảnh hưởng

- G02 cài migration + repository + writer; mọi mutation đi qua unit-of-work.
- CLI hiển thị receipt/event cursor; recovery replay để dựng projection.

## 6. Invariants liên quan

30, 35, 37, 38, 39, 40, 41, 99.

## 7. Evidence

- [SP-03](../architecture/spikes/SP-03-sqlite-durability.md): T1 commit/reopen; T2 crash trước commit (0 mutation, integrity ok, không khóa mồ côi); T3 crash sau commit (dữ liệu còn, UNIQUE chặn trùng sequence); T4 idempotency replay/conflict/scope; T5 reader đồng thời 0 lỗi; T6 sequence 1..50 đơn điệu.
- Evidence JSON: `spikes/SP-03-sqlite/evidence/run.json`.

## 8. Điều kiện còn lại

- Power-loss chưa test (xem ADR-004).
- Reconciliation khi receipt thiếu nhưng side effect có thể đã xảy ra thuộc ADR-007 (UNKNOWN), chưa test ở G00.
