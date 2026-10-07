# TASK — desktop/02-assets

> Format theo `wind_agent_v1.md` mục 38. Agent phải đọc file này trước khi code.

## Task ID

`desktop/02-assets`

## Branch

`desktop/02-assets` (worktree `D:\code_ca_nhan\WindAgent-wt-02-assets`)

## Base SHA

`460431984dd7b58e31d9ad1197b58bb0e451be8e`
(`feat(desktop): Desktop V1 foundation - frontend, IPC contracts and command namespaces`)

## Goal

Xây backend thật cho **Global Asset Library** (`wind_agent_v1.md` mục 11 và 28) và wire
7 lệnh V1 `assets_*` end to end:

- Migration SQLite `0017_assets.sql`: `assets` + `asset_versions` + `asset_refs` (pin theo version).
- Repository/service `AssetLibrary` trong `wind-adapters` (nơi đã có `ArtifactStore` + SQLite repos):
  import (copy file vào asset storage, sha256), list (search/type/tags/sort), get (kèm
  versions/pins), update (metadata-only: name/tags), delete (metadata + chính sách file), usage
  (đọc `asset_refs`; film tables chưa tồn tại nên hôm nay luôn rỗng — trung thực), versions.
- Control methods + DTO cho 7 lệnh; handler trong `wind-runtime::control`; 7 Tauri command trong
  `apps/desktop-app/src/commands/assets.rs` là wrapper mỏng trên `AppCore`.
- Frontend: gỡ mock handler thật khỏi production path; fixture/handler chỉ còn trong file test-only;
  `npm run typecheck` + `npx vitest run` xanh.
- DB **không** chứa binary asset: DB giữ metadata + location + hash + version + references; file lớn
  nằm trong asset storage trên đĩa.

## Owned files

Rust backend:

- `migrations/sqlite/0017_assets.sql` (mới)
- `infrastructure/platform/wind-platform/src/database/migration.rs` (đăng ký 0017)
- `infrastructure/adapters/wind-adapters/src/assets/mod.rs` (mới)
- `infrastructure/adapters/wind-adapters/src/assets/error.rs` (mới)
- `infrastructure/adapters/wind-adapters/src/assets/repository.rs` (mới)
- `infrastructure/adapters/wind-adapters/src/assets/library.rs` (mới)
- `infrastructure/adapters/wind-adapters/src/lib.rs` (`pub mod assets;`)
- `infrastructure/adapters/wind-adapters/tests/assets_library.rs` (mới)
- `infrastructure/adapters/wind-adapters/tests/delegation_persistence.rs` (fixture đếm migration 16→17)
- `core/protocol/wind-protocol/src/control.rs` (7 ControlMethod + field allowlist)
- `schemas/control-envelope.schema.json` (artifact regenerate: enum method mới)
- `runtime/wind-runtime/src/control/assets.rs` (mới: handler logic + DTO dispatch)
- `runtime/wind-runtime/src/control/handler.rs` (field `assets` + 1 dispatch arm)
- `runtime/wind-runtime/src/control/handler/tests.rs` (mới: chuyển nguyên khối `#[cfg(test)] mod tests`
  ra khỏi handler.rs để giữ file dưới ngưỡng 1000 LOC — di chuyển cơ học, không đổi nội dung)
- `runtime/wind-runtime/src/control/client.rs` + `runtime/wind-runtime/src/control/client/assets.rs`
  (mới: 7 method typed client, giữ client.rs dưới 700 LOC)
- `runtime/wind-runtime/src/control/mod.rs` (khai báo module mới + re-export view)
- `runtime/wind-runtime/src/lib.rs` (re-export `AssetLibrary` views nếu cần)

Desktop app:

- `apps/desktop-app/src/core/assets.rs` (mới: 7 method `AppCore`)
- `apps/desktop-app/src/core.rs` (khai báo `pub mod assets;`)
- `apps/desktop-app/src/commands/assets.rs` (thay stub bằng implementation thật)

Frontend (feature `assets`):

- `apps/desktop-app/src/features/assets/mocks/index.ts` (xoá — mock thật hết nhiệm vụ)
- `apps/desktop-app/src/features/assets/mocks/test-only.ts` (mới: handlers từ index.ts cũ)
- `apps/desktop-app/src/features/assets/mocks/fixtures.ts` (giữ, chỉ còn được import bởi test-only.ts)
- `apps/desktop-app/src/features/assets/components/ImportAssetModal.tsx` (sửa hint: file được copy
  vào asset storage, không "registered in place")

## Allowed shared files

Chỉ những file dưới đây được sửa ngoài phạm vi owned, và chỉ vì hợp đồng chung buộc phải vậy:

- `apps/desktop-app/src/app/bootstrap/mocks.ts` — xoá import + lệnh gọi `registerAssetsMocks()`
  (đúng cơ chế OWNERSHIP.md mục 3: "deleting its handlers and the registrar call").
- `apps/desktop-app/src/test/mocks.ts` — gọi `registerAssetsTestMocks()` trong `setupMockBackend()`
  để `app.test.tsx` và `assets.test.tsx` vẫn có fixture (file chỉ được import bởi test).
