# Local Decision Model — capability contract (Desktop V1)

`wind_agent_v1.md` mục 15 và 26. Đây **không phải** Router provider và không
phải main reasoning LLM: model local ra quyết định nhanh (tool, browser,
desktop, UI, classification); cloud LLM giữ phần suy luận chính.

Engine **chưa khóa**: `desktop/14` benchmark llama.cpp vs Rust/CUDA, `desktop/15`
implement engine thắng. Vì vậy crate `wind-decision` chỉ định nghĩa contract,
không chứa inference.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| Port engine `LocalModelRuntime` (load/unload/decide/probe/telemetry) | `wind-decision/src/ports.rs` |
| DTO đóng băng khớp `shared/types/localDecision.ts` | `wind-decision/src/domain.rs` |
| Vòng đời runtime + fallback + selection + id/telemetry | `wind-decision/src/decision.rs` |
| Double `UnavailableRuntime` / `ScriptedRuntime` | `wind-decision/src/runtimes.rs` |
| Bảng SQLite + repository trace | `infrastructure/adapters/wind-adapters/src/persistence/decision.rs` |
| Migration `0018` (trace) | `migrations/sqlite/0018_local_decision_trace.sql`, `wind-platform/src/database/migration.rs` |
| Composition root cấp service cho desktop | `runtime/wind-runtime/src/decision.rs` |
| AppCore + persistence selection (`desktop-app.json`) | `apps/desktop-app/src/core/decision.rs` |
| 8 lệnh `decision_*` | `apps/desktop-app/src/commands/local_decision.rs` |
| Fixtures UI (test-only) | `apps/desktop-app/src/features/local-decision/mocks/test-only.ts` |

## Authority

- `wind-decision` sở hữu contract engine và vòng đời quyết định; không import
  SQLite/HTTP/process/platform (leaf crate).
- `wind-adapters` sở hữu SQL duy nhất cho trace; `wind-runtime` là composition
  root duy nhất được biết cả hai.
- App chỉ tiêu thụ `LocalDecisionService`; renderer không bao giờ thấy DB.
- Benchmark runs (bảng `decision_benchmarks`) chưa tồn tại — `desktop/14` sở hữu.
