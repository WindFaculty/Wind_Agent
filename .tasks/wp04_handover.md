# WP04 Handover — Desktop App Dùng Được Hằng Ngày

- Task: `WP04-DESKTOP-APP-DAILY-USE`
- Baseline commit: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- Date: 20/09/2026 (Asia/Ho_Chi_Minh)
- Status: implemented, `cargo check --workspace` clean, `cargo test` 100% pass

## 1. Key files modified / added

| File | Change |
|---|---|
| `apps/desktop/src/onboarding.rs` | **New.** Flow Onboarding: chọn workspace, probe 8 công cụ (VS Code, Edge, Git, Rust, Python, Blender, Unreal, FFmpeg), cấu hình secret/budget, chọn profile quay 1080p60/1600p60. |
| `apps/desktop/src/deliverable.rs` | **New.** Quản lý và hiển thị deliverable artifact, patch/diff view và kết quả verification từ sandbox. |
| `apps/desktop/src/reconnect.rs` | **New.** Cơ chế Reconnector: đồng bộ snapshot + event cursor khi mất kết nối hoặc UI bị đóng, phát hiện thay đổi host generation. |
| `apps/desktop/src/main.rs` | **New.** Binary entrypoint cho `wind-desktop` app executable kết nối named pipe tới Host. |
| `apps/desktop/src/mission.rs` | Nối `MissionDraft` với `create_task_raw` và forward verification plan sang control plane. |
| `apps/desktop/src/shell.rs` | Bổ sung các lệnh điều khiển Pause/Resume/Cancel/Emergency-Stop và tích hợp Reconnector. |
| `tests/system/wp04_desktop_app.rs` | **New.** Bộ test hệ thống 5 kịch bản kiểm chứng WP04. |

## 2. Test results

Command: `cargo test -p wind-desktop --test wp04_desktop_app --locked`

| Test Name | Result | Time |
|---|---|---|
| `test_desktop_onboarding_and_dependency_detection` | **PASS** | 0.05s |
| `test_desktop_mission_create_and_runs_projection` | **PASS** | 0.15s |
| `test_desktop_controls_pause_resume_cancel` | **PASS** | 0.02s |
| `test_desktop_ui_close_keeps_host_task_alive` | **PASS** | 0.04s |
| `test_desktop_renderer_has_no_plaintext_secrets` | **PASS** | 0.01s |

Toàn bộ 5/5 tests đạt, `cargo check --workspace` sạch, renderer không chứa secret hay direct unrestricted shell API.
