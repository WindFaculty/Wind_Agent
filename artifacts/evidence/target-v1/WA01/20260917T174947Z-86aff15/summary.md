# WA01 B01 — exec spawn flake `CreateProcessW ... (win32 2)` — PASS

Run: `20260917T174947Z-86aff15`. Baseline: `8bf74d5a`. Revision nguồn: `86aff15` + working tree (xem `manifest.json`).

## Root cause

`platform/wind-platform/src/os/windows/sandbox.rs` gọi `CreateAppContainerProfile("WindAgent.Sandbox")` cho **mọi** tiến trình `wind.exe`, dù profile đã tồn tại. Thực nghiệm với `WIND_PROCESS_TRACE`:

- 153 tiến trình nhận `created=0x800700b7` (ERROR_ALREADY_EXISTS) + 3 tiến trình `0x8000ffff` (E_UNEXPECTED), sau đó `Derive` luôn `0x0`.
- Khi nhiều tiến trình cùng chạm profile, `CreateProcessW` của tiến trình đang launch trả `win32 2` (ERROR_FILE_NOT_FOUND) cho `C:\Windows\System32\cmd.EXE` (file tồn tại, `GetFileAttributesW` từ tiến trình cha thành công).
- Retry ngay lập tức vẫn `win32 2`; retry sau 100ms thành công ở 2/5 trường hợp ghi nhận — sự kiện transient gắn với thao tác lên profile, không phải đường dẫn hay ACL.

`DeriveAppContainerSidFromAppContainerName` trả SID cho cả profile chưa đăng ký (kiểm chứng bằng probe), nên derive-first đơn thuần không đủ; cần kiểm tra đăng ký trước khi bỏ qua create.

## Fix

1. Derive SID trước (không tạo gì).
2. `GetAppContainerFolderPath`: profile chưa đăng ký trả `0x80070002` (ERROR_FILE_NOT_FOUND) → chỉ khi đó mới `CreateAppContainerProfile`; profile đã đăng ký → tái sử dụng, không gọi create (steady state).
3. `ERROR_ALREADY_EXISTS` khi đua first-run → dùng SID đã derive.
4. Ghi nhận `created` và log `tracing::debug!` khi đăng ký lần đầu.

Regression: unit test `existing_profile_is_reused_without_recreation` (wind-platform) và `appcontainer_profile_reuse_survives_concurrent_processes` (12 tiến trình con, wind-adapters).

## Evidence

| Kiểm chứng | Kết quả | Log |
|---|---|---|
| `cargo test -p wind-cli --test p27_coding_ux` ×10 | 10/10 PASS | `logs/p27-stress-10x.log` |
| Stress 8 worker × 15 run p27 | 0/120 fail (trước fix 2/120; WA00 4/80) | `logs/p27-parallel-8x15.log` |
| `cargo test -p wind-platform --lib os::windows::sandbox` | 1/1 PASS | `logs/b01-regression-tests.log` |
| `cargo test -p wind-adapters --test windows_sandbox` | 7/7 PASS | `logs/b01-regression-tests.log` |
| Fault harness `replay-stream` (S09) | PASS | `logs/replay-stream.json` |
| First-run sau `DeleteAppContainerProfile` | PASS (profile đăng ký lại) | `logs/b01-regression-tests.log` |
| `scripts/check.ps1` | PASS (lint/build/test/schema/python/doctor) | `logs/check-b01.log` |

## Unknown còn lại

Cơ chế kernel chính xác khiến việc đăng ký lại profile phá `CreateProcessW` đồng thời chưa có tài liệu Microsoft; fix loại bỏ đường gọi khỏi steady state và giữ first-run path hoạt động. Không nới test, không retry mù.
