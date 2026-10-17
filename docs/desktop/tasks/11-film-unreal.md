# TASK — desktop/11-film-unreal

> Format theo `wind_agent_v1.md` mục 38. Agent phải đọc file này trước khi code.

## Task ID

`desktop/11-film-unreal`

## Branch

`desktop/11-film-unreal` (worktree `D:\code_ca_nhan\WindAgent-wt-11-unreal`)

## Base SHA

`6a0a85b` — `feat(desktop/03-film-core): persistent film project and production pipeline`
(worktree 03, base `4604319`). Kế thừa: film schema 0018 + pipeline thật; `film_shooting_get`
trả `engineStatus:"unavailable"` trung thực.

## Goal

`wind_agent_v1.md` §33: Unreal trở thành **production path thật** cho Shooting — launch/open
project, scene selection, character placement, camera, lighting, shot, take, render → result
artifact. Phạm vi branch này là **đường render/take thật tối thiểu**, không phải toàn bộ
cinematic authoring:

- `wind-integration-unreal` có adapter + `ProcessHeadlessRunner` + fixture bridge nhưng
  **không có plugin binary** và **không có entry trong `config/integrations.toml`**, nên
  `IntegrationRuntime::dispatch` không thể chạm tới nó (audit finding; `architecture-debt.toml`
  ghi đúng: "no member depends on it for production").
- Thêm `wind-unreal-plugin` (framed RPC như `wind-blender-plugin` / `wind-capture-plugin`),
  serve tool `unreal.render_shot` qua `ProcessHeadlessRunner` (MRQ commandlet) + discovery
  5.8.x, health phản ánh discovery thật; arm `--synthetic` chỉ dùng cho test (ghi frame bằng
  `FixtureFrameRenderer`, không spawn editor).
- Đăng ký plugin trong `config/integrations.toml`; `scripts/build.ps1` tự ghi sidecar
  `.sha256` (script generic đọc `executable` từ config) → capability AVAILABLE/HEALTHY khi
  engine tồn tại.
- Lệnh mới `film_shooting_render`: kiểm tra engine (typed unavailable nếu thiếu), enqueue job
  bền vững, dispatch qua `IntegrationRuntime` (qua `dispatch_tool` dùng chung với
  `integration_dispatch`, mirror branch 10), rồi ghi take + `stage_artifacts` (kind `render`,
  location = đường dẫn thật) qua `FilmStudio`.
- `film_shooting_get` đọc queue/takes thật từ SQLite + engineStatus từ probe (không hardcode).
- Frontend: ShootingPage bật action render theo từng hàng khi `engineStatus="available"`,
  giữ trung thực unavailable khi không; mock film vẫn test-only.

## Owned files

Rust:

- `migrations/sqlite/0019_film_render.sql` (mới)
- `infrastructure/platform/wind-platform/src/database/migrations.rs` (mới — tách registry khỏi
  `migration.rs`; baseline 1006 LOC là trần chỉ được giảm, xem Known limitations)
- `infrastructure/platform/wind-platform/src/database/migration.rs` (bỏ array, re-export)
- `infrastructure/platform/wind-platform/src/database/mod.rs` (`pub mod migrations;`)
- `infrastructure/adapters/wind-adapters/src/film/render.rs` (mới — `RenderEngineProbe` +
  `RenderEngineStatus` + request/outcome types)
- `infrastructure/adapters/wind-adapters/src/film/render_repository.rs` (mới — `impl
  FilmRepository` cho `render_jobs`/`render_takes`; tách file vì repository.rs 872 LOC)
- `infrastructure/adapters/wind-adapters/src/film/studio.rs` (`with_render_engine`,
  `render_engine`, `render_spec`, `enqueue_render`, `complete_render`, `fail_render`,
  `shooting` thật)
