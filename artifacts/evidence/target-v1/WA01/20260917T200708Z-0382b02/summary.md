# WA01 B07 — Disk space/quota có lý do hữu hạn (S15): FIXED (evidence PASS)

Run: `20260917T200708Z-0382b02`. Revision nguồn: `0382b02` + working tree B07 (xem `manifest.json`, `dirty=true`).
Log targeted + fault harness sinh 2026-09-17T20:07Z; `check-b07.log` chạy lại trên cây cuối 2026-09-18 (exit 0).

## Cơ chế

| Vấn đề | Trước (WA00 C11 / S15) | Sau (B07) |
|---|---|---|
| Hết đĩa khi ghi artifact | Lỗi IO chung, không có admission; **không có test** | Admission `ensure_space` trước khi tạo temp: `required + reserve <= available`, reserve = `storage.min_free_bytes` (mặc định 64 MiB, override được); từ chối trước khi có partial state |
| Hết đĩa khi spill output tool | Lỗi IO chung | Cùng admission (dùng chung floor); map sang `ToolError::InsufficientStorage` → `ErrorCode::StorageError` |
| Race cạn đĩa sau admission | — | Lỗi OS `StorageFull`/`ERROR_DISK_FULL` map thành `ArtifactError::InsufficientSpace` (typed, hữu hạn) |
| Volume không đo được | — | `SpaceProbe::available_bytes = None` → không chặn, không coi là 0/đầy; doctor trả `skip` thay vì healthy |
| Chẩn đoán | — | Doctor thêm `disk_space`: PASS khi ≥ floor, FAIL kèm floor khi thấp hơn |

Port `SpaceProbe` cho phép test deterministic (probe inject); production dùng `GetDiskFreeSpaceExW`. Không có retry policy mới; đây là lỗi hữu hạn, không phải tín hiệu retry.

## Evidence

| Kiểm chứng | Kết quả | Log |
|---|---|---|
| `filesystem::space` unit: `admission_rejects_below_the_floor_and_allows_unknown`, `os_probe_reports_a_real_free_space` | 2/2 PASS | `logs/b07-targeted-suites.log` |
| `wind-adapters --test artifacts`: `full_volume_is_rejected_without_partial_state`, `unmeasurable_volume_is_not_treated_as_full` (+5 cũ) | 7/7 PASS | `logs/b07-targeted-suites.log` |
| `wind-adapters --test tool_pipeline`: `spill_failure_fails_closed_with_a_finite_reason` (+15 cũ) | 16/16 PASS | `logs/b07-targeted-suites.log` |
| `wind-runtime --test app_lifecycle`: `doctor_reports_low_disk_against_the_configured_floor` (+10 cũ) | 11/11 PASS | `logs/b07-targeted-suites.log` |
| `wind-cli --test p22_cli_contract` (doctor JSON/exit code không đổi) | 8/8 PASS | `logs/b07-targeted-suites.log` |
| Fault harness toàn bộ (lost-submit, restart-host, replay-stream, stale-file, router-restart) | 5/5 scenario, 19/19 check PASS | `logs/fault-harness-all.json` |
| `scripts/check.ps1` (rust + deps + schema + python + doctor có `disk_space`) | PASS, exit 0 | `logs/check-b07.log` |

Đối chiếu DoD B07: "Test hết disk/quota trả lý do hữu hạn, artifact/tool không hỏng state" — đạt: từ chối trước temp, lỗi typed hữu hạn, không tạo artifact/operation hỏng; harness không hồi quy.

## Ghi chú

- B07 ban đầu xếp owner WA10 ("phối hợp WA04/WA06"); WA01 đã triển khai cơ chế + test cho artifact/output-spill nên mục này **đóng trong WA01**. Trần quota theo worker/capture (WA04/WA06) vẫn thuộc các phase đó.
- Không đổi schema/migration; rollback = bỏ admission (config `storage.min_free_bytes` có thể nâng/hạ nhưng không tắt qua config — muốn tắt cần revert code).
- `evidence/g00/contracts/run.json` bị đổi timestamp bởi runner python trong `check.ps1` (không thuộc B07).
