# TASK — desktop/05-router-dashboard

> Format theo `wind_agent_v1.md` mục 38. Agent phải đọc file này trước khi code.

## Task ID

`desktop/05-router-dashboard`

## Branch

`desktop/05-router-dashboard` (worktree `D:\code_ca_nhan\WindAgent-wt-05-router-dash`)

## Base SHA

`460431984dd7b58e31d9ad1197b58bb0e451be8e`
(`feat(desktop): Desktop V1 foundation - frontend, IPC contracts and command namespaces`)

## Goal

Telemetry/dashboard cho Router (`wind_agent_v1.md` mục 14, 35) — metrics, usage, health,
latency, cost, errors, active requests — end to end cho 4 lệnh V1 thuộc nhánh này:

- `router_dashboard_get` (query optional `windowHours`)
- `router_health_get` (không query)
- `router_requests_list` (query optional `RequestQuery`)
- `router_request_get` (query `{ requestId }`)

Các lệnh provider/model/credential (`router_providers_list`, `router_provider_*`,
`router_credential_*`) thuộc `desktop/06-router-provider`, nhánh này giữ nguyên stub.

## Nguồn dữ liệu (quyết định + evidence)

- **Requests/metrics/series/traffic/usage: workspace DB `wind.db`**
  (`<workspace>/.wind/state/wind.db`), đọc bởi **host runtime** qua `runtime.core.storage`
  — cùng nguồn với `usage_get` hiện có (`runtime/wind-runtime/src/facade/models.rs:180-186`,
  `runtime/wind-runtime/src/control/usage.rs:32-51`). Bảng: `model_requests` +
  `model_usage` (migration `migrations/sqlite/0003_model_gateway.sql:6-53`),
  `model_request_attempts` (migration `0015_model_request_attempts.sql:29-93`).
  Agent layer ghi các bảng này ở mọi route, kể cả router-backed
  (`infrastructure/adapters/wind-adapters/src/agent/repository.rs:206-273`).
  Renderer không đọc DB (`apps/desktop-app/src/core.rs:7-8`).
- **Attempt chain:** `model_request_attempts` (workspace). Khi rỗng (router mode tắt sink —
  `runtime/wind-runtime/src/composition/providers.rs:520-548`) đọc `router_attempts` +
  `router_requests` từ router sidecar DB `<workspace>/.wind/router.db`
  (`apps/desktop-app/src/core/host.rs:268-271` đặt `WIND_ROUTER_DB`; nhánh này cũng truyền
  biến đó cho host process tại `host.rs:95-102`).
- **Provider health:** shared `SqliteProviderHealthStore`. Router mode → file
  `<router.db parent>/provider_health.db` (`services/router/wind-router/src/production.rs:535-552`,
  `health_store_path` tại `:935-941`); non-router mode → store của host
  (`composition/providers.rs:501-518`) qua `ModelFacade::provider_health_records`.
- **SQL nằm ở adapter:** `wind-adapters::persistence::router_telemetry`, vì gate
  `tests/architecture/forbidden_imports.rs:30-34` chỉ cho `rusqlite` trong
  `wind-platform`, `wind-adapters`, `wind-router`.

Lý do không dùng HTTP API của router: `GET /v1/model-requests` không trả usage/cost
(`services/router/wind-router/src/http.rs:319-326`, `protocol.rs:294-341`), và không có
read endpoint cho provider health; workspace DB có đủ usage + session.

## Owned files

Rust:

- `core/protocol/wind-protocol/src/control.rs` (4 `ControlMethod` + allowlist field)
- `schemas/control-envelope.schema.json` (enum method mới, khớp generator)
- `infrastructure/adapters/wind-adapters/src/persistence/router_telemetry.rs` (mới: toàn bộ SQL
  read-only + router sidecar DB reader)
- `infrastructure/adapters/wind-adapters/src/persistence/mod.rs` (khai báo module)
- `infrastructure/adapters/wind-adapters/src/providers/health_store.rs` (`updated_at`)
- `infrastructure/adapters/wind-adapters/tests/provider_health_store.rs` (test `updated_at`)
- `services/router/wind-model/src/routing/health/store.rs`
  (`ProviderHealthStore::updated_at` default method)
