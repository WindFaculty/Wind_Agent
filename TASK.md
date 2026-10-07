# TASK — desktop/03-film-core

> Format theo `wind_agent_v1.md` mục 38. Agent phải đọc file này trước khi code.

## Task ID

`desktop/03-film-core`

## Branch

`desktop/03-film-core` (worktree `D:\code_ca_nhan\WindAgent-wt-03-film`)

## Base SHA

`460431984dd7b58e31d9ad1197b58bb0e451be8e`
(`feat(desktop): Desktop V1 foundation - frontend, IPC contracts and command namespaces`)

## Goal

Xây domain core của **Film Studio** (`wind_agent_v1.md` mục 12 và 29): film project bền vững +
production pipeline là **danh sách stage** (không phải enum), wire 18 lệnh V1 `film_*` end to end.

- Migration SQLite `0018_film_core.sql`: project, pipeline stage (kèm review state), stage artifact,
  scene, shot, character, storyboard panel và document (story/script).
- Repository + service `FilmStudio` trong `wind-adapters` (theo pattern `src/assets/` của
  `desktop/02-assets`): tạo project (seed pipeline mặc định 14 stage), list/get, pipeline
  get/update với **đủ 7 `PipelineOperation`** (add/remove/reorder/assign/retry/request_revision/
  advance) ghi transactionally; story/script get+save; storyboard/characters/scenes/shots/artifacts
  đọc từ DB; shooting/edit/review views.
- 18 control method + DTO + typed client + `AppCore` + Tauri command, **arity giữ nguyên stub**
  (`film_projects_list` không có `query`; 17 lệnh còn lại có `query`) để `ui_contract` xanh.
- Frontend: chuyển fixture/handler film sang `mocks/test-only.ts` (chỉ test import), bỏ registrar
  film khỏi production bootstrap — cả 18 lệnh chạy real.
- Production path trung thực: Unreal/DaVinci chưa tồn tại (`desktop/11`/`12`), nên `film_shooting_get`
  và `film_edit_get` trả cấu trúc DB thật + `engineStatus:"unavailable"`, queue/timeline rỗng và
  message nêu rõ branch sở hữu; **không giả render**.

## Owned files

Rust backend:

- `migrations/sqlite/0018_film_core.sql` (mới)
- `infrastructure/platform/wind-platform/src/database/migration.rs` (đăng ký 0018)
- `infrastructure/adapters/wind-adapters/src/film/mod.rs` (mới)
- `infrastructure/adapters/wind-adapters/src/film/error.rs` (mới)
- `infrastructure/adapters/wind-adapters/src/film/repository.rs` (mới)
- `infrastructure/adapters/wind-adapters/src/film/studio.rs` (mới — service; tên `studio.rs` vì
  `service.rs` nằm trong danh sách module name bị cấm của `tests/architecture/module_boundaries.rs`)
- `infrastructure/adapters/wind-adapters/src/film/pipeline.rs` (mới — 7 `PipelineOperation` +
  state machine; tách khỏi `studio.rs` để không tạo thêm file >1000 LOC)
- `infrastructure/adapters/wind-adapters/src/film/views.rs` (mới)
- `infrastructure/adapters/wind-adapters/src/lib.rs` (`pub mod film;`)
- `infrastructure/adapters/wind-adapters/tests/film_core.rs` (mới)
- `infrastructure/adapters/wind-adapters/tests/delegation_persistence.rs` (kỳ vọng upgrade 0012:
  `[13,14,15,16]` → `[13,14,15,16,18]`, current_version 18 — cập nhật cơ học vì 0018 được đăng ký thật;
  0017 thuộc branch khác, không có trong base)
- `infrastructure/adapters/wind-adapters/tests/p3_caller_provenance_store.rs` (kỳ vọng upgrade v15:
  applied 1 → 2, current 16 → 18 — cùng loại cập nhật cơ học)
- `architecture-debt.toml` (2 entry: `migration.rs` 1006 LOC và refresh `wiring_debt`
  `wind-desktop-app` 3952 → 4658 — số đo thật, đều có lý do trong `reason`)
