# SP-03 — SQLite durability và crash/reopen

Trạng thái: **hoàn thành, 7/7 case pass**. Owner: kỹ sư Rust/storage. Ngày chạy: 2026-09-11.

- Mã: `spikes/SP-03-sqlite/` (workspace `spikes/`, `cargo run --offline -p sp03-sqlite --bin sp03-sqlite`).
- Evidence: `spikes/SP-03-sqlite/evidence/run.json`.
- Máy: Windows 11 25H2 (10.0.26200), non-admin; Intel i7-14650HX; NVMe.
- Phiên bản: `rusqlite 0.31` + `libsqlite3-sys 0.28` bundled SQLite **3.45.0**.

## 1. Câu hỏi cần trả lời

1. State + durable event cùng transaction có còn nguyên sau process crash và reopen?
2. Kill trước commit có để lại partial state, sequence nhảy hoặc khóa mồ côi?
3. Idempotency key (cùng key + payload) có trả receipt cũ; payload khác có bị conflict?
4. Reader đồng thời có bị `database is locked` khi writer commit liên tục?
5. Sequence tăng đơn điệu theo session có được UNIQUE bảo vệ?
6. `synchronous=NORMAL` vs `FULL` khác nhau bao nhiêu về chi phí commit?

## 2. Cách kiểm chứng

Mỗi case dùng DB riêng trong `%TEMP%\windagent-sp03-*`. Crash được tạo bằng tiến
trình con `sp03-crash-writer` in marker rồi `abort()` không cleanup:

| Case | Thao tác | Kết quả đo |
|---|---|---|
| T1 | commit session+event, đóng, reopen | 1 session, 1 event, committed_version=1 |
| T2 | `BEGIN IMMEDIATE` + insert, abort trước commit, reopen | integrity=ok, 0 session/event, insert lại được (không khóa mồ côi) |
| T3 | insert + commit, abort ngay sau commit, reopen | integrity=ok, 1 session/event; insert trùng sequence bị UNIQUE chặn |
| T4 | cùng scope/key: payload giống (replay) và khác (conflict); scope khác | replay=true, conflict bị chặn, scope tách biệt, tổng receipt=2 |
| T5 | reader thread đọc liên tục trong khi writer commit 50 transaction | 1018 lượt đọc, 0 lỗi locked |
| T6 | 50 event sequence 1..50 | min=1 max=50 count=distinct=50, trùng bị chặn |
| T7 | 200 transaction với NORMAL và FULL | NORMAL=10 ms, FULL=76 ms (7.6x) |

Cấu hình: `journal_mode=WAL`, `foreign_keys=ON`, `busy_timeout=5000`, transaction
ngắn (`BEGIN IMMEDIATE` → insert → `COMMIT`), không giữ transaction qua thời gian chờ model/tool.

## 3. Kết luận

1. **Atomicity state+event trong một transaction khả thi và giữ được qua process crash** (T1–T3, integrity=ok). Đây là cơ sở cho ADR-003.
2. **Không có partial commit hoặc sequence gap** khi kill trước commit; WAL tự loại bỏ frame chưa commit khi reopen (T2).
3. **Idempotency đọc-trước-ghi trong cùng transaction** thỏa yêu cầu UC-10: replay trả receipt cũ, payload khác conflict (T4).
4. **Một writer + nhiều reader** hoạt động trên WAL, không cần retry logic phức tạp khi `busy_timeout` được đặt (T5).
5. `NORMAL` rẻ hơn `FULL` ~7.6x trên máy này; `NORMAL` chỉ bảo vệ process crash. **Power-loss chưa được kiểm chứng**; nếu sản phẩm yêu cầu bảo toàn khi mất điện, phải có profile `FULL` cấu hình được và yêu cầu riêng (UPS/test), không được mặc định coi NORMAL là đủ.

## 4. Giới hạn và việc còn lại

- Chưa test: mất điện thật, đĩa hỏng, fsync semantics khi volume là network share/DEV drive.
- Chưa test: multi-process writer contention (mô hình một writer/storage root là chủ ý của ADR-004).
- Chưa test: migration nâng cấp schema từ fixture cũ (G01/G02 sẽ làm).
- Chưa đo: DB lớn, checkpoint/autocheckpoint tuning, page_size, mmap.

## 5. Ảnh hưởng ADR

- ADR-003 (state/event/idempotency): chốt transaction chứa mutation + event + receipt; replay theo receipt; sequence UNIQUE theo session.
- ADR-004 (durability/writer): chốt `WAL + synchronous=NORMAL + busy_timeout` mặc định cho MVP; `FULL` là profile tùy chọn có tài liệu; một writer/storage root.
- ADR-005 (artifact): metadata commit sau rename vẫn có thể orphan; cần scanner (xem SP-04).

## 6. Cách chạy lại

```powershell
cd spikes
cargo run --offline -p sp03-sqlite --bin sp03-sqlite
```

Script trả mã thoát khác 0 nếu bất kỳ case nào fail; evidence ghi đè `spikes/SP-03-sqlite/evidence/run.json`.
