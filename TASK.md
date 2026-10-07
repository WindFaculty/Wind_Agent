# TASK — desktop/04-projects

> Format theo `wind_agent_v1.md` mục 38. Agent phải đọc file này trước khi code.

## Task ID

`desktop/04-projects`

## Branch

`desktop/04-projects` (worktree `D:\code_ca_nhan\WindAgent-wt-04-projects`)

## Base SHA

`460431984dd7b58e31d9ad1197b58bb0e451be8e`
(`feat(desktop): Desktop V1 foundation - frontend, IPC contracts and command namespaces`)

## Goal

Xây backend thật cho **Projects — final-output catalog** (`wind_agent_v1.md` mục 13) và wire 4
lệnh V1 `projects_*` end to end:

- Migration SQLite `0018_projects_outputs.sql`: bảng `projects_outputs` (metadata final output,
  **không BLOB**, không intermediate render).
- Repository + service `OutputCatalog` trong `wind-adapters`: list (filter status, sort date/size),
  get-by-id (NOT_FOUND typed), `open_folder` (explorer, path phải nằm trong workspace root),
  export `copy` / `reveal` / `transcode` (transcode trả typed Unsupported).
- Control methods + DTO cho 4 lệnh; handler trong `wind-runtime::control`; 4 Tauri command trong
  `apps/desktop-app/src/commands/projects.rs` là wrapper mỏng trên `AppCore`.
- Frontend: gỡ mock handler khỏi production path; fixture/handler chỉ còn trong `mocks/test-only.ts`;
  `npm run typecheck` + `npx vitest run` xanh.
- **Catalog hôm nay rỗng một cách trung thực**: chưa có producer nào ghi output (render/edit
  pipeline là Wave B). Đường đăng ký `OutputCatalog::register` đã có và được test trực tiếp.

## Owned files

Rust backend:

- `migrations/sqlite/0018_projects_outputs.sql` (mới)
- `infrastructure/platform/wind-platform/src/database/migration.rs` (đăng ký 0018)
- `infrastructure/adapters/wind-adapters/src/projects/mod.rs` (mới)
- `infrastructure/adapters/wind-adapters/src/projects/error.rs` (mới)
- `infrastructure/adapters/wind-adapters/src/projects/repository.rs` (mới)
- `infrastructure/adapters/wind-adapters/src/projects/catalog.rs` (mới: service + FolderOpener)
- `infrastructure/adapters/wind-adapters/src/projects/views.rs` (mới)
- `infrastructure/adapters/wind-adapters/src/lib.rs` (`pub mod projects;`)
- `infrastructure/adapters/wind-adapters/tests/projects_catalog.rs` (mới)
- `infrastructure/adapters/wind-adapters/tests/delegation_persistence.rs` (fixture đếm migration)
- `infrastructure/adapters/wind-adapters/tests/p3_caller_provenance_store.rs` (fixture đếm migration)
- `core/protocol/wind-protocol/src/control.rs` (4 ControlMethod + field allowlist)
- `schemas/control-envelope.schema.json` (artifact regenerate: enum method mới)
- `runtime/wind-runtime/src/control/projects.rs` (mới: handler)
- `runtime/wind-runtime/src/control/handler.rs` (field `outputs` + 1 dispatch arm; chuyển
  `#[cfg(test)] mod tests` ra `handler/tests.rs` để giữ file dưới ngưỡng 1000 LOC)
- `runtime/wind-runtime/src/control/handler/tests.rs` (mới: di chuyển cơ học, không đổi nội dung)
- `runtime/wind-runtime/src/control/client.rs` + `runtime/wind-runtime/src/control/client/projects.rs`
  (mới: 4 method typed, giữ `client.rs` dưới 700 LOC)
- `runtime/wind-runtime/src/control/mod.rs` (khai báo module mới)
- `runtime/wind-runtime/tests/projects_control.rs` (mới: e2e list/get qua wire path)

Desktop app:

- `apps/desktop-app/src/core/projects.rs` (mới: 4 method `AppCore` + query structs)
- `apps/desktop-app/src/core.rs` (khai báo `pub mod projects;` + re-export)
- `apps/desktop-app/src/lib.rs` (re-export query structs)
- `apps/desktop-app/src/commands/projects.rs` (thay stub bằng implementation thật)

