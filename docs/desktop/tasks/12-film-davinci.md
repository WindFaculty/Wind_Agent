# TASK — desktop/12-film-davinci

> Format theo `wind_agent_v1.md` mục 38. Agent phải đọc file này trước khi code.

## Task ID

`desktop/12-film-davinci`

## Branch

`desktop/12-film-davinci` (worktree `D:\code_ca_nhan\WindAgent-wt-12-davinci`)

## Base SHA

`6a0a85b` (`feat(desktop/03-film-core): persistent film project and production pipeline`)

## Goal

DaVinci Resolve trở thành production path của stage Edit (`wind_agent_v1.md` §34): API/scripting
trước → timeline operations → render; computer-use chỉ là fallback tường minh; film system **không**
phụ thuộc toạ độ UI.

- Đưa `features/film/resolve/wind-integration-resolve` vào workspace thật (member + capability +
  dependency policy + wiring), chọn dispatch shape **host-side adapter** trong `wind-adapters::film`
  (lý do bên dưới).
- Migration `0019_film_edit.sql`: edit job + timeline submission + transitions/subtitles + color
  status + output location.
- `film_edit_get` không còn hardcoded-unavailable: trả durable state thật, tool status từ probe
  thật (Resolve installed? edition gate? bridge armed?).
- Lệnh mới `film_edit_submit` (một `query: FilmIdQuery`, mutating): dựng timeline từ bảng 03
  (shots có render), chọn làn scripting → in-app → handoff, chạy làn, persist job + output.
- Frontend EditPage: nút submit khi tool available, panel unavailable trung thực khi không;
  mocks test-only thêm handler; `production.test.tsx` phủ available/unavailable/post-completion.

## Bối cảnh branch song song — KHÔNG merge/rebase

Base là tip `desktop/03-film-core`. Các branch sau **không có trong base này**:

- `desktop/04-projects` (projects catalog — đăng ký output vào catalog là integration point).
- `desktop/10-film-recording` (recording).
- `desktop/11-film-unreal` (render/takes thật; Edit đọc `shots.render_url` do branch 11 ghi).
- Migration `0017` (assets) và `0019/0020/0021` của branch khác: branch này dùng **0019**; khi tích
  hợp, migration của các branch phải được **đánh số lại** theo thứ tự merge thật (registry là
  allowlist theo version, không phải sequence — xem `migration.rs`).
- `config/integrations.toml` chỉ có entry `capture`; branch này **không** thêm entry resolve (xem
  “Quyết định dispatch shape”).

## Quyết định dispatch shape (và lý do)

**Host-side adapter trong `wind-adapters::film`**, không phải plugin binary:

1. `film_edit_submit` là control-plane command đồng bộ; nó cần gọi thẳng crate resolve trong
   process host. Plugin binary + `config/integrations.toml` chỉ dành cho dispatch qua
   `IntegrationHost` (tool RPC), đòi thêm adapter SDK, handshake, digest sidecar và một đường
   dispatch thứ hai — không có đường nào trong số đó được lệnh V1 dùng.
2. `wind-integration-resolve` **đã có sẵn** toàn bộ code làn (discovery/edition gate, in-app
   `BridgeClient`, OTIO/EDL interchange). Host-side adapter chỉ bọc nó sau trait `EditBackend`.
3. Wiring gate: `wind-adapters` (production dependency) → resolve reachable từ binary root
   `wind-desktop-app`; không cần `[[wiring_debt]]`, đúng tinh thần “wire it into the composition
   root or drop it”.
4. `src/bin/wind-resolve-bridge.rs` vẫn được build như binary của member (operator arm/probe thủ
   công), nhưng không phải đường dispatch của Edit.

Hệ quả: sửa `apps/cli/src/deps.rs` (khôi phục policy đã bị xoá khi crate rời workspace),
`features/CAPABILITY.toml`, root `Cargo.toml`. `architecture-debt.toml`: xoá entry wiring cũ
(crate không còn trong file vì đã thành reachable — entry cũ đã bị xoá từ 2026-10-04);
`migration.rs` entry bị xoá vì registry được tách sang submodule (xem dưới).

## Owned files

Rust backend:

