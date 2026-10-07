# Desktop V1 — Baseline Freeze (Phase 0)

Nguồn: `wind_agent_v1.md` mục 18. Ghi nhận trạng thái trước khi thay UI.

**Ngày đo:** 2026-10-07
**HEAD:** `faf47564e6f16fb9b5689ec0779476a355f09ebe` (main)
**Branch:** `desktop/00-foundation` (tạo từ HEAD trên)

## 1. Frontend (`apps/desktop-app`, Vite + React 19 + TS)

| Hạng mục | Kết quả | Evidence |
|---|---|---|
| `npm run typecheck` | PASS | `tsc --noEmit`, không lỗi |
| `npm test` (vitest) | PASS — 7 files / 110 tests | log Phase 0 |
| `npm run build` | PASS | `dist/assets/index-BIn2RNI5.js` 308.95 kB (gzip 91.11 kB), `index-BSuZ66Wx.css` 25.03 kB (gzip 5.48 kB) |

Frontend hiện tại: 8 tab (`setup, mission, tasks, run, agent, router, recording, settings`),
React thuần không router/Tailwind/query, polling `poll_operation`/`poll_run` là đường cập nhật duy nhất,
không dùng Tauri event.

## 2. Rust desktop

| Hạng mục | Kết quả | Evidence |
|---|---|---|
| `cargo check -p wind-desktop-app -p wind-host --locked` | PASS | Finished dev profile |
| `cargo test -p wind-desktop-app --locked -- --test-threads=1` | PASS | 29 unit + 5 `ui_contract` + `p04_desktop_alpha` 5 passed 1 ignored + `p01_desktop_mission` 1 passed |

## 3. Architecture gates (`cargo test -p wind-architecture-tests --locked --no-fail-fast -- --test-threads=1`)

Kết quả: **18 PASS / 1 FAIL — failure có sẵn trên main, không do Phase 0.**

FAIL duy nhất: `production_file_sizes_respect_policy`

```text
services/router/wind-router/src/state.rs grew from baseline 994 to 1356 LOC (ceiling is baseline)
```

Đây là blocker B-24 đã ghi trong `docs/audit/2026-10-06/03-blockers.html` ("trần chỉ được giảm, không được nâng"
— `architecture-debt.toml:82-86` ghi `baseline_loc = 994`, `remove_by_phase = "P15"`).
Foundation gate yêu cầu architecture gates PASS, nên việc tách `state.rs` được xử lý như một
mechanical refactor không đổi hành vi trong `desktop/00-foundation` (ghi chú: nằm ngoài phạm vi
"không sửa backend feature" của Phase 0, được coi là hạ tầng gate).

Các target còn lại PASS: ai_navigation (5), cyclic_dependencies (2), dependency_direction (2),
forbidden_imports (2), module_boundaries (3), public_surface (2), wiring (2).

## 4. Command inventory (baseline)

- Tauri commands đăng ký trong `apps/desktop-app/src/main.rs:469-508`: **38** commands.
- `RENDERER_COMMANDS` 35 + `UNUSED_COMMANDS` 3 (`cancel_execution`, `get_task`, `run_snapshot`)
  trong `apps/desktop-app/src/commands.ts`.
- Gate `apps/desktop-app/tests/ui_contract.rs` ràng buộc `commands.ts`/`bindings.ts` ↔ `main.rs`
  (đăng ký, typed binding, khớp tên tham số snake_case) — phải giữ xanh khi tái cấu trúc.

Phân nhóm theo chức năng:

| Nhóm | Commands |
|---|---|
| App/status | `app_status`, `settings_snapshot`, `diagnostic_export` |
| Onboarding/host | `onboarding`, `set_workspace`, `set_budget`, `set_model`, `set_recording_profile`, `set_privacy_mode`, `save_credential`, `delete_credential`, `write_provider_profile`, `probe_dependencies`, `start_host`, `stop_host` |
| Mission/task/run | `list_tasks`, `get_task`, `complete_task`, `accept_mission`, `poll_operation`, `cancel_operation`, `cancel_execution`, `operation_for_task`, `open_run`, `poll_run`, `run_snapshot`, `apply_control`, `emergency_stop` |
| Integration/grants | `integration_status`, `grants` |
| Router | `router_snapshot`, `router_usage`, `router_save_provider`, `router_remove_provider`, `router_select_provider`, `router_probe`, `router_save_credential`, `router_delete_credential` |

## 5. Screenshots UI hiện tại

- `evidence/desktop-v1/baseline/ui-baseline-window.png` — cửa sổ app (PrintWindow), tab Setup.
- `evidence/desktop-v1/baseline/ui-baseline.png` — toàn màn hình khi app chạy.

Chụp bằng: chạy `npx vite --port 5173` + `target/debug/wind-desktop-app.exe` (debug dùng `devUrl`),
`PrintWindow(hwnd, ..., PW_RENDERFULLCONTENT)`.

## 6. Trạng thái backend liên quan (từ recon, dùng cho các phase sau)

- Agent runtime có thật (`runtime/wind-runtime/src/facade/agents.rs`), control plane 30 methods;
  token delta không qua được process boundary (`NullConsumer` — `control/execution.rs:248`).
- Router service có credential pool/quota/budget/health; chưa có writer production cho `config/router.json`.
- Asset registry toàn cục: **không tồn tại**. Film project/pipeline persistence: **không tồn tại**.
- Capture WGC/WASAPI/FFmpeg có thật nhưng không reachable từ product surface; không có Tauri command dispatch.
- Unreal/Unity/Meshy: adapter thật nhưng không có plugin binary/entry trong `config/integrations.toml`.
  `wind-integration-resolve` (DaVinci) không phải workspace member.
- Settings `budget_usd`/`privacy_mode`/`model` chỉ ghi JSON app, host không đọc (trừ `providers.toml` khi boot).
- Local Decision Model: chưa có gì ngoài spec.