- `infrastructure/adapters/wind-adapters/src/film/mod.rs` (exports)
- `infrastructure/adapters/wind-adapters/tests/film_core.rs` (shooting thật + render job/take)
- `infrastructure/adapters/wind-adapters/tests/delegation_persistence.rs` (kỳ vọng 0019)
- `infrastructure/adapters/wind-adapters/tests/p3_caller_provenance_store.rs` (kỳ vọng 0019)
- `features/film/unreal/wind-integration-unreal/src/tool.rs` (mới — tool definition +
  handshake)
- `features/film/unreal/wind-integration-unreal/src/bin/wind-unreal-plugin.rs` (mới)
- `features/film/unreal/wind-integration-unreal/src/render.rs` (`headless_extra` tách khỏi
  `headless_command`; `ShotRenderArgs` serde)
- `features/film/unreal/wind-integration-unreal/src/lib.rs` (`pub mod tool;` + exports)
- `features/film/unreal/wind-integration-unreal/Cargo.toml` (`[[bin]]`)
- `config/integrations.toml` (entry `unreal`)
- `runtime/wind-runtime/Cargo.toml` (wind-integration-unreal thành production dependency —
  policy `wind-runtime` đã cho phép, `apps/cli/src/deps.rs:323`)
- `runtime/wind-runtime/src/control/render_engine.rs` (mới — `UnrealEngineProbe` thật)
- `runtime/wind-runtime/src/control/mod.rs` (`mod render_engine;`)
- `runtime/wind-runtime/src/control/film.rs` (route `FilmShootingRender`; `shooting_get` không
  đổi vì probe nằm trong studio)
- `runtime/wind-runtime/src/control/integration.rs` (tách `dispatch_tool` + `integration_error`
  dùng chung — port cơ học từ branch 10 `0d5af3b`)
- `runtime/wind-runtime/src/control/handler.rs` (arm mới + truyền runtime; construct
  `FilmStudio::with_render_engine`)
- `runtime/wind-runtime/src/control/client/film.rs` (`film_shooting_render` typed)
- `core/protocol/wind-protocol/src/control.rs` (`FilmShootingRender`; ALL 48 → 49; mutating;
  required fields)
- `schemas/control-envelope.schema.json` (regenerate)
- `runtime/wind-runtime/tests/film_control.rs` (e2e unavailable + synthetic plugin e2e)

Desktop app + frontend:

- `apps/desktop-app/src/core/film.rs` (`RenderShotQuery` + `film_shooting_render`)
- `apps/desktop-app/src/core.rs`, `src/lib.rs` (re-export query)
- `apps/desktop-app/src/commands/film.rs` (Tauri command)
- `apps/desktop-app/src/main.rs` (registry)
- `apps/desktop-app/src/bindings.ts` (CommandMap/CommandArgs/CommandResults)
- `apps/desktop-app/src/commands.ts` (RENDERER_COMMANDS)
- `apps/desktop-app/src/shared/types/film-shooting.ts` (mới — query type; theo tiền lệ branch
  10 thêm `shared/types/recording.ts`; `shared/types/film.ts` vẫn đóng băng)
- `apps/desktop-app/src/features/film/pages/ShootingPage.tsx`
- `apps/desktop-app/src/features/film/mocks/production.ts` (handler render + công tắc
  available test-only)
- `apps/desktop-app/src/features/film/production.test.tsx`

## Allowed shared files

- `apps/desktop-app/src/bindings.ts`, `src/commands.ts`, `src/main.rs`, `src/core.rs`,
  `src/lib.rs` — hợp đồng UI bắt buộc, theo đúng cơ chế branch 10 đã dùng.
- `architecture-debt.toml` (entry `wind-integration-unreal` + `migration.rs`).
- `Cargo.lock` (chỉ khi `cargo` thật sự đổi; dự kiến không).
- `TASK.md`.

Không file nào khác.

## Forbidden files