- `Cargo.toml` (root: thêm member `features/film/resolve/wind-integration-resolve`)
- `Cargo.lock` (cập nhật cơ học do member mới)
- `features/CAPABILITY.toml` (crate + entrypoint + state machine `resolve_edit_lane`)
- `docs/architecture/capability-catalog.json` (regenerate)
- `apps/cli/src/deps.rs` (policy `wind-integration-resolve`; `wind-adapters` allowed_internal)
- `migrations/sqlite/0019_film_edit.sql` (mới)
- `infrastructure/platform/wind-platform/src/database/migration.rs` (tách registry)
- `infrastructure/platform/wind-platform/src/database/migration/registry.rs` (mới: struct
  `Migration` + mảng `MIGRATIONS` + `latest_version`/`migration`)
- `infrastructure/adapters/wind-adapters/Cargo.toml` (+`wind-integration-resolve`)
- `infrastructure/adapters/wind-adapters/src/film/edit.rs` (mới: `EditBackend`, `ResolveBackend`,
  plan/submission/probe/outcome, timeline build từ rows 03)
- `infrastructure/adapters/wind-adapters/src/film/edit_store.rs` (mới: rows + SQL edit)
- `infrastructure/adapters/wind-adapters/src/film/studio.rs` (editor field, `edit`, `submit`)
- `infrastructure/adapters/wind-adapters/src/film/views.rs` (Deserialize cho timeline types)
- `infrastructure/adapters/wind-adapters/src/film/error.rs` (`Unavailable`)
- `infrastructure/adapters/wind-adapters/src/film/mod.rs` (module + re-export)
- `infrastructure/adapters/wind-adapters/tests/film_edit.rs` (mới)
- `infrastructure/adapters/wind-adapters/tests/film_core.rs` (edit test dùng fixture backend)
- `infrastructure/adapters/wind-adapters/tests/delegation_persistence.rs`,
  `tests/p3_caller_provenance_store.rs` (kỳ vọng version head 19 — cập nhật cơ học)
- `core/protocol/wind-protocol/src/control.rs` (`FilmEditSubmit` + allowlist/idempotency/fields)
- `schemas/control-envelope.schema.json` (regenerate)
- `runtime/wind-runtime/src/control/film.rs` (arm + handler `film_edit_submit`)
- `runtime/wind-runtime/src/control/client/film.rs` (method typed)
- `runtime/wind-runtime/src/control/handler.rs` (seam `with_film_edit_backend`)
- `runtime/wind-runtime/tests/film_control.rs` (e2e submit, fixture backend)

Desktop app:

- `apps/desktop-app/src/core/film.rs` (`film_edit_submit`)
- `apps/desktop-app/src/commands/film.rs` (`film_edit_submit`)
- `apps/desktop-app/src/main.rs` (registry)
- `apps/desktop-app/src/bindings.ts` (CommandMap + ResponseMap)
- `apps/desktop-app/src/commands.ts` (RENDERER_COMMANDS)

Frontend (feature film):

- `apps/desktop-app/src/features/film/pages/EditPage.tsx`
- `apps/desktop-app/src/features/film/mocks/production.ts` (handler + test setter)
- `apps/desktop-app/src/features/film/production.test.tsx`

## Allowed shared files

- `apps/desktop-app/src/bindings.ts`, `commands.ts`, `main.rs`: bị OWNERSHIP.md đóng băng nhưng
  brief yêu cầu thêm lệnh theo đúng convention; sửa **tối thiểu, đúng khuôn film hiện có**
  (thêm 1 dòng/bảng, không đổi gì khác). Ghi chú integration: nếu foundation patch khác cũng sửa
  ba file này, conflict resolve cơ học theo thứ tự – cả ba danh sách đều là allowlist.
- `architecture-debt.toml` (xoá entry `migration.rs`; không thêm entry mới).
- `TASK.md`.

Không file nào khác ngoài danh sách trên + mục Owned.

## Contracts

- Lệnh mới: `film_edit_submit` — một tham số `query` (`FilmIdQuery`), response `EditView`.
  Mutating (persist job) nên cần `idempotency_key`; control plane replay theo key.