- `core/protocol/wind-protocol/src/control.rs` (18 ControlMethod + allowlist/idempotency/fields)
- `schemas/control-envelope.schema.json` (regenerate)
- `runtime/wind-runtime/src/control/film.rs` (mới: handler logic + DTO decode)
- `runtime/wind-runtime/src/control/handler.rs` (field `films` + 1 dispatch arm; **chuyển nguyên khối
  `#[cfg(test)] mod tests` ra `handler/tests.rs`** — handler.rs đang 998 LOC, sát trần 1000, và
  branch assets đã làm đúng thao tác này; di chuyển cơ học, không đổi nội dung)
- `runtime/wind-runtime/src/control/handler/tests.rs` (mới: nội dung tests cũ)
- `runtime/wind-runtime/src/control/client.rs` (`mod film;` — client.rs 609 LOC)
- `runtime/wind-runtime/src/control/client/film.rs` (mới: 18 method typed)
- `runtime/wind-runtime/src/control/mod.rs` (`pub mod film;`)
- `runtime/wind-runtime/tests/film_control.rs` (mới: e2e control plane)
- `architecture-debt.toml` (chỉ entry `migration.rs`, số đo thật)

Desktop app:

- `apps/desktop-app/src/core/film.rs` (mới: query structs + 18 method `AppCore`)
- `apps/desktop-app/src/core.rs` (`pub mod film;` + re-export query structs)
- `apps/desktop-app/src/lib.rs` (re-export query structs)
- `apps/desktop-app/src/commands/film.rs` (thay 18 stub bằng implementation thật)

Frontend (feature `film`):

- `apps/desktop-app/src/features/film/mocks/test-only.ts` (mới: registrar duy nhất
  `registerFilmTestMocks()`, import `core.ts` + `production.ts`)
- `apps/desktop-app/src/features/film/mocks/index.ts` (xoá — registrar production)
- `apps/desktop-app/src/features/film/mocks/core.ts`, `production.ts` (giữ fixtures + handlers,
  chỉ được import bởi `test-only.ts`; header ghi rõ test-only)
- `apps/desktop-app/src/app/bootstrap/mocks.ts` (xoá import + `registerFilmMocks()`)
- `apps/desktop-app/src/test/mocks.ts` (gọi `registerFilmTestMocks()` trong `setupMockBackend()`)
- `apps/desktop-app/src/features/film/film.test.tsx`, `production.test.tsx` (không phải sửa: đã
  dùng `setupMockBackend()` từ trước)

## Allowed shared files

Chỉ những file sau được sửa ngoài phạm vi owned, và chỉ vì hợp đồng chung buộc phải vậy:

- `apps/desktop-app/src/app/bootstrap/mocks.ts` — xoá import + lệnh gọi `registerFilmMocks()`
  (đúng cơ chế OWNERSHIP.md mục 3).
- `apps/desktop-app/src/test/mocks.ts` — gọi `registerFilmTestMocks()`.
- `TASK.md`, `architecture-debt.toml` (chỉ entry migration.rs, có số đo), `Cargo.lock` (dự kiến không).
- `runtime/wind-runtime/src/control/handler/tests.rs` (di chuyển test cũ, không đổi nội dung).

Không file nào khác.

## Forbidden files

- `apps/desktop-app/src/shared/**` (types/film.ts là hợp đồng đóng băng).
- `apps/desktop-app/src/bindings.ts`, `apps/desktop-app/src/commands.ts`.
- `apps/desktop-app/src/main.rs` (registry — 18 lệnh film đã đăng ký sẵn).
- `apps/desktop-app/src/app/router.tsx`, `layouts/**`, `features/<khác>/**`.
- `migrations/sqlite/0001..0017*.sql` (đã release là immutable, ADR-012).
- Mọi thứ ngoài worktree.

## Contracts

- **18 lệnh V1, arity khớp stub cũ** (`apps/desktop-app/src/commands/film.rs:24-41`):
  `film_projects_list` **không** có tham số; 17 lệnh còn lại đúng một tham số `query`.
  `bindings.ts:845-862` khai:
  `film_projects_list: undefined`; `film_project_create` → `CreateFilmRequest`;
  `film_project_get/pipeline_get/story_get/script_get/storyboard_list/characters_list/scenes_list/
  shooting_get/edit_get/review_get` → `FilmIdQuery`; `film_pipeline_update` → `PipelineUpdateQuery`;
  `film_stage_get` → `StageQuery`; `film_story_save`/`film_script_save` → `StorySaveQuery`/
  `ScriptSaveQuery`; `film_shots_list` → `ShotsQuery`; `film_artifacts_list` → `ArtifactsQuery`.