Frontend (feature `projects`):

- `apps/desktop-app/src/features/projects/mocks/index.ts` (xoá — mock thật hết nhiệm vụ)
- `apps/desktop-app/src/features/projects/mocks/test-only.ts` (mới: handlers từ index.ts cũ,
  đổi tên `registerProjectsMocks` → `registerProjectsTestMocks`)
- `apps/desktop-app/src/features/projects/projects.test.tsx` (export test dùng target `copy`)

## Allowed shared files

- `apps/desktop-app/src/app/bootstrap/mocks.ts` — xoá import + lệnh gọi `registerProjectsMocks()`
  (đúng cơ chế OWNERSHIP.md mục 3: "deleting its handlers and the registrar call").
- `apps/desktop-app/src/test/mocks.ts` — gọi `registerProjectsTestMocks()` trong
  `setupMockBackend()` để test suite vẫn có fixture.
- `TASK.md`, `architecture-debt.toml` (chỉ khi bắt buộc và phải ghi lý do), `Cargo.lock` (dự kiến
  không đổi).

Không file nào khác.

## Forbidden files

- `apps/desktop-app/src/shared/**` (`types/projects.ts` là hợp đồng đóng băng).
- `apps/desktop-app/src/bindings.ts`, `apps/desktop-app/src/commands.ts`.
- `apps/desktop-app/src/main.rs` (registry `generate_handler!` — 4 lệnh/projects đã đăng ký sẵn).
- `apps/desktop-app/src/app/router.tsx`, `layouts/**`, các `features/<khác>/**`.
- `migrations/sqlite/0001..0017*.sql` (migration đã release là immutable, ADR-012).
- Mọi thứ ngoài worktree.

## Contracts

- **4 lệnh V1, arity khớp stub cũ** (`apps/desktop-app/src/commands/projects.rs:21-24`):
  - `projects_outputs_list` — **không** có query (`bindings.ts:863`), list trả toàn bộ catalog;
    filter/sort là năng lực repository/service + client-side UI hiện có.
  - `projects_output_get`, `projects_open_folder` — `{ outputId }`.
  - `projects_export` — `{ outputId, target: "copy" | "reveal" | "transcode" }`.
- **Response camelCase** theo `shared/types/projects.ts` (frozen): `filmId`, `posterUrl`,
  `durationSec`, `renderedAt`, `sizeBytes`, `videoUrl`, `filmSourceTitle`, `outputLocation`,
  `createdAt`; timestamp là **Unix milliseconds**.
- Control plane payload **snake_case** (`output_id`, `target`), method `projects_outputs_list`,
  `projects_output_get`, `projects_open_folder`, `projects_export`.
- `projects_export` là mutating (target `copy` ghi file thật) → cần `idempotency_key`.
  `projects_open_folder` là read (chỉ mở Explorer, không ghi durable state).
- `projects_export`:
  - `copy` — copy file output ra cạnh chính nó với tên `<name>-export.<ext>` (nếu trùng thì
    `-export-2`, `-export-3`, …), stream 1 MiB, ghi temp rồi rename.
  - `reveal` — mở folder chứa output (cùng semantics `projects_open_folder`).
  - `transcode` — lỗi typed `CapabilityUnsupported` (ffmpeg không thuộc branch này).
- An toàn đường dẫn: mọi path trước khi mở/copy phải canonicalize và nằm trong workspace root,
  ngược lại trả `PathOutsideWorkspace`.
- `filmSourceTitle` luôn `null`: bảng films chưa tồn tại (branch 03). `videoUrl`/`posterUrl` trả
  nguyên giá trị lưu trong DB (chưa có producer; chuyển path → URL loadable thuộc Wave B).

## Implementation

