# SP-04 — Artifact atomic write và orphan reconciliation

Trạng thái: **hoàn thành, 7/7 case pass**. Owner: kỹ sư Rust/storage. Ngày chạy: 2026-09-11.

- Mã: `spikes/SP-04-artifact/` (`cargo run --offline -p sp04-artifact --bin sp04-artifact`).
- Evidence: `spikes/SP-04-artifact/evidence/run.json`.
- Máy: Windows 11 25H2, non-admin; NTFS NVMe.

## 1. Câu hỏi cần trả lời

1. Commit `temp write → flush/fsync → rename → metadata` có bảo đảm metadata không bao giờ trỏ file chưa finalize?
2. Kill ở từng bước (giữa ghi, trước rename, sau rename trước metadata) để lại gì?
3. Scanner chạy đồng thời có xóa nhầm file đang commit không?
4. Cơ chế nhận biết file mồ côi và chính sách dọn an toàn là gì?

## 2. Cách kiểm chứng

Store giả lập đúng thứ tự commit; crash writer `abort()` không cleanup. Scanner
reconcile dùng hai tín hiệu: **inflight marker** (`<id>.tmp.inflight` chứa pid +
thời điểm) và **grace period** theo mtime.

| Case | Thao tác | Kết quả đo |
|---|---|---|
| T1 | commit thành công | file final tồn tại, hash SHA-256 khớp, 1 metadata, reconcile sạch |
| T2 | abort giữa ghi temp | temp tồn tại, không metadata; trong grace được bảo vệ; sau grace bị xóa |
| T3 | abort sau flush trước rename | temp tồn tại, không metadata; bảo vệ rồi dọn sau grace |
| T4 | abort sau rename trước metadata | file final tồn tại không metadata; bảo vệ rồi **quarantine** (không xóa cứng); ledger ghi resolved_at |
| T5 | scanner grace=0 chạy song song commit chậm 500 ms | marker + pid sống → file được bảo vệ; commit hoàn tất; không quarantine nhầm |
| T6 | kiểm tra toàn bộ metadata sau các case | 0 unresolved, 0 hash mismatch |
| T7 | orphan ledger | 3 hàng orphan có `first_seen_at` + `resolved_at` |

## 3. Kết luận

1. **Thứ tự metadata-cuối cùng** làm bất biến "metadata không trỏ file chưa finalize" luôn đúng kể cả crash ở mọi bước (T1–T4).
2. **Grace theo mtime là không đủ** để bảo vệ file đang commit: một commit chậm hơn grace sẽ bị scanner xóa. Cần **inflight marker + kiểm tra owner còn sống** (pid) — đã chứng minh với grace=0 (T5). Khi crash, marker còn lại với pid đã chết, scanner coi là stale sau grace.
3. **File final mồ côi nên quarantine thay vì xóa cứng** để còn khả năng recovery/audit; temp mồ côi thì xóa sau grace (T4, T7).
4. Orphan ledger có `first_seen_at/resolved_at` đáp ứng yêu cầu audit và reconciliation của G02.

## 4. Giới hạn và việc còn lại

- Chưa test: rename khác volume (không atomic), filesystem không phải NTFS, SMB/network share.
- Chưa test: đĩa đầy giữa ghi, lỗi `MoveFileEx` do antivirus/EPP khóa file, file >4 GB.
- Chưa test: nhiều process cùng commit (mô hình một writer/storage root; G02 xác nhận).
- Chưa test: scanner phân biệt artifact của session đã archive; cần thêm rule ở G02.
- Pid reuse: marker stale có thể trùng pid mới — cần thêm process start time khi triển khai thật (ghi nhận cho G02).

## 5. Ảnh hưởng ADR

- ADR-005 (filesystem artifact): commit order chốt; bắt buộc inflight marker; quarantine cho final orphan; scanner chỉ chạy theo policy grace + owner check.
- ADR-004 (storage writer): artifact metadata commit qua đúng writer/storage root (SQLite transaction ngắn).

## 6. Cách chạy lại

```powershell
cd spikes
cargo run --offline -p sp04-artifact --bin sp04-artifact
```