- **Response camelCase** vì `shared/types/film.ts` (đóng băng) camelCase, timestamp Unix ms.
- Control plane: payload snake_case (`film_id`, `stage_id`, `scene_id`, `operation`, `doc`);
  method `film_*`. Mutating: `film_project_create`, `film_pipeline_update`, `film_story_save`,
  `film_script_save` — cần `idempotency_key` theo `ControlMethod::is_mutating`.
- `PipelineOperation` wire JSON (từ `film.ts:83-90`):
  `{kind:"add", afterId, stage:{key,label}}`, `{kind:"remove", stageId}`,
  `{kind:"reorder", stageId, afterId}`, `{kind:"assign", stageId, agentId}`,
  `{kind:"retry", stageId}`, `{kind:"request_revision", stageId, note}`,
  `{kind:"advance", stageId}`. `kind` snake_case; field camelCase.
- **Pipeline là list, không enum**: stage key là chuỗi tự do; 14 key mặc định là seed, không phải
  ràng buộc CHECK. `production_stages.position` là thứ tự; mọi thao tác add/remove/reorder ghi lại
  position trong cùng transaction.

## Implementation

### Quyết định schema (và lý do)

- **Tables**: `film_projects`, `production_stages`, `stage_artifacts`, `scenes`, `shots`,
  `characters`, `storyboard_panels`. Đây là dữ liệu có truy vấn theo cột (đếm theo film, lọc theo
  scene/status, sort theo position) và có quan hệ FK — bảng là đúng.
- **Documents**: `film_documents(film_id, doc_kind CHECK('story','script'), doc_json, updated_at,
  PK(film_id, doc_kind))`. Story/Script là văn bản chỉnh sửa nguyên khối (get → sửa → save), không
  truy vấn nào cắt ngang beat/line, và shape của chúng bị đóng băng trong `film.ts`; tách thành 4
  bảng nữa sẽ tạo schema version cho dữ liệu không ai chia nhỏ. JSON là lựa chọn đơn giản và trung
  thực hơn (`wind_agent_v1.md` mục 29 không bắt buộc bảng cho story/script).
- `scenes.shots` (TS) là **derived count** từ bảng `shots`, không lưu cột trùng.
- `asset_ids_json` / `character_ids_json` / `scenes_json` / `dependencies_json` là JSON text:
  mảng id chỉ được đọc nguyên cụm và không có FK tới bảng của branch khác (assets thuộc
  `desktop/02`, agent registry thuộc `desktop/09`) — cùng lý do `asset_refs` của 0017 không có FK.
- `review_status/reviewer/review_note/review_at` nằm trên `production_stages` (không bảng review
  riêng): review là thuộc tính của stage, và `film_review_get` derive từ đó.
- Không FOREIGN KEY cascade cho `production_stages` → `film_projects`: xoá project không nằm trên
  surface V1; mọi xoá là tường minh trong service (giống triết lý `AssetLibrary::delete`).
- Xoá stage sẽ xoá `stage_artifacts` của stage đó trong cùng transaction (tránh orphan row), còn
  dependency key của stage khác giữ nguyên (đúng text modal frontend).

### Backend

1. **Migration 0018** với index `(film_id, position)` cho stage/scene/shot/panel, `(film_id)` cho
   document, `(film_id, stage_id)` + `(film_id, created_at)` cho artifact, và CHECK constraint cho
   mọi cột enum (`state`, `review_status`, `status`, `role`, `camera_move`, `kind`, `doc_kind`, …).
2. **`wind_adapters::film`**: `FilmRepository` (SQL thuần) + `FilmStudio` (transaction boundaries,
   projections, pipeline operations). Views Serialize `rename_all="camelCase"` đúng `film.ts`.
3. **Control**: 18 method mới trong `wind-protocol`; `control/film.rs` decode payload + map lỗi
   typed (NotFound/Invalid/Storage); `RuntimeControl` giữ `FilmStudio` dựng từ
   `runtime.core.storage` + `SystemClock`; `client/film.rs` 18 method typed.
4. **AppCore + Tauri**: `core/film.rs` gọi client (ensure_host + next_key cho 4 lệnh mutating);
   `commands/film.rs` deserialize query struct camelCase, trả `serde_json::Value`.