1. **Migration 0018** (`0018_projects_outputs.sql`): `projects_outputs(output_id PK, title,
   episode NULL, film_id NULL, poster_path NULL, video_path NULL, duration_sec REAL NOT NULL,
   width/height INTEGER NOT NULL, fps REAL NOT NULL, container CHECK('mp4','mov','mkv'),
   status CHECK('READY','EXPORTING','FAILED'), version INTEGER >= 1, size_bytes INTEGER NULL,
   rendered_at/created_at TEXT, output_location TEXT NOT NULL, metadata_json TEXT)` + index
   `(rendered_at DESC, output_id)`, `(status, rendered_at DESC, output_id)`,
   `(size_bytes DESC, output_id)`, `(film_id, rendered_at DESC)`. Không BLOB.
2. **`wind-adapters::projects`**: `OutputRepository` (SQL thuần) + `OutputCatalog` (service:
   register/list/detail/open_folder/export; `FolderOpener` inject được — production là
   `explorer.exe`, test dùng recorder để CI không mở cửa sổ). Views Serialize camelCase.
3. **Control**: 4 method trong `wind-protocol`; `control/projects.rs` validate + gọi catalog;
   `RuntimeControl` giữ `OutputCatalog` dựng từ `runtime.core.storage` + `workspace_root`;
   `client/projects.rs` 4 method typed.
4. **AppCore + Tauri**: `core/projects.rs` gọi client (ensure_host như các lệnh khác);
   `commands/projects.rs` deserialize query struct camelCase, trả `serde_json::Value`.
5. **Frontend**: xoá handler khỏi production; `test-only.ts` chỉ được import bởi `src/test/mocks.ts`.
6. **Producer**: chưa có. `OutputCatalog::register` là API công khai cho render/edit pipeline
   (Wave B) ghi row sau khi render xong; hôm nay catalog rỗng, UI EMPTY là trạng thái thật.

## Tests

- `wind-adapters/tests/projects_catalog.rs`: migration apply tới 18 + table/index tồn tại; register +
  list filter status/sort date/size; get not-found là lỗi typed; export copy tạo file `-export`
  đúng bytes + không đụng file gốc + đặt tên khi trùng; reveal gọi opener với đúng folder và
  `opened=true` (opener giả, không spawn); path ngoài workspace bị `PathOutsideWorkspace`;
  transcode → Unsupported.
- Cập nhật fixture migration: `delegation_persistence.rs` (13,14,15,16,18), `p3_caller_provenance_store.rs`.
- `runtime/wind-runtime/tests/projects_control.rs`: list rỗng trung thực; chèn row qua SQLite
  connection thứ hai rồi list/get qua wire path; get missing → NotFound.
- `cargo test -p wind-desktop-app --locked -- --test-threads=1` (ui_contract giữ arity).
- `cargo test -p wind-architecture-tests --locked --no-fail-fast -- --test-threads=1` (19 pass).
- `npx vitest run` + `npm run typecheck` trong `apps/desktop-app`.
- Regenerate + check schema (`cargo run -p wind-cli -- schema generate`, `schema check --dir schemas`).

## Acceptance

- `cargo check -p wind-desktop-app -p wind-runtime -p wind-host -p wind-platform -p wind-adapters --locked` xanh.
- 4 lệnh real (không stub), mock handler projects không còn trên production path.
- Catalog chỉ chứa final output; DB không BLOB; export copy stream + an toàn path; transcode là
  Unsupported typed; `projects_open_folder` không mở path ngoài workspace.
- Mọi gate: targeted tests, ui_contract, architecture (19), vitest, typecheck, schema drift.

## Outcomes

Môi trường đo: worktree-local `target/` (`CARGO_TARGET_DIR` không set), Windows PowerShell.

| Lệnh | Trạng thái | Bằng chứng |
|---|---|---|
| `projects_outputs_list` | **REAL** | `runtime/wind-runtime/src/control/projects.rs:33` (dispatch) → `infrastructure/adapters/wind-adapters/src/projects/catalog.rs:132` (`OutputCatalog::list`) → `apps/desktop-app/src/commands/projects.rs:20` |
| `projects_output_get` | **REAL** | `projects.rs:42` → `catalog.rs:165` (`detail`, `ProjectError::NotFound`) → `commands/projects.rs:26` |
| `projects_open_folder` | **REAL** | `projects.rs:51` → `catalog.rs:170` (`open_folder`, canonicalize + workspace-root check + `SystemFolderOpener`) → `commands/projects.rs:34` |
| `projects_export` | **REAL** (copy/reveal), **PARTIAL** (transcode) | `projects.rs:60` → `catalog.rs:196`; `copy`/`reveal` chạy thật, `transcode` trả `CapabilityUnsupported` có chủ đích |
| Catalog producer | **EMPTY có chủ đích** | chưa có producer (Wave B); `OutputCatalog::register` (`catalog.rs:108`) đã sẵn + test trực tiếp |