- `film_edit_get` giữ nguyên arity/response `EditView` (frozen `shared/types/film.ts`).
- `EditView.toolStatus`: `"available"` khi có làn API khả dụng (scripting hoặc in-app bridge);
  `"unavailable"` khi không có Resolve trong series 21.x. Khi available, `toolMessage` nói làn nào;
  khi unavailable, `toolMessage` nêu lý do đo được.
- Lane (thứ tự đo, không đoán):
  1. `scripting` — `discover()` Found **và** `is_app_running()` **và** `probe_edition ==
     ScriptingAvailable` (edition gate thật của crate);
  2. `inapp` — Resolve Found, scripting không trả lời, `read_arm_state()` có port;
  3. `handoff` — Resolve Found, các làn trên không sẵn; ghi EDL (đo được, không cần Resolve chạy).
  - Không có install (Absent) hoặc ngoài series 21 (Locked) ⇒ typed unavailable
    (`FilmError::Unavailable` → `CAPABILITY_UNSUPPORTED`), không dựng job.
- Submit: dựng timeline từ **shots có `render_url`** (thứ tự scene.position → shot.position), một
  video track; không có take nào ⇒ `FilmError::Invalid` nêu desktop/11. Chạy làn đã chọn; nếu làn
  thất bại và làn đó không phải handoff ⇒ fallback handoff (OTIO/EDL luôn nhận việc). Persist job
  (lane/state/timeline_json/output/message) trong một transaction. `output_location` là file EDL
  thật (handoff) / timeline đã import (scripting/in-app) — V1 chưa render.
- `render_job` = job mới nhất: `done` (progress 100, output) hoặc `failed` (progress 0, message).

## Implementation

### Migration 0019

- `film_edit_jobs(job_id PK, film_id FK, lane CHECK('scripting','inapp','handoff'),
  state CHECK('done','failed'), timeline_json, output_location, message, created_at)` +
  index `(film_id, created_at DESC)`.
- `film_edit_transitions(transition_id PK, film_id FK, label, at_sec)`.
- `film_edit_subtitles(track_id PK, film_id FK, language, lines, done)`.
- `film_edit_color(film_id PK FK, status CHECK('not_started','in_progress','done'), updated_at)`.
- Không FK cascade (cùng triết lý 0018). `timeline_json` là mảng `TimelineTrack` đóng băng, đọc
  nguyên khối — cùng lý do `film_documents` của 0018.

### Tách migration registry

`migration.rs` chạm trần 1006 LOC (debt entry ghi rõ “lần thêm migration tới phải tách registry”).
Chuyển `Migration` + `MIGRATIONS` + `latest_version`/`migration` sang `migration/registry.rs`,
`migration.rs` re-export. Entry `architecture-debt.toml` của `migration.rs` bị xoá (stale theo gate).

### wind-adapters

- `EditBackend` trait: `probe() -> EditProbe`, `run(lane, &EditSubmission) -> Result<EditOutcome,
  FilmError>`. `ResolveBackend` (mặc định của `FilmStudio::new`) dùng
  `wind_integration_resolve::{discover, is_app_running, probe_edition, require_install,
  ProcessScriptRunner, read_arm_state, BridgeClient, Command, HandoffTimeline, Clip, Track,
  FrameRate}`. Output root: `WIND_FILM_EDIT_DIR` → `%LOCALAPPDATA%\WindAgent\film`.
- Scripting lane: ghi EDL (verify receipt) rồi chạy Lua `ImportTimelineFromFile` qua
  `ProcessScriptRunner`, marker `WIND_RESOLVE_IMPORT=1` bắt buộc (fail-closed, không tin exit code).
- In-app lane: ghi EDL rồi `BridgeClient::call_ok(timeline_import)`.
- Handoff lane: ghi EDL + `receipt.verify()`.
- `FilmStudio` thêm `editor: Arc<dyn EditBackend>` + `with_edit_backend` (seam cho test; production
  dùng real). `edit()` và `submit()` là hai method mới.

### Control/runtime/desktop

- `ControlMethod::FilmEditSubmit` (ALL 48→49, as_str, mutating, required `["film_id"]`).
- `runtime/control/film.rs`: arm dispatch; `FilmError::Unavailable` → `ErrorCode::CapabilityUnsupported`.
- `RuntimeControl::with_film_edit_backend` (seam composition cho test e2e; production không gọi).
- AppCore `film_edit_submit` dùng `next_key("film-edit")`.

