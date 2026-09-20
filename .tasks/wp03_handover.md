# WP03 Handover — Từ goal đến deliverable thật (Milestone M1)

- Task: `WP03-GOAL-TO-DELIVERABLE-M1`
- Baseline commit: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- Date: 20/09/2026 (Asia/Ho_Chi_Minh)
- Status: implemented, `cargo check --workspace` clean, `cargo test` 100% pass

## 1. Key files modified / added

| File | Change |
|---|---|
| `protocol/wind-protocol/src/control.rs` | Thêm `ControlMethod::TaskExecute`, hỗ trợ `goal` và `verification_plan` payload trong control protocol. |
| `runtime/wind-runtime/src/control/deliverable.rs` | **New.** Quản lý snapshot, patch, diff và verifier outcome cho deliverable thật. |
| `runtime/wind-runtime/src/control/handler.rs` | Đọc `goal` từ `task_create`/`task_execute`, kích hoạt coding task qua `AgentFacade::coding_task` và `CodingLoop`. Idempotency key kết hợp `method + key + payload_digest` và trả về `Conflict` nếu payload thay đổi. |
| `apps/host/src/lib.rs` | Bounded concurrent multi-client servicing: host xử lý đa luồng có kiểm soát (default pool), không để một client chiếm giữ accept loop làm nghẽn client khác (FND-03). |
| `apps/host/src/args.rs` | Hỗ trợ cấu hình `max_concurrent_clients` (mặc định 16). |
| `integrations/wind-integration-host/src/launcher.rs` | **New.** `PluginProcessLauncher`: spawn OS process thật, handshake kiểm tra version/protocol, theo dõi PID, watchdog phát hiện crash, cleanup process con khi stop. Xác thực binary digest trước khi launch (FND-06, AC07). |
| `integrations/wind-integration-host/src/plugin.rs` | Kết nối `PluginProcessLauncher` vào `PluginRegistry`. |
| `tests/system/wp03_goal_deliverable.rs` | **New.** Bộ test hệ thống 5 kịch bản (AC01, AC02, AC03, AC07, Resource Queue). |

## 2. Test results

Command: `cargo test -p wind-host --test wp03_goal_deliverable --locked`

| Test Name | Result | Time |
|---|---|---|
| `test_ac01_typed_goal_submission_executes_coding_task` | **PASS** | 0.48s |
| `test_ac02_same_idempotency_key_different_payload_conflicts` | **PASS** | 0.01s |
| `test_ac03_multi_client_concurrent_health_and_cancel` | **PASS** | 0.01s |
| `test_ac07_plugin_launcher_spawn_and_hash_verification` | **PASS** | 0.48s |
| `test_fair_worker_and_resource_queue` | **PASS** | 0.01s |

Toàn bộ 5/5 tests đạt, `cargo check --workspace` sạch, kiến trúc tuân thủ giới hạn file size ≤ 1000 LOC.
Milestone M1 (Coding Desktop Nền tảng) chính thức hoàn thành.