- `runtime/wind-runtime/src/control/router.rs` + `control/router/tests.rs` (mới)
- `runtime/wind-runtime/src/control/handler.rs` + `control/handler/tests.rs`
  (4 dispatch arm; tests tách khỏi file để giữ <1000 LOC)
- `runtime/wind-runtime/src/control/client.rs` (4 typed method)
- `runtime/wind-runtime/src/control/mod.rs`
- `runtime/wind-runtime/src/composition/runtime_builder.rs`
  (`RuntimeOptions.router_db`, `WindRuntime::router_db()`)
- `runtime/wind-runtime/src/facade/models.rs` (provider health read accessors)
- `runtime/wind-runtime/tests/router_telemetry.rs` (mới: control e2e, seed SQLite)
- `apps/desktop-app/src/core/router_telemetry.rs` (mới: 4 method `AppCore`)
- `apps/desktop-app/src/core.rs` (khai báo module)
- `apps/desktop-app/src/core/host.rs` (host con nhận `WIND_ROUTER_DB`)
- `apps/desktop-app/src/commands/router.rs` (4 stub → thật, arity giữ nguyên)

Frontend (feature `router`):

- `apps/desktop-app/src/features/router/mocks/fixtures.ts` (mới: state/fixture dùng chung 05+06)
- `apps/desktop-app/src/features/router/mocks/index.ts` (chỉ còn handler của 06)
- `apps/desktop-app/src/features/router/mocks/dashboard.ts` (mới: handler 4 lệnh của 05 + ticker)
- `apps/desktop-app/src/features/router/mocks/test-only.ts` (mới: entry test)
- `apps/desktop-app/src/features/router/router.test.tsx` (không phải sửa: test đi qua
  `setupMockBackend()` đã tự đăng ký test-only handler; 112 test xanh)

## Allowed shared files

- `apps/desktop-app/src/test/mocks.ts` — gọi `registerRouterDashboardTestMocks()`.
- `architecture-debt.toml` — cập nhật `wiring_debt` loc của `wind-desktop-app`
  `3952 → 4462` (gate wiring, tolerance 10%).
- `TASK.md`.
- `Cargo.lock` — không đổi (rusqlite đã là dependency của các crate liên quan).

Không file nào khác ngoài owned + allowed.

## Forbidden files

- `apps/desktop-app/src/shared/**`, `src/bindings.ts`, `src/commands.ts`, `src/main.rs`
  (registry đã đăng ký đủ 4 lệnh).
- `apps/desktop-app/src/app/**`, `layouts/**`, `features/<khác>/**`.
- `migrations/sqlite/0001..0016*.sql` (đã release, ADR-012).
- Mọi thứ ngoài worktree.

## Contracts

- IPC: 1 tham số `query` (hoặc không). Query struct Rust `#[serde(rename_all = "camelCase")]`;
  response camelCase theo `shared/types/router.ts` (frozen).
- Control plane payload snake_case:
  - `router_dashboard_get`: optional `window_hours` (u32, clamp 1..=168, default 24).
  - `router_health_get`: không field.
  - `router_requests_list`: optional `provider_id`, `model`, `result`, `session_id`, `limit`
    (default 100, clamp 1..=500).
  - `router_request_get`: required `request_id`.
- `RequestResult` map từ `model_requests.state`: `COMPLETED`→success, `FAILED`→error,
  `CANCELLED`/`INTERRUPTED`→cancelled. State nonterminal không có giá trị trên wire nên bị loại
  khỏi list/detail (xem Known limitations).
- Honesty: field không đo được → `null`, không bao giờ `0`. Registry rỗng hoàn toàn →
  metrics null + series/traffic rỗng để UI render EMPTY.

## Implementation

1. Protocol: 4 method vào `ControlMethod::ALL`/`as_str`/`required_fields`/`optional_fields`;
   schema JSON khớp generator (`schema check` xanh).