### Frontend

- EditPage: mutation `film_edit_submit`, invalidate `film_edit_get`; nút “Send to DaVinci” enabled
  khi `toolStatus === "available"`, disabled + tooltip lý do khi unavailable; panel unavailable giữ
  nguyên; sau completion hiện `outputLocation` (mono, có thể click mở? không — chỉ hiển thị, mở
  folder thuộc branch 04).
- Mock: `film_edit_submit` trả EditView đã cập nhật (renderJob done + output); setter test-only
  `setMockEditToolStatus(filmId, status)`; unavailable ⇒ throw AppError UNAVAILABLE.

## Cross-branch integration points (cho TASK.md tổng)

1. **Đăng ký output vào Projects catalog (04)**: `film_edit_get` expose
   `renderJob.outputLocation` (file EDL/timeline). Khi 04 có catalog writes, bước integration gọi
   catalog insert với location này. Branch này **không** import bảng/commands của 04.
2. **Render thật (11)**: Edit dựng timeline từ `shots.render_url` do 11 ghi; khi 11 ghi được
   `stage_artifacts.kind='render'` gắn shot, có thể mở rộng nguồn media.
3. **Recording (10)**: không liên quan trực tiếp.
4. **Migration renumber**: 0019 của branch này phải được đánh số lại khi merge chung với
   0019/0020/0021 của các branch khác; registry là allowlist theo `version`.
5. **`config/integrations.toml`**: không thêm entry resolve (dispatch host-side). Nếu sau này muốn
   dispatch qua IntegrationHost, cần plugin binary + digest sidecar như `wind-capture-plugin`.

## Tests

- `wind-adapters/tests/film_edit.rs`:
  - lane selection: scripting preferred khi probe nói available; edition-gated + bridge armed →
    inapp; edition-gated không bridge → handoff; probe absent → Unavailable (không dựng job).
  - submission persist: job row đọc lại từ storage mới; timeline dựng đúng thứ tự scene/shot, số
    clip, duration frames; `film_edit_get` trả timeline + renderJob.
  - completion: output location persist + trả qua `edit()`.
  - fallback: scripting run lỗi → job lane handoff, state done.
  - handoff thật: `ResolveBackend::run(Handoff, …)` ghi EDL vào temp dir, verify receipt, file tồn tại.
  - không có shot render ⇒ Invalid nêu desktop/11.
- `film_core.rs`: `open_studio` inject fixture backend unavailable; edit test đọc probe đó.
- `wind-runtime/tests/film_control.rs`: e2e create → inject fixture backend (mọi test đều inject
  để không phụ thuộc máy) → `film_edit_submit` (mutating cần key) → typed error decode; `film_edit_get`
  trả probe fixture.
- `cargo test -p wind-desktop-app --locked -- --test-threads=1` (ui_contract 5).
- `npx vitest run` + `npm run typecheck` + `npm run lint` (EditPage available/unavailable/post).
- `cargo test -p wind-architecture-tests --locked --no-fail-fast -- --test-threads=1` (19).

Ghi chú e2e: control-plane e2e phủ submit với (a) fixture không có làn → typed
CAPABILITY_UNSUPPORTED, (b) fixture có làn nhưng phim chưa có take render → INVALID
(“rendered takes”). Đường submit thành công cần bảng `shots` có `render_url`, mà surface V1
không có lệnh ghi shots và `WindRuntime::core.storage` là `pub(crate)` — nên thành công
được phủ đầy đủ ở tầng adapter (`film_edit.rs`) trên storage thật, không thêm API test-only
vào runtime.

## Trạng thái lệnh

| Lệnh | Trạng thái | Backend |
|---|---|---|
| `film_edit_get` | REAL | `studio.rs:496` + `studio.rs:575` (durable rows + `edit.rs:163` probe) |
| `film_edit_submit` | REAL (một phần render) | `studio.rs:510` → `edit.rs:243` lane run; persistence `edit_store.rs` |
| 18 lệnh 03 | giữ nguyên | xem 03 TASK.md |

## Lane dispatch (evidence)