5. **Frontend**: `mocks/test-only.ts` là registrar duy nhất (gọi `registerFilmCoreMocks` +
   `registerFilmProductionMocks`); `mocks/index.ts` xoá; `core.ts`/`production.ts` giữ nguyên
   fixtures/handlers nhưng chỉ còn `test-only.ts` import (header ghi rõ). Production bootstrap bỏ
   `registerFilmMocks()`; `src/test/mocks.ts` gọi `registerFilmTestMocks()`. Vì cả 18 lệnh đã real,
   không còn mock film nào trên production path.

### Honest production paths

- `film_shooting_get`: `renderEngine:"unreal"`, `engineStatus:"unavailable"`,
  `engineMessage` nêu `desktop/11-film-unreal`; `renderQueue: []`, `takes: []` vì chưa có producer.
- `film_edit_get`: `tool:"davinci"`, `toolStatus:"unavailable"`, `toolMessage` nêu
  `desktop/12-film-davinci`; `timeline: []`, `transitions: []`, `subtitles: []`, `renderJob: null`.
- `film_review_get`: derive từ `review_status/reviewer/review_note/review_at` đã persist.
- `stage_artifacts` chỉ chứa row thật do `advance` (REVIEW→DONE) ghi nhận; `location` là URI logic
  `film://<film_id>/<stage_key>/v1`, **không phải file** (chưa có producer byte).

## Tests

- `wind-adapters/tests/film_core.rs`: migration tạo bảng; create seed đúng 14 stage; mọi
  `PipelineOperation` round-trip + persist (đọc lại từ storage mới); story/script save rồi get +
  project khác không thấy; scene/shot/character/panel reads; review state; shooting/edit honest;
  artifacts theo stage; list summary counts.
- `wind-runtime/tests/film_control.rs`: e2e qua control plane thật (encode → server → `FilmStudio`
  → decode) cho create/list/pipeline update/story save + lỗi malformed/not-found; idempotency replay.
- `cargo test -p wind-desktop-app --locked -- --test-threads=1` (ui_contract 5 giữ nguyên).
- `cargo test -p wind-architecture-tests --locked --no-fail-fast -- --test-threads=1` (19 pass).
- `npx vitest run` + `npm run typecheck` trong `apps/desktop-app`.
- Regenerate + check schema (`cargo run -p wind-cli -- schema generate|check --dir schemas`).

## Acceptance

- `cargo check -p wind-desktop-app -p wind-runtime -p wind-host -p wind-platform -p wind-adapters --locked` xanh.
- 18 lệnh real (không stub), mock film không còn trên production path; frontend suite xanh.
- Pipeline sửa được bằng cả 7 thao tác và **mọi mutation persist** (bằng chứng: đọc lại sau khi
  service được dựng mới trên cùng DB).
- Mọi gate: targeted tests, ui_contract, architecture (19), catalog check, vitest, typecheck,
  schema drift.

## Known limitations

- `stage_artifacts` chưa có producer byte: chỉ `advance` ghi row bookkeeping (URI logic). Branch
  11/12 sẽ thay location bằng đường dẫn thật. `version` luôn 1.
- `film_shooting_get`/`film_edit_get` rỗng (queue/timeline) và `engineStatus:"unavailable"` — đúng
  theo brief; đây là `PARTIAL` có chủ đích, không phải stub.
- `agent_name` khi assign = `agent_id` (backend core không có registry agent; branch 08/09 sở hữu).
- `StageDetail.logs` luôn rỗng: chưa có stage log producer (branch 08/09).
- `assetRefCount` đếm distinct asset id tham chiếu trong `scenes/shot/characters` của film — **không**
  ghi `asset_refs` (bảng 0017 thuộc `desktop/02-assets`, không có trong base của branch này); khi
  0017 merge, wave sau có thể ghi pin thật.
- `renderStatus`/`editStatus` là cột persist nhưng branch này không bao giờ set `rendering/editing`
  (không có engine) — mặc định `idle`.
- Project không có lệnh delete/update trên surface V1 (không có trong 18 lệnh frozen).
- Fixture `delegation_persistence.rs` phải sửa cùng migration (kỳ vọng đúng danh sách version đã áp).
- `runtime/wind-runtime/src/control/handler.rs` vượt 1000 LOC nếu thêm arm mà không tách test →
  chuyển test sang `handler/tests.rs` (thao tác cơ học, pattern đã có ở branch 02).