2. `wind-adapters::persistence::router_telemetry`: `count_model_requests`,
   `count_active_model_requests`, `window_rows` (julianday window), `list_requests` (filter SQL),
   `request`, `attempts`, `attempt_fallback` + router sidecar reader (`sidecar_attempts`,
   `sidecar_attempt_stats`, `sidecar_request_preview`, `sidecar_provider_health_rows`), mở DB
   sidecar **read-only** với busy timeout.
3. `control/router.rs`: parse/validate query, gọi adapter, assemble thuần →
   JSON camelCase. Metrics 14 field; series bucket giờ (`requests`, `errors` luôn có khi có dữ
   liệu; `tokens`/`cost` chỉ khi có measurement); percentile nearest-rank; TTFT trung bình;
   tokens/sec = output tokens known / tổng duration known; provider/model traffic share.
   Health map 6 state store → 4 state wire (`rate_limited`/`auth_failed`→degraded,
   `circuit_open`/`unavailable`→offline).
4. `client.rs` 4 method; `handler.rs` 4 dispatch arm; `RuntimeOptions.router_db`
   (hoặc env `WIND_ROUTER_DB`) → `WindRuntime::router_db()`.
5. Desktop: `core/router_telemetry.rs` (`ensure_host` + client), `commands/router.rs`
   (arity cũ), `host.rs` truyền `WIND_ROUTER_DB` cho host.
6. Frontend: tách mock 05/06; 4 handler telemetry chỉ đăng ký trong test; sản phẩm rơi xuống
   Tauri IPC. `router.test.tsx` giữ nguyên (đã xanh).
7. Split file để qua gate file-size: `handler/tests.rs`, `router/tests.rs`.

## Tests

- `cargo test -p wind-runtime --test router_telemetry --locked -- --test-threads=1`
  — 9/9 pass (dashboard metrics/series/unknown-never-zero, filters, detail attempts,
  sidecar fallback, health store, window clamp).
- `cargo test -p wind-runtime --lib` — 78/78, gồm 6 unit test assembler + 3 test handler đã tách.
- `cargo test -p wind-adapters --test provider_health_store` — 3/3.
- `cargo test -p wind-model --lib` — 107/107.
- `cargo test -p wind-desktop-app --locked -- --test-threads=1` — 40 pass, 1 ignored
  (p04 live cần API key), ui_contract 5/5.
- `cargo test -p wind-architecture-tests --locked --no-fail-fast -- --test-threads=1` — 19/19.
- `python scripts/generate-capability-catalog.py --check` — pass (20 capabilities).
- `cargo run -p wind-cli -- schema check --dir schemas` — pass (7 artifacts).
- Frontend: `npm run lint` exit 0, `npm run typecheck` exit 0, `npx vitest run` 112/112.
- Full `cargo test -p wind-runtime --locked --no-fail-fast`: 234 pass; 7 fail duy nhất ở
  `delegation_join_production` — **pre-existing, tái hiện y hệt trên base sạch 4604319**
  (đã stash toàn bộ thay đổi và chạy lại; xem Acceptance).

## Acceptance

- 4 lệnh real, không stub; mock telemetry không còn trên production path
  (`app/bootstrap/mocks.ts` không đăng ký handler của 05).
- Dashboard/health/requests/attempts đọc dữ liệu thật; unknown giữ `null`.
- Evidence lệnh (tóm tắt):
  - `cargo check -p wind-runtime -p wind-desktop-app --locked` → Finished, không error.
  - `cargo build -p wind-host -p wind-router --locked` → Finished.
  - `cargo test -p wind-runtime --test router_telemetry ...` → `9 passed; 0 failed`.
  - `cargo test -p wind-desktop-app ...` → `29 + 1 + 5 + 5 passed; 1 ignored`.
  - `cargo test -p wind-architecture-tests ...` → exit 0, 19 test.
  - `npx vitest run` → `12 files / 112 tests passed`.
- Flake xác nhận: `delegation_join_production` fail trên base SHA không có thay đổi
  (cùng assertion `delegation.wait_idle`), nên không tính là regression của nhánh này.

## Known limitations

- `agentId`, `credentialAlias` không có cột trong `model_requests` → luôn `null` ở list/detail
  (UI render "unbound"/"(none)"). Router sidecar attempts có `credential_ref` nên
  `credentialAlias` lấy được khi đọc từ router DB.