- Chọn làn: `edit.rs:163` `probe_lanes` — scripting khi `discover() == Found` **và**
  `is_app_running()` **và** `probe_edition() == ScriptingAvailable` (`edit.rs:185`); nếu không,
  `edit.rs:205` `bridge_or_handoff`: `read_arm_state().port` → in-app, còn lại → handoff; Absent/
  Locked → unavailable (`edit.rs:165-182`).
- Thực thi làn: `edit.rs:243` — luôn ghi EDL + verify (`edit.rs:317`), scripting chạy Lua
  `ImportTimelineFromFile` qua `ProcessScriptRunner` với marker `WIND_RESOLVE_IMPORT=1`
  (`edit.rs:521`), in-app gọi `BridgeClient` op `timeline_import`, handoff trả đường dẫn file.
- Fallback: `studio.rs:532-537` — làn ưu tiên lỗi thì thử handoff; job ghi làn nào thực sự chạy.
- Vì sao host-side adapter (không plugin): xem mục “Quyết định dispatch shape”; cả ba làn đều là
  thao tác in-process (spawn fuscript / socket loopback / ghi file), không cần RPC host gate.

## Kết quả gate (chạy thật, không commit)

| Gate | Kết quả |
|---|---|
| `cargo check -p wind-desktop-app -p wind-runtime -p wind-host -p wind-platform -p wind-adapters -p wind-integration-resolve --locked` | PASS |
| `cargo test -p wind-integration-resolve --locked -- --test-threads=1` | PASS — 45 unit + 4 live_smoke |
| `cargo test -p wind-adapters --test film_edit --test film_core --locked -- --test-threads=1` | PASS — 10 + 10 |
| `cargo test -p wind-adapters --test delegation_persistence --test p3_caller_provenance_store --locked` | PASS — 15 + 7 |
| `cargo test -p wind-platform --locked -- --test-threads=1` | PASS — 92 + các suite khác |
| `cargo test -p wind-protocol --locked` | PASS |
| `cargo test -p wind-runtime --test film_control --locked` | PASS — 5/5 |
| `cargo test -p wind-desktop-app --locked -- --test-threads=1` | PASS — 29 unit + p01 1/1 + p04 5/5 (+1 ignored) + ui_contract 5/5 |
| `cargo test -p wind-architecture-tests --locked --no-fail-fast -- --test-threads=1` | PASS — 19/19 |
| `python scripts/generate-capability-catalog.py --check` | PASS — 20 capabilities |
| `python scripts/check-capability-coverage.py` | PASS — 38 members, unknown 4 (baseline-exempt) |
| `wind schema generate` + `schema check --dir schemas` | PASS — 7 artifacts |
| `npx vitest run` | PASS — 12 files / 114 tests |
| `npm run typecheck` / `npm run lint` | PASS |

Ghi chú: `wind schema generate` ghi lại hai file `apps/desktop-app/gen/schemas/*.json` chỉ khác
CRLF; đã `git checkout` để working tree không nhiễu (nội dung không đổi).

## Known limitations (bổ sung)

- Chưa có Resolve thật trong test: scripting lane (Lua import) và in-app lane (bridge) chỉ được
  test qua fixture; phần chạy thật viết theo API đã đo trong crate, fail-closed bằng marker.
  Handoff lane là làn duy nhất được test end-to-end bằng file thật.
- V1 chưa render cut: `renderJob.outputLocation` trỏ tới EDL/timeline import, không phải file
  render; render thuộc một job sau (AddRenderJob có trong bridge nhưng chưa nối).
- transitions/subtitles/color chưa có producer trong V1 (schema + read path thật, writer đến từ
  colorist/subtitle producer sau); test seed trực tiếp để chứng minh read path.
- `shots`/`scenes` không có lệnh ghi trong V1 (03 read-only); timeline thật cần producer 11 ghi
  `shots.render_url`.
- Probe `film_edit_get` có thể spawn `fuscript` (bounded 15s) khi Resolve đang chạy; không cache
  trong V1.
- Migration registry tách submodule là thay đổi mechanical; các test kỳ vọng version head phải
  cập nhật 18 → 19 (delegation_persistence, p3_caller_provenance_store).