- `migrations/sqlite/0001..0018*.sql` (đã release, immutable — ADR-012).
- `apps/desktop-app/src/shared/types/film.ts` (đóng băng).
- `apps/desktop-app/src/features/<khác>/**`, `layouts/**`, `app/router.tsx`, `styles.css`.
- Mọi thứ ngoài worktree.

## Contracts

- **Command mới**: `film_shooting_render` — một tham số `query` camelCase
  `{ filmId: string; shotId: string }`, trả `ShootingView` (cùng shape `film_shooting_get`).
  Mutating ⇒ cần `idempotency_key` (`ControlMethod::is_mutating`); payload snake_case
  `film_id`, `shot_id`.
- Tool plugin: `unreal.render_shot` v1, resource kind `file` `{{output_dir}}` Exclusive
  (mapped bởi `grants_for`), `EffectClass::LongRunning`, verify `ArtifactReopen`.
- Queue/takes persist: `render_jobs.state` ∈ `queued|rendering|done|failed` (khớp TS union),
  `render_takes.take_number` bắt đầu 1, unique theo `(film_id, shot_id, take_number)`.
- `stage_artifacts.kind='render'`, `location` là **đường dẫn thật** của thư mục frame do plugin
  báo về (không còn URI logic cho render).
- Engine status: `available` chỉ khi discovery thấy engine 5.8.x **và** resolve được `.uproject`
  (env `WIND_UNREAL_PROJECT` hoặc scan workspace depth ≤ 3); còn lại `unavailable` + message
  discovery thật. Không spawn editor trong test.

## Implementation

### Migration 0019 (và lý do số)

`0018_film_core.sql` đã nằm trong base (branch 03), nên số kế tiếp trong branch này là **0019**
(brief ghi 0018 là giả định trước khi 03 dùng; `0017` thuộc branch 02, không có trong base).
Integration branch renumber khi merge nếu cần.

Registry `MIGRATIONS` được **tách sang `database/migrations.rs`** vì `migration.rs` đã 1006 LOC
và `architecture-debt.toml` ghi rõ baseline 1006 là trần chỉ được giảm: thêm entry vào chính
file đó là gate đỏ. `migration.rs` re-export `MIGRATIONS` để public API không đổi.

Hai bảng:

- `render_jobs`: một hàng cho mỗi lần enqueue; state machine queued → done/failed; error giữ
  nguyên văn lỗi dispatch (bounded).
- `render_takes`: take thật sinh từ render thành công; `artifact_id` trỏ row `stage_artifacts`.

### Engine probe (hexagonal)

`wind-adapters::film::RenderEngineProbe` là port; `FilmStudio::with_render_engine` nhận probe.
Mặc định `FilmStudio::new` dùng `UnwiredRenderEngine` (unavailable, message nêu
`desktop/11-film-unreal`) để mọi test adapters cũ vẫn trung thực. Runtime cung cấp
`UnrealEngineProbe` thật (discovery + resolve project), test runtime inject probe giả qua
`RuntimeControl::new_with_render_engine`.

### Plugin

`wind-unreal-plugin` theo đúng khuôn `wind-blender-plugin`:

- handshake line (version/protocol/capabilities/identity), `describe` trả handshake +
  `tool::tool_definitions()`;
- `health` = discovery thật (Found ⇒ Healthy kèm version/path; Locked/Absent ⇒ Unavailable kèm
  message);
- `invoke unreal.render_shot`: engine gate trước (CAPABILITY_UNAVAILABLE), parse
  `ShotRenderArgs`, build `ShotRenderPlan`, chạy `ProcessHeadlessRunner` (MRQ) rồi **kiểm tra
  frame tồn tại trên đĩa** — exit 0 nhưng thiếu frame là verification Failed;
- `reconcile`: đọc frame trên đĩa, không chạy lại effect;
- arm `--synthetic` (test-only): `resume_shot_render` + `FixtureFrameRenderer` ghi PNG
  placeholder; không spawn gì.

### Control