- `TASK.md`, `architecture-debt.toml` (chỉ khi bắt buộc và phải ghi lý do), `Cargo.lock` (chỉ khi
  thêm dependency — dự kiến không).

Không file nào khác.

## Forbidden files

- `apps/desktop-app/src/shared/**` (types/assets.ts là hợp đồng đóng băng — kể cả khi nó camelCase).
- `apps/desktop-app/src/bindings.ts`, `apps/desktop-app/src/commands.ts`.
- `apps/desktop-app/src/main.rs` (registry `generate_handler!` — 7 lệnh/assets đã đăng ký sẵn).
- `apps/desktop-app/src/app/router.tsx`, `layouts/**`, các `features/<khác>/**`.
- `migrations/sqlite/0001..0016*.sql` (migration đã release là immutable, ADR-012).
- Mọi thứ ngoài worktree.

## Contracts

- **7 lệnh V1, arity khớp stub cũ** (`apps/desktop-app/src/commands/assets.rs:19-25`): tất cả nhận
  đúng một tham số `query`. `bindings.ts:838-844` khai:
  - `assets_list` — query optional `AssetsQuery` (`search`, `type`, `tags`, `sort`).
  - `assets_get`, `assets_delete`, `assets_usage_get`, `assets_versions_list` — `{ assetId }`.
  - `assets_import` — `{ sourcePath, type?, tags? }`.
  - `assets_update` — `{ assetId, name?, tags? }`.
- **Response camelCase** vì `shared/types/assets.ts` (đóng băng) dùng camelCase
  (`previewUrl`, `sizeBytes`, `updatedAt`, `usedByCount`, `createdAt`, `format.mimeType`,
  `durationSec`) — khác quy ước snake_case chung, nhưng đây là hợp đồng đã frozen của feature.
  Timestamp là **Unix milliseconds** (`features/assets/format.ts:31`).
- Control plane: payload snake_case (`asset_id`, `source_path`), method `assets_list`...
  (`assets_usage_get`). Mutating (`assets_import`, `assets_update`, `assets_delete`) cần
  `idempotency_key` theo `ControlMethod::is_mutating`.
- Version pin: `asset_refs(asset_id, consumer_kind, consumer_id, version, pinned, created_at)`;
  film/projects branch sau chỉ ghi `AssetRef` + pin, không duplicate file. `assets_get.pins` lấy từ
  bảng này; `assets_usage_get` trả rows của bảng này (hôm nay rỗng vì chưa có bảng film).
- Storage: file asset copy vào `<storage runtime root>/assets/<asset_id>/v<version>/<file_name>`
  (production: `<workspace>/.wind/assets/...`). SQLite ở `<workspace>/.wind/state/wind.db`.
  **Binary không bao giờ nằm trong SQLite.**
- Ghi chú deviation có lý do: brief gợi ý root "derived from app data dir". Host sở hữu asset
  library là một process riêng, chỉ biết workspace do desktop spawn truyền vào
  (`core/host.rs:84-94`); `AppCore::app_data_dir()` là state của renderer, host không thấy được.
  Chọn `<workspace>/.wind/assets` (chính là `StoragePaths::runtime_root()/assets`) để host resolve
  được, test cô lập được, và channel/workspace tách nhau. Library là global trong một workspace
  (mọi Film Project dùng chung), đúng mục 11.

## Implementation

1. **Migration 0017** (`0017_assets.sql`):
   - `assets(asset_id PK, name, asset_type CHECK 9 loại, tags_json, current_version, size,
     content_hash, mime_type, storage_key UNIQUE, origin_path, dimensions_json, duration_sec,
     metadata_json, created_at, updated_at)` + index `(asset_type, asset_id)`, `(updated_at DESC)`.
   - `asset_versions(asset_id FK, version, content_hash, size, mime_type, storage_key, note,
     created_at, PK(asset_id, version))`.
   - `asset_refs(asset_id FK, consumer_kind CHECK('film','project'), consumer_id, version, pinned,
     created_at, PK(asset_id, consumer_kind, consumer_id))` + index consumer.
2. **`wind-adapters::assets`**: `AssetRepository` (SQL thuần, kiểu `ArtifactRepository`) +
   `AssetLibrary` (service: copy+hash streaming 1 lần đọc, temp + rename, cleanup khi DB fail;
   version row mỗi lần import version mới; metadata-only update; delete giữ file nếu còn ref).
   Views Serialize `rename_all = "camelCase"`.
3. **Control**: 7 method trong `wind-protocol`; `control/assets.rs` validate + gọi library;
   `RuntimeControl` giữ `AssetLibrary` dựng từ `runtime.core.storage` +
   `runtime_root/assets`; `client/assets.rs` 7 method typed.
4. **AppCore + Tauri**: `core/assets.rs` gọi client (ensure_host như các lệnh khác);
   `commands/assets.rs` deserialize query struct camelCase, trả `serde_json::Value`.