- Request nonterminal (đang chạy) không biểu diễn được bằng `RequestResult` của contract nên
  không xuất hiện trong list/detail; `activeRequests` là chỉ báo duy nhất. Detail của một
  request nonterminal trả lỗi `NotFound` ("not a durable terminal request").
- Router mode tắt sink `model_request_attempts`; attempts khi đó đọc `router_attempts`, và
  `fallback` suy từ route đổi model/provider (bảng router không có cột fallback).
- `tokensPerSec` là dẫn xuất aggregate (output tokens / tổng duration của các request có cả
  hai), không phải đo streaming; `null` khi thiếu mẫu.
- `ProviderHealthEntry.latencyMs` luôn `null` (store không lưu latency probe);
  `checkedAt` = `updated_at` của record (SQLite store), fallback `now` cho store in-memory
  (ghi chú trong code).
- Dashboard quét `model_requests` không index thời gian — chấp nhận ở quy mô desktop, có ghi
  chú `ponytail:` trong `router_telemetry.rs`.
- Preview request chỉ có khi router DB tồn tại (payload do router lưu); workspace DB không lưu
  request payload. Preview cap 2000 ký tự.
- `runtime/wind-runtime/src/control/router.rs` giữ dưới ngưỡng gate sau rustfmt (998 LOC,
  ngưỡng `> 1000`); nhãn provider tách thành helper `provider_label` dùng chung cho dashboard
  và health. File handler.rs đã tách test để tránh debt entry.

## Merge prep (2026-10-17)

- `cargo fmt --all` phát hiện drift có sẵn trên `origin/main` (8 file `delegation/*`) và drift
  của nhánh này (13 file, gồm 23 file tổng sau khi format); đã format toàn bộ — gate
  `cargo fmt --all -- --check` xanh. Fmt làm `control/router.rs` từ 1000 lên 1006 LOC nên file
  được nén lại (hoist closure, bind series slice, helper `provider_label`) → 998 LOC, gate
  `file_size` xanh.
- Live check thật: spawn `wind-host.exe`, workspace tạm, seed `wind.db` bằng Python, gọi 4 lệnh
  qua named pipe length-prefixed — dashboard/list/detail/health khớp số liệu seed; DB rỗng trả
  `null`/series rỗng; `WIND_ROUTER_DB` trỏ file chưa tồn tại vẫn đọc workspace DB bình thường.
- Gates xanh tại thời điểm chuẩn bị merge: fmt, build --workspace, architecture tests (kể cả
  file_size), desktop-app (40+1 ignored), adapters health store (3), wind-model lib (107),
  runtime lib (78) + router_telemetry (9), catalog, schema check, schema counts, capability
  coverage, renderer lint/typecheck/vitest (112).
- Pre-existing đỏ trên `origin/main` đã được xử lý trong commit follow-up (yêu cầu trực tiếp
  của user, ngoài scope 05 nhưng không để nợ):
  - `cargo clippy --workspace --all-targets --all-features -D warnings`: xanh. Các lint cũ trải
    trên `wind-agent` (join), `wind-adapters` (persistence delegation/integration, test p21),
    `wind-router` (quota_scope), `wind-runtime` (composition/course/delegation), `apps/desktop`,
    `wind-host` system tests và architecture tests.
  - `delegation_join_production`: 7/7 xanh (122s). Nguyên nhân gốc: (1) join được seed SAU khi
    worker của parent kịp báo `Succeeded -> VERIFYING` nên `ParentJoin::new` (đòi parent RUNNING)
    không bao giờ thành công — nay pump persist dispatch + advance join TRƯỚC khi spawn worker;
    (2) `reconcile` bỏ qua `JoinStep` mà `submit_recorded` trả về nên `Failed` không bao giờ
    durable; (3) join không chốt state in-memory khi Failed/Escalate — thêm
    `Scheduler::fail_verification` (khác `verify(false)`: không đi qua retry budget). 5 lỗi test
    (assert ngược, đọc DB sau khi `drop(dir)`, hai test chờ driver thread không tồn tại, gate
    không mở trước `wait_idle`, race superseded-verdict) đã sửa theo đúng ý định comment.