- `migration.rs` từ 997 lên 1006 LOC khi đăng ký 0018 → ghi debt entry với baseline đo thật; lần
  thêm migration tới phải tách registry thay vì nâng baseline.
- `wiring_debt` của `wind-desktop-app` được refresh 3952 → 4658 (số đo thật của gate); entry vẫn là
  "ENTRY POINT, not debt".
- Trạng thái đỏ pre-existing trong worktree này, đối chứng theo ghi chú của branch 02 ở cùng base,
  KHÔNG do branch: `delegation_join_production` (7/7 đỏ, cần plugin `wind-blender-plugin.exe` +
  sidecar `.sha256` cạnh test exe). Chạy `cargo test -p wind-runtime --locked` sẽ thấy suite này đỏ
  sau ~8 phút timeout; mọi suite khác xanh.

## Trạng thái 18 lệnh (REAL/PARTIAL)

| Lệnh | Trạng thái | Backend |
|---|---|---|
| `film_projects_list` | REAL | `studio.rs:list_projects` (0 tham số) |
| `film_project_create` | REAL | `studio.rs:create_project` (seed 14 stage, 1 transaction) |
| `film_project_get` | REAL | `studio.rs:project` |
| `film_pipeline_get` | REAL | `studio.rs:pipeline` |
| `film_pipeline_update` | REAL | `pipeline.rs:apply_operation` + `studio.rs:update_pipeline` (đủ 7 kind, persist) |
| `film_stage_get` | REAL | `studio.rs:stage` (`logs` rỗng trung thực) |
| `film_story_get` / `film_story_save` | REAL | `studio.rs:story`/`save_story` (bảng `film_documents`) |
| `film_script_get` / `film_script_save` | REAL | `studio.rs:script`/`save_script` |
| `film_storyboard_list` | REAL | `studio.rs:storyboard` |
| `film_characters_list` | REAL | `studio.rs:characters` |
| `film_scenes_list` | REAL | `studio.rs:scenes` (shot count derive) |
| `film_shots_list` | REAL | `studio.rs:shots` (filter `sceneId`) |
| `film_shooting_get` | PARTIAL | `studio.rs:shooting` — DB structures thật, engine `unavailable`, queue/takes rỗng + message nêu `desktop/11-film-unreal` |
| `film_edit_get` | PARTIAL | `studio.rs:edit` — engine `unavailable`, timeline rỗng + message nêu `desktop/12-film-davinci` |
| `film_review_get` | REAL | `studio.rs:review` (derive từ review columns đã persist) |
| `film_artifacts_list` | REAL | `studio.rs:artifacts` (filter `stageId`) |

Không còn mock film nào trên production path: `app/bootstrap/mocks.ts` không import film;
`src/test/mocks.ts` là nơi duy nhất gọi `registerFilmTestMocks()`.

## Kết quả gate (chạy thật, không commit)

| Gate | Kết quả |
|---|---|
| `cargo check -p wind-desktop-app -p wind-runtime -p wind-host -p wind-platform -p wind-adapters --locked` | PASS |
| `cargo test -p wind-adapters --test film_core --locked -- --test-threads=1` | PASS — 10/10 |
| `cargo test -p wind-adapters --test delegation_persistence --test p3_caller_provenance_store` | PASS — 15 + 7 |
| `cargo test -p wind-platform --test migrations` | PASS — 7/7 |
| `cargo test -p wind-protocol --locked` | PASS — 4/4 |
| `cargo test -p wind-runtime --test film_control` | PASS — 3/3 |
| `cargo test -p wind-runtime --locked` (không gate) | 71/71 unit + các suite khác PASS; `delegation_join_production` 7/7 đỏ pre-existing (xem Known limitations) |
| `cargo test -p wind-desktop-app --locked -- --test-threads=1` | PASS — 29 unit + p01 1/1 + p04 5/5 (+1 ignored) + `ui_contract` 5/5 |
| `cargo test -p wind-architecture-tests --locked --no-fail-fast -- --test-threads=1` | PASS — 19/19 |
| `python scripts/generate-capability-catalog.py --check` | PASS — 20 capabilities |
| `cargo run -p wind-cli -- schema generate` + `schema check --dir schemas` | PASS — 7 artifacts |
| `npx vitest run` | PASS — 12 files / 112 tests |
| `npm run typecheck` | PASS |
