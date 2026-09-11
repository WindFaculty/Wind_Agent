# ADR-011 — Bootstrap và deployment cho MVP

- Trạng thái: **accepted**
- Owner: Rust tooling/`wind-app`
- Ngày: 2026-09-11
- Giai đoạn sử dụng: G01/G02/G10
- Nguồn: [G01](../development/phase-01/g01-foundation-and-ci.md), [G02](../development/phase-01/g02-durable-runtime.md)

## 1. Vấn đề

MVP cần một tiến trình CLI local trên Windows, nhưng kiến trúc đích có daemon/API/TUI/Desktop. Phải chốt ai là composition root, ai sở hữu storage root, để không sinh nhiều writer cạnh tranh.

## 2. Ràng buộc

- Một writer/storage root (ADR-004); một active turn/session ở MVP (ADR-002).
- CLI phải chạy được không cần Python (invariant 100, UC-12).
- Path runtime mặc định là `.wind/` cạnh workspace hoặc theo cấu hình, không suy ra quyền từ cwd ngẫu nhiên.

## 3. Quyết định

1. **MVP: CLI embedded runtime** — `wind` (apps/cli) bootstrap `wind-app` in-process: mở storage, chạy recovery, dựng dependency graph, thoát êm.
2. **Một owner/storage root**: `wind-app` là composition root duy nhất; CLI/TUI/Desktop sau này là client gửi command qua runtime/daemon, không mở DB trực tiếp.
3. **Storage root mặc định**: `<workspace>/.wind/` cho CLI local; có thể override bằng config/cờ; từ chối nếu root nằm ngoài workspace trừ khi người dùng cấu hình rõ.
4. **Bootstrap tuần tự**: load config → validate → mở SQLite (WAL) → integrity check → migration → recovery → phục vụ lệnh → shutdown ghi checkpoint.
5. **Daemon (G10)** dùng cùng `wind-app` nhưng sở hữu vòng đời dài; CLI chuyển thành client khi daemon bật. Không chạy hai writer trên cùng storage root; có lock file/lease.
6. **Python là optional subprocess** được Rust spawn; thiếu Python không chặn bootstrap.

## 4. Phương án đã cân nhắc

- **Daemon-first ngay từ G01**: bác bỏ — tăng phạm vi MVP; ADR cho phép chuyển sau.
- **Mỗi client tự mở DB (đọc)**: chỉ cho read-only projection ở G10 sau khi có lease; MVP không làm.
- **Runtime root toàn cục trong %APPDATA%**: cho phép như cấu hình tương lai, nhưng mặc định local `.wind/` để dễ kiểm chứng và tránh quyền ngầm.

## 5. Ảnh hưởng

- G01 tạo `wind-app` bootstrap + CLI `doctor`; G02 thêm recovery.
- G10 chuyển CLI sang client của daemon, giữ nguyên command/event contract.
- Packaging (G13) chỉ cần phát hành binary + config; Python worker đóng gói riêng.

## 6. Invariants liên quan

3, 30, 41, 100.

## 7. Evidence

- [SP-03](../architecture/spikes/SP-03-sqlite-durability.md): mở DB, WAL, recovery sau crash đã chạy thật.
- [SP-05](../architecture/spikes/SP-05-python-ipc.md): runtime spawn worker và vẫn hoạt động khi worker chết (IPC-06/07).

## 8. Điều kiện còn lại

- Chưa có code bootstrap; kiểm chứng thật ở G01/G02.
- Chính sách lock một-writer-cho-mỗi-root cần test ở G02.