`control/film.rs::dispatch` nhận thêm `runtime` + `generation` (mirror `control/recording.rs`).
`shooting_render`:

1. probe engine; unavailable ⇒ `CapabilityUnsupported` (không ghi gì).
2. `studio.render_spec` (validate film/shot, tính frame range từ duration × fps, parse
   resolution) + `enqueue_render`.
3. `dispatch_tool("unreal.render_shot", ...)` với `output_dir =
   <workspace>/renders/film/<film_id>/<shot_id>` (không dùng `.wind` — security
   policy đánh dấu `.wind` là sensitive, không bao giờ ghi được).
4. Thành công ⇒ `complete_render` (job done, take, stage artifact, shot take_count/status/
   render_url). Thất bại ⇒ `fail_render` (job failed + error) rồi trả lỗi typed.
5. Trả `ShootingView` sau mutation.

`dispatch_tool`/`integration_error` được tách trong `control/integration.rs` (cơ học từ branch
10) để `film_shooting_render` dùng đúng một đường dispatch với `integration_dispatch`.

## Tests

- `wind-integration-unreal` (unit, `--bins`): tool definitions conformant; synthetic render
  ghi đủ frame + verification Satisfied; thiếu engine ⇒ CAPABILITY_UNAVAILABLE; reconcile đọc
  frame; handshake health phản ánh discovery.
- `wind-adapters/tests/film_core.rs`: enqueue → complete → take + artifact + shot update;
  fail_render giữ job failed; probe giả available/unavailable; queue/takes đọc lại từ storage
  mới (durable).
- `wind-runtime/tests/film_control.rs`: e2e control plane — (a) unavailable path với probe
  giả absent + plugin thiếu ⇒ typed `CapabilityUnsupported`, không có row nào; (b) e2e với
  plugin binary thật arm `--synthetic` (skip nếu chưa build): dispatch → take + artifact đọc
  qua `film_shooting_get`; (c) idempotency replay không dispatch lần hai.
- `cargo test -p wind-desktop-app --locked -- --test-threads=1` (ui_contract reconcile).
- Frontend `production.test.tsx`: unavailable giữ action disabled; available (mock switch) bật
  nút render hàng queue, click gọi command và view cập nhật.

## Acceptance

- `cargo check -p wind-desktop-app -p wind-runtime -p wind-host -p wind-integration-unreal
  --locked` xanh.
- `cargo test -p wind-architecture-tests --locked --no-fail-fast -- --test-threads=1` 19 pass.
- `cargo test -p wind-desktop-app --locked -- --test-threads=1` xanh (ui_contract 5).
- `python scripts/generate-capability-catalog.py --check` xanh (không đổi manifest).
- `npx vitest run` + `npm run typecheck` xanh.
- Schema regenerate + check.

## Known limitations

- **Unreal editor thật không chạy được trong CI** (không có UE 5.8, không có GPU/MRQ). Vì vậy:
  e2e đường render chạy plugin thật ở arm `--synthetic` (skip nếu binary chưa build); nhánh
  `ProcessHeadlessRunner` thật chỉ được chứng minh bằng unit test discovery (fixture engine
  PE do chính test build, đã có từ WP11) — không có bằng chứng render MRQ thật trong repo.
- `film_shooting_render` là **đồng bộ**: dispatch chạy trong request (MRQ có thể lâu). Chưa có
  worker nền/queue consumer; `state='rendering'` chưa từng được set (không có producer).
  Khi cần render dài, tách worker như branch 10 đã ghi chú.
- Chỉ tool `unreal.render_shot` được plugin serve. Các tool WA07 (`inspect_world`,
  `import_asset`, ...) vẫn chỉ có adapter in-process + fixture bridge; không dispatch qua
  plugin được (không có bridge production tới editor sống). Đây là giới hạn thật, không giả.
- Project resolution: `WIND_UNREAL_PROJECT` env hoặc scan `.uproject` trong workspace depth ≤ 3.
  Chưa có lệnh chọn/launch project riêng (§33 "launch/open project" ở mức resolution này).
