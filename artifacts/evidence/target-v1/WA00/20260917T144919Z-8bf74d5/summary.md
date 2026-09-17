# WA00.P1 — Evidence summary

- Run: `20260917T144919Z-8bf74d5` — revision `8bf74d5a8f27dc57aa2b7ba1057a008e1f420bd9` (main, dirty).
- Kết quả: P1.T1–T4 **PASS** (survey tài liệu/metadata/graph); baseline build/test **NOT_RUN** (WA00.P2).
- Không sửa runtime, không sửa dữ liệu, không chạy migration. Chỉ thêm tài liệu + evidence.

## Phát hiện chính

1. 17 Cargo package, **không feature nào**, 3 binary: `wind` (apps/cli), `wind-router` (service), `wind-crash-helper` (test-only).
2. `tests/architecture/*.rs` được đăng ký qua `[[test]] path` trong `crates/wind-architecture-tests/Cargo.toml` — không phải file rời; nhưng `tests/README.md` trỏ 7 crate đã xóa.
3. `wind.db`: **26 bảng** từ 5 migration (đếm thật) + `schema_versions`; tổng 45 bảng toàn hệ thống kể cả 4 store phụ (provider_health, router, intelligence index, writer lock).
4. Trace coding task đầy đủ; `wind run`/`task`/bare `wind` dùng coding loop, `wind chat` dùng chat turn. Hai route model: gateway in-process (mặc định) và router service (env `WIND_ROUTER_URL/ADDR`).
5. Cạnh tranh cần WA01 chốt: **retry hai tầng** (gateway RetryPolicy + router schedule_retry) và **hai provider health store** (SQLite adapters vs in-memory wind-model); ADR-017 §3.5(4) đã yêu cầu loại bỏ.
6. `tasks`/`agents`/`agent_runs`/`task_attempts` chỉ có writer là fixture `wind debug seed-turn`; `TaskRepository.update_state` không có caller — ghi unknown, không kết luận dead.
7. `wind-router` không có graceful shutdown (grep 0 hit) — cửa sổ crash cho S02/S15.

## Gate P1

| Tiêu chí | Kết quả |
|---|---|
| Mỗi state machine/table group có owner hoặc unknown + cách tìm | PASS (inventory §3; 1 unknown: task/agent tables) |
| Mỗi binary có startup/shutdown path | PASS (inventory §1; router shutdown ghi là finding) |
| Không kết luận "không dùng" do thiếu import | Tuân thủ (update_state ghi unknown kèm cách xác minh) |
| Đầu ra: inventory, contract-map, stale docs, migration-map bản đầu | PASS |

## Artifacts

- `logs/cargo-metadata-nodeps.json` — cargo metadata gốc (no secrets).
- `logs/cargo-targets.txt`, `logs/dependency-edges.txt` — package/targets/edges.
- `logs/migration-tables.txt` — 26 bảng theo file migration.
- `logs/table-writers.txt` — writer mapping.
- `logs/env-vars.txt` — env var names (không giá trị).
- `manifest.json` — hash + test results.