Kết quả gate chạy thật:

- `cargo check -p wind-platform -p wind-protocol -p wind-adapters -p wind-runtime -p wind-desktop-app --locked`: PASS, 0 warning.
- `cargo test -p wind-adapters --test projects_catalog ...`: 8 passed (migration 0018 + 4 index, filters/sort, NOT_FOUND, copy byte-identical + không ghi đè, opener inject, path ngoài workspace, transcode Unsupported).
- `cargo test -p wind-platform --locked`: PASS (7 migrations + 5 transactions + unit).
- `delegation_persistence` 15 passed, `p3_caller_provenance_store` 7 passed (fixture cập nhật 18).
- `cargo test -p wind-protocol --locked`: PASS gồm `schema_drift` (schema khớp generation).
- `cargo test -p wind-runtime --lib` handler::tests: 3 passed; `--test projects_control`: 2 passed (list/get qua wire path + typed errors).
- `cargo test -p wind-desktop-app --locked -- --test-threads=1`: 29 unit + p01 (1) + p04 (5 pass, 1 ignored) + `ui_contract` 5 passed.
- `cargo test -p wind-architecture-tests --locked --no-fail-fast -- --test-threads=1`: **19 passed**, 0 failed.
- `npm run typecheck`: PASS; `npx vitest run`: 12 files / **113 tests** PASS.

## Known limitations

- **Catalog rỗng cho tới Wave B**: chưa có producer ghi `projects_outputs` (render/edit pipeline
  chưa tồn tại trong Wave A). UI EMPTY là trạng thái đúng, không phải lỗi. `register` đã sẵn và
  được test trực tiếp.
- `filmSourceTitle` luôn `null`, `posterUrl`/`videoUrl` trả nguyên giá trị DB (chưa có bảng films
  và chưa có producer; xử lý URL/asset protocol thuộc Wave B).
- `projects_export(copy)` đồng bộ (không queue); `jobId` trả về là receipt id, không có job queue.
  `transcode` cố tình Unsupported (ffmpeg wiring không thuộc branch này).
- `projects_export(reveal)` và `projects_open_folder` cùng mở folder chứa output; production spawn
  `explorer.exe <dir>` trong host process, test inject opener giả nên CI không mở cửa sổ.
- Filter/sort của list nằm ở repository/service (test trực tiếp); trên wire `projects_outputs_list`
  không có query theo hợp đồng đóng băng, UI vẫn lọc/sort client-side như Foundation.
- File-size gate: đăng ký 0018 đưa `migration.rs` từ 997 lên **1005 LOC** (>1000) — ghi debt entry
  trong `architecture-debt.toml` (baseline 1005, lý do "tách array ở migration kế tiếp").
  `handler.rs` (998 LOC) chuyển `mod tests` ra `handler/tests.rs` (di chuyển cơ học) để lấy chỗ
  cho dispatch arm mới — cùng cách branch 02-assets đã làm.
- `wiring_debt` của `wind-desktop-app` refresh loc 3952 → **4439** (đo thật; crate vượt ngưỡng drift
  10% sau khi thêm `core/projects.rs` + commands thật). Entry vẫn là "ENTRY POINT, not debt".
- Môi trường worktree chia sẻ `CARGO_TARGET_DIR`: gate cuối chạy với target dir riêng trong
  worktree để tránh artifact cũ giữa các agent.
- Migration 0018 là số kế tiếp **sau 0017 của branch 02-assets**, không có trong base này. Trên một
  database đã được branch 02-assets migrate lên version 17, build này từ chối mở
  (`schema_versions contains unknown migration 17`) — đúng fail-closed của ADR-012; hợp nhất hai
  branch sẽ đưa 0017 vào registry và cả hai chạy theo thứ tự.