- `stage_artifacts` của render chỉ ghi khi pipeline còn stage key `shooting`; nếu người dùng đã
  xoá stage đó, take vẫn ghi nhưng artifact bị bỏ qua (trung thực, không tạo FK giả).
- Migration 0019 phải tách registry (`database/migrations.rs`); entry `migration.rs` trong
  `architecture-debt.toml` được cập nhật reason + baseline giữ nguyên trần.
- `wind-integration-unreal` từ dev-dep thành production dep của wind-runtime (đúng policy đã
  khai ở `apps/cli/src/deps.rs:323`); entry `wiring_debt` được cập nhật vì crate giờ vừa có
  binary root vừa có production caller.

## Trạng thái lệnh (REAL/PARTIAL)

| Lệnh | Trạng thái | Bằng chứng |
|---|---|---|
| `film_shooting_get` | REAL | `studio.rs:488` — engine status từ probe (`render_engine.rs:45`), queue/takes đọc `render_jobs`/`render_takes` từ SQLite |
| `film_shooting_render` | REAL | `control/film.rs:229` — engine check → `enqueue_render` (`studio.rs:555`) → `dispatch_tool` tool `unreal.render_shot` (`tool.rs:23`) → `complete_render` (`studio.rs:585`) ghi take + `stage_artifacts` |
| 17 lệnh film còn lại | REAL (không đổi) | desktop/03 giữ nguyên |

Đường dispatch: `config/integrations.toml:49-56` (entry `unreal`, executable
`target/debug/wind-unreal-plugin.exe`) → `IntegrationRuntime::dispatch` (đã có từ P03) →
plugin `wind-unreal-plugin` (`src/bin/wind-unreal-plugin.rs:209` render, `:305` reconcile) →
`ProcessHeadlessRunner` (MRQ) hoặc arm `--synthetic` (test-only). Sidecar `.sha256` do
`scripts/write-digest-sidecars.ps1` sinh từ chính entry này (đã chạy thật, 1 pinned).

## Kết quả gate (chạy thật, không commit)

| Gate | Kết quả |
|---|---|
| `cargo check -p wind-desktop-app -p wind-runtime -p wind-host -p wind-integration-unreal --locked` | PASS |
| `cargo test -p wind-integration-unreal --locked -- --test-threads=1` | PASS — 35 lib + 6 bin (synthetic render/resume/refusal/reconcile) |
| `cargo test -p wind-adapters --test film_core --locked` | PASS — 13/13 (3 test render mới) |
| `cargo test -p wind-adapters --test delegation_persistence --test p3_caller_provenance_store` | PASS — 15 + 7 (kỳ vọng 0019) |
| `cargo test -p wind-platform --test migrations` | PASS — 7/7 |
| `cargo test -p wind-protocol --locked` | PASS — 30 |
| `cargo test -p wind-runtime --test film_control --locked -- --test-threads=1` | PASS — 7/7 (e2e plugin thật arm `--synthetic`, sidecar pin, take + artifact + frame trên đĩa; plugin-missing path) |
| `cargo test -p wind-runtime --locked --lib --test control_plane --test durable_runtime --test p3_1...` | PASS — 74 + 11 + 18 + 4 |
| `cargo test -p wind-desktop-app --locked -- --test-threads=1` | PASS — 29 + p01 1 + p04 5 (+1 ignored) + ui_contract 5 |
| `cargo test -p wind-architecture-tests --locked --no-fail-fast -- --test-threads=1` | PASS — 19/19 |
| `python scripts/generate-capability-catalog.py --check` | PASS — 20 capabilities |
| `cargo run -p wind-cli -- schema generate` + `schema check --dir schemas` | PASS — 7 artifacts |
| `npx vitest run` | PASS — 12 files / 113 tests |
| `npm run typecheck` | PASS |