5. **Frontend**: xoá handler thật khỏi production; `test-only.ts` (handlers) + `fixtures.ts`
   (data) chỉ được import bởi `src/test/mocks.ts`; sửa hint ImportAssetModal.
6. **Version pin hôm nay**: bảng + API đã sẵn; chưa có lệnh nào ghi ref (film branch sau). Re-import
   version mới chưa mở trên control surface (`AssetImportRequest` không có assetId) — API
   `AssetLibrary::import_version` có và được test trực tiếp.

## Tests

- `wind-adapters/tests/assets_library.rs`: migration apply tới 17; import hash + copy đúng bytes +
  version 1 + usage rỗng; list filters (search/type/tags/sort); update bump `updated_at` +
  metadata-only không tăng version; import_version tích lũy versions + pin giữ version cũ; delete
  policy (không ref → xoá file; có ref → giữ file); get not-found là lỗi typed.
- Cập nhật `delegation_persistence.rs` kỳ vọng 0013..0017 và `current_version == 17`.
- `cargo test -p wind-desktop-app --locked -- --test-threads=1` (ui_contract giữ nguyên arity).
- `cargo test -p wind-architecture-tests --locked --no-fail-fast -- --test-threads=1`.
- `npx vitest run` + `npm run typecheck` trong `apps/desktop-app`.
- Regenerate + check schema (`cargo run -p wind-cli -- schema generate`, `schema check --dir schemas`).

## Acceptance

- `cargo check -p wind-desktop-app -p wind-runtime -p wind-host -p wind-platform -p wind-adapters --locked` xanh.
- 7 lệnh real (không stub), mock handler assets không còn trên production path.
- Import copy file + sha256 thật; DB chỉ metadata; pin/version biểu diễn được; xoá không phá file
  đang được reference.
- Mọi gate: targeted tests, ui_contract, architecture (19), catalog/coverage script, vitest,
  typecheck, schema drift.

## Known limitations

- `assets_usage_get` trả rỗng trung thực: `asset_refs` chưa có producer (film/projects tables chưa
  tồn tại). UI render "Not used by any film or project yet." Đây là `PARTIAL`, không phải stub:
  query thật trên bảng thật (`library.usage`), chỉ thiếu consumer. Các lệnh còn lại là `REAL`.
- Update là metadata-only (name/tags); không có lệnh re-import version mới trên control surface hôm
  nay. Version row thứ 2 chỉ tạo được qua `AssetLibrary::import_version` (test). Vì vậy trên UI,
  `assets_versions_list` luôn thấy đúng một version cho asset import qua app.
- MIME type suy từ extension; dimensions/duration luôn `null` (backend không probe media — UI
  render "unknown", không phải 0).
- Delete asset đang có ref: metadata + refs bị xoá nhưng file giữ lại trên đĩa (chống phá pin);
  dọn orphan file là việc của sau.
- Asset library là global trong một workspace (khớp phạm vi DB); đổi workspace = đổi library.
- File-size gate: đăng ký 0017 đưa `migration.rs` từ 997 lên 1002 LOC (>1000) — đã ghi debt entry
  trong `architecture-debt.toml` (baseline 1002, reason "split the array at the next migration").
  Đây là lần đầu file vượt ngưỡng; lần thêm migration tới phải tách registry thay vì nâng baseline.
- Fixture ngoài danh sách owned phải sửa cùng migration: `p3_caller_provenance_store.rs` (kỳ vọng
  16→17) — cùng loại cập nhật cơ học như `delegation_persistence.rs`; không sửa thì test đỏ vì
  0017 được đăng ký thật.
- `wiring_debt` của `wind-desktop-app` được refresh loc 3952 → 4515 (crate lớn lên do 7 lệnh thật);
  entry vẫn là "ENTRY POINT, not debt".
- Frontend: `assets.test.tsx` không cần sửa nội dung — nó đã dùng `setupMockBackend()`, và
  `src/test/mocks.ts` giờ gọi `registerAssetsTestMocks()` từ `mocks/test-only.ts`; `index.ts` đã
  xoá nên không còn import production nào (typecheck là bằng chứng cấu trúc).
- Môi trường worktree chia sẻ `CARGO_TARGET_DIR` với repo chính: unit hash trùng tên/version nên
  artifact của repo chính (không có assets) có thể ghi đè artifact của worktree giữa các lần build,
  gây lỗi `unresolved import wind_adapters::assets` giả. Gate cuối cùng chạy với target dir riêng
  trong worktree (`WindAgent-wt-02-assets\target`) để tránh race.
- Trạng thái đỏ pre-existing trong worktree này, đã đối chứng ở base (stash), KHÔNG do branch:
  `planner_routing` (5/8), `p21_acceptance` (17/24), `p21_mutation_gate`
  (`blind_write_to_an_indexed_file_is_blocked`), `delegation_join_production` (7/7; cần plugin
  `wind-blender-plugin.exe` + sidecar `.sha256` cạnh test exe, và vẫn đỏ ở base).
- System tests của `wind-desktop-app` cần `wind-host.exe` và `wind-router.exe` trong
  `target/debug/`; target dir riêng phải `cargo build -p wind-host -p wind-router` trước.
