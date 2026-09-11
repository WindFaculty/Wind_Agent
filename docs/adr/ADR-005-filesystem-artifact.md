# ADR-005 — Filesystem artifact: commit order và orphan reconciliation

- Trạng thái: **accepted** (SP-04 pass 7/7)
- Owner: `wind-artifacts` + `wind-storage`
- Ngày: 2026-09-11
- Giai đoạn sử dụng: G02
- Nguồn: [storage model](../04-storage-model.md), [G02 §8](../development/phase-01/g02-durable-runtime.md)

## 1. Vấn đề

SQLite giữ metadata, filesystem giữ bytes. Nếu metadata trỏ file chưa finalize thì artifact hỏng; nếu scanner xóa nhầm file đang commit thì mất dữ liệu.

## 2. Ràng buộc

- Invariants 31, 32, 36: filesystem authoritative bytes; SQLite giữ path/hash/size/metadata; write dùng atomic rename.
- G02: orphan scanner chỉ dọn sau thời gian an toàn, không dọn file đang finalize.
- Temp và artifact root cùng volume để rename atomic.

## 3. Quyết định

1. **Thứ tự commit**:
   `write temp → flush + fsync → atomic rename (MoveFileEx/rename) → SQLite transaction insert metadata → commit`.
   Metadata là bước cuối, nên không bao giờ trỏ file chưa finalize.
2. **Inflight marker bắt buộc**: trước khi ghi temp, tạo `<id>.tmp.inflight` chứa `pid` + thời điểm; xóa sau khi metadata commit. Scanner phải kiểm tra owner còn sống, không chỉ mtime grace.
3. **Scanner reconciliation**:
   - Temp mồ côi (không metadata): xóa sau grace **và** chủ sở hữu đã chết.
   - File final mồ côi (rename xong nhưng mất metadata): **quarantine** sau grace để còn recovery/audit, không xóa cứng ngay.
   - Ghi ledger `artifact_orphans(first_seen_at, resolved_at)`.
4. **Hash/size/provenance** lưu trong metadata; verify hash khi đọc bản ghi quan trọng.
5. **Không xóa artifact** khi session archive; archive chỉ đánh dấu.
6. Artifact temp/root nằm trong `.wind/` và **không** nằm trong allowed_paths của tool.

## 4. Phương án đã cân nhắc

- **Metadata trước rename**: bác bỏ — metadata có thể trỏ file chưa tồn tại khi crash.
- **Grace mtime đơn thuần**: bác bỏ — SP-04 chứng minh commit chậm hơn grace bị xóa nhầm.
- **Xóa cứng file final mồ côi**: bác bỏ — mất cơ hội recovery; chọn quarantine.
- **Lưu bytes trong SQLite BLOB**: bác bỏ cho file lớn — phình DB, backup nặng.

## 5. Ảnh hưởng

- G02 cài `atomic_write`, `artifact_store`, scanner; G04 tool output lớn spill ra artifact.
- Backup/restore phải gồm cả file artifact + metadata.
- Pid trong marker cần kèm process start time khi triển khai thật (chống pid reuse) — ghi nhận cho G02.

## 6. Invariants liên quan

31, 32, 36, 37.

## 7. Evidence

- [SP-04](../architecture/spikes/SP-04-artifact-atomic-write.md): T1 happy path hash/trace; T2 mid-write crash; T3 before-rename crash; T4 after-rename crash → quarantine; T5 scanner grace=0 song song commit (inflight marker bảo vệ); T6 metadata luôn resolve; T7 orphan ledger.
- Evidence JSON: `spikes/SP-04-artifact/evidence/run.json`.

## 8. Điều kiện còn lại

- Rename khác volume không atomic — runtime phải kiểm tra cùng volume và từ chối nếu không.
- Chưa test đĩa đầy, EPP/antivirus khóa file, >4 GB, network share.
- Chưa test scanner phân biệt artifact của session archive.
