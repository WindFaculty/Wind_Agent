# ADR-004 — SQLite durability và single writer

- Trạng thái: **accepted có điều kiện** (process-crash pass; power-loss cần profile riêng)
- Owner: storage
- Ngày: 2026-09-11
- Giai đoạn sử dụng: G02
- Nguồn: [storage model](../04-storage-model.md), [G00 §4/§6](../development/phase-01/g00-architecture-and-contracts.md)

## 1. Vấn đề

SQLite là authority state. Cần chốt pragma durability, mô hình writer/reader, và phân biệt bảo toàn khi **process crash** với khi **mất điện**.

## 2. Ràng buộc

- Invariants 30, 33, 34, 35: SQLite authoritative; WAL; foreign_keys ON; durable writes transactional.
- Một writer/storage root (ADR-011); transaction ngắn (ADR-002).
- Reader không bị chặn bởi writer.

## 3. Quyết định

1. **Pragma mặc định**: `journal_mode=WAL`, `foreign_keys=ON`, `busy_timeout=5000`, `synchronous=NORMAL`.
2. **Một writer logic** cho mỗi storage root: mọi mutation qua `wind-storage` writer/unit-of-work; nhiều read connection đồng thời.
3. **Transaction ngắn** (`BEGIN IMMEDIATE`), không giữ qua thời gian chờ model/tool/approval/Python.
4. **Profile durability cấu hình được**: `normal` (mặc định, an toàn process crash) và `full` (`synchronous=FULL`, cho yêu cầu chịu mất điện). Không được mặc định coi NORMAL là đủ cho power-loss.
5. **Recovery**: mở DB → `PRAGMA integrity_check` → migration → đọc unfinished state/lease/attempt → phục hồi trước khi nhận command mới.
6. **Backup/restore tối thiểu** (G02): copy DB + WAL an toàn khi đã checkpoint/dừng writer, hoặc dùng `VACUUM INTO`.
7. **Không dùng SQLite làm hàng đợi sự kiện dài hạn**; token delta không durable từng dòng.

## 4. Phương án đã cân nhắc

- **`synchronous=FULL` mặc định**: bác bỏ cho MVP vì chi phí (đo thực tế ~7,6x cho 200 transaction nhỏ); giữ làm tùy chọn.
- **Nhiều writer process**: bác bỏ — dễ deadlock/khó idempotency; dùng một writer logic và lease ở G07.
- **`journal_mode=DELETE`**: bác bỏ — reader bị chặn và crash semantics kém hơn.
- **`:memory:` cho test nhanh**: chỉ dùng cho unit test thuần logic; acceptance dùng file thật.

## 5. Ảnh hưởng

- G02 cài migration runner + writer task + connection pool đọc.
- Observability ghi thời gian transaction; cảnh báo transaction dài.
- Backup script trong `scripts/` (G01/G02).

## 6. Invariants liên quan

30, 33, 34, 35, 71 (recording không ghi authority), 99.

## 7. Evidence

- [SP-03](../architecture/spikes/SP-03-sqlite-durability.md): WAL + foreign_keys + busy_timeout hoạt động; T2/T3 crash trước/sau commit; T5 reader 1018 lượt, 0 lỗi locked; T7 NORMAL 10 ms vs FULL 76 ms cho 200 transaction.
- SQLite 3.45.0 (rusqlite 0.31 bundled) trên Windows 11 25H2.
- Evidence JSON: `spikes/SP-03-sqlite/evidence/run.json`.

## 8. Điều kiện còn lại

- Power-loss/driver/volume (network share, DEV drive) chưa test; cần kịch bản riêng nếu sản phẩm yêu cầu.
- Migration nâng cấp schema từ fixture cũ chưa test (ADR-012).
- Writer contention nhiều process chưa test; G02 xác nhận lock một-writer.
