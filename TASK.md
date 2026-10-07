# TASK — desktop/08-film-director

> Format theo `wind_agent_v1.md` mục 38. Agent phải đọc file này trước khi code.

## Task ID

`desktop/08-film-director`

## Branch

`desktop/08-film-director` (worktree `D:\code_ca_nhan\WindAgent-wt-08-director`)

## Base SHA

`6a0a85bbbca1f4727518c53377d799749803fd20`
(`feat(desktop/03-film-core): persistent film project and production pipeline`)

## Goal

Director điều phối production **trên pipeline đã persist** của `desktop/03-film-core`
(`wind_agent_v1.md` mục 12, 30):

- **Plan**: `film_project_create` để lại kế hoạch đã sẵn sàng — Director gán role mặc
  định theo canon UI (`sub-writer`/Writer, `sub-storyboard`/Storyboarder,
  `sub-asset`/Asset Wrangler, `sub-unreal`/Unreal Tech) và persist `agent_id`/`agent_name`
  trên `production_stages` (cột 03 đã có).
- **Run**: `advance` vào `RUNNING` (từ `READY` hoặc `FAILED`) trên stage có agent +
  producer thật → chạy một **agent turn** qua `AgentFacade::chat` (agent runtime hiện có),
  persist kết quả:
  - `story` → ghi beat vào `film_documents(story)` (text thật, đọc bằng `film_story_get`).
  - `script` → ghi scene vào `film_documents(script)` (text thật, `film_script_get`).
  - Các stage khác (kể cả `shooting`/`edit`) không chạy agent, không giả render — đi qua
    state machine thuần của 03; `shooting`/`edit` vẫn `unavailable`.
- **Failures**: agent turn lỗi → persist `FAILED` + `retry_count += 1`; `retry` chạy lại;
  `request_revision` re-open stage (`RUNNING`) và chạy lại kèm note.
- Artifact cuối do state machine 03 khai khi `REVIEW → DONE` (`film://…` logical URI),
  đúng như 03, không tạo artifact giả.

Director **không** tự làm hết việc: nó chỉ chạy stage qua agent runtime và ghi lại kết quả;
render/Unreal/DaVinci vẫn thuộc `desktop/11`, `desktop/12`.

## Owned files

Rust adapters (`wind-adapters`):

- `infrastructure/adapters/wind-adapters/src/film/roles.rs` (mới: registry agent canon +
  `stage_work` — stage nào có producer text thật).
- `infrastructure/adapters/wind-adapters/src/film/director.rs` (mới: persistence phía
  Director trên `FilmStudio`: `assign_default_agents`, `append_story_draft`,
  `append_script_draft`, `mark_stage_failed`, `reopen_stage`).
- `infrastructure/adapters/wind-adapters/src/film/mod.rs` (`pub mod roles; pub mod director;`).
- `infrastructure/adapters/wind-adapters/src/film/studio.rs` (field `pub(crate)` cho module
  `director.rs`; `stage()` trả role theo registry thay vì stage key).
- `infrastructure/adapters/wind-adapters/src/film/pipeline.rs` (Assign resolve
  `agent_name` qua registry khi id thuộc canon).
- `infrastructure/adapters/wind-adapters/tests/film_core.rs` (test cho plan/failed/reopen/draft;
  cập nhật 1 assertion `agent_name`).

Rust runtime (`wind-runtime`):

- `runtime/wind-runtime/src/composition/film_director.rs` (mới: service `FilmDirector`).
- `runtime/wind-runtime/src/composition/mod.rs` (`pub(crate) mod film_director;`).
- `runtime/wind-runtime/src/control/handler.rs` (`films: Arc<FilmStudio>`, `director: FilmDirector`,
  1 dispatch arm đổi tham số).
- `runtime/wind-runtime/src/control/film.rs` (`dispatch(studio, director, request)`;
  `pipeline_update` qua director; `project_create` gọi `plan_project` rồi đọc lại project).
- `runtime/wind-runtime/tests/film_control.rs` (harness thêm scripted provider; 2 assertion
  cập nhật theo semantics mới).
- `runtime/wind-runtime/tests/film_director.rs` (mới: e2e director qua control plane).

Tài liệu:

- `TASK.md` (file này).

## Allowed shared files

Chỉ những file trên. Không sửa `bindings.ts`, `commands.ts`, `main.rs`, `migrations/**`,
`shared/**`, `features/**` (không cần — PipelinePage đã expose đủ 7 thao tác).

## Forbidden files

- `migrations/sqlite/**` (không cần migration: story/script dùng `film_documents` có sẵn,
  artifact vẫn do 03 khai).
- `apps/desktop-app/**` (không có UI affordance nào thiếu cho director actions).
- Mọi thứ ngoài worktree.

## Contracts

- `film_pipeline_update` response vẫn là `PipelineStageView[]` (không đổi wire).
- Agent registry canon (khớp `features/film/state.tsx:23-29`):
  `sess-a1b2c3`/Film Director/Orchestrator; `sub-writer`/Writer/Story · Script;
  `sub-storyboard`/Storyboarder/Storyboard · Panels; `sub-asset`/Asset Wrangler/Assets · Registry;
  `sub-unreal`/Unreal Tech/Scene setup · Shooting.
- Default assignment theo canon mock `features/film/mocks/core.ts:46-60`:
  idea/story/script → `sub-writer`; storyboard → `sub-storyboard`; assets → `sub-asset`;
  scene_setup/character_acting → `sub-unreal`; còn lại `null`.
- Session: một session director cho mỗi film (`session.create` idempotent key
  `director-session:{film_id}`), turn key suy từ idempotency key của control request.
- Không network: test dùng scripted provider (`scenario = "text-basic"`, pattern `g03_chat.rs`).

## Implementation

### Adapters

1. `roles.rs`: `DirectorAgent { id, name, role }`, `DIRECTOR_AGENTS`, `agent(id)`,
   `default_agent(stage_key)`, `role_of_agent(id)`, `stage_work(key) -> Option<StageWork>`
   (`Story`/`Script`).
2. `director.rs`: `impl FilmStudio` —
   - `assign_default_agents(film_id)` (một transaction, chỉ stage `agent_id IS NULL`).
   - `append_story_draft(film_id, stage_key, text)` / `append_script_draft(...)`: merge vào
     document hiện có, id/version deterministic `beat-{stage_key}-{n}` / `scene-{stage_key}-{n}`,
     giữ nguyên nội dung người dùng đã viết.
   - `mark_stage_failed(film_id, stage_id)`: `state=FAILED`, `retry_count += 1`.
   - `reopen_stage(film_id, stage_id)`: `state=RUNNING`.
3. `pipeline.rs` Assign: `agent_name` = tên canon nếu id thuộc registry, ngược lại giữ id.
4. `studio.rs` `stage()`: role = canonical role nếu biết, ngược lại stage key (như 03).

### Runtime

`FilmDirector { runtime: Arc<WindRuntime>, studio: Arc<FilmStudio>, workspace_root: PathBuf }`:

- `plan_project(film_id)` → `assign_default_agents`.
- `apply(film_id, operation, key)`:
  1. đọc pipeline trước để biết state + stage key;
  2. `studio.update_pipeline(operation)`;
  3. quyết định chạy agent nếu: stage có `agent_id`, `stage_work(key)` là `Story`/`Script`,
     và operation là `advance` (previous READY/FAILED), `retry`, hoặc `request_revision`
     (kèm reopen + note);
  4. chạy `run_stage_work`: mở/ tái dùng director session, `AgentFacade::chat` với prompt
     stage-specific, thu text qua consumer; thành công → append draft; lỗi/không Completed →
     `mark_stage_failed` (không trả lỗi wire: state FAILED là kết quả đã persist);
  5. trả pipeline đọc lại từ DB.
- `control/handler.rs`: `RuntimeControl` giữ `Arc<FilmStudio>` + `FilmDirector`; tạo director
  với `workspace_root`.
- `control/film.rs`: `pipeline_update` → director; `project_create` → create + plan + đọc lại.

## Tests

- `wind-adapters/tests/film_core.rs`: default assignment persist; `mark_stage_failed` +
  `reopen_stage`; `append_story_draft`/`append_script_draft` merge không mất nội dung cũ;
  Assign resolve tên canon; create (thuần adapter) vẫn không tự gán agent.
- `wind-runtime/tests/film_director.rs` (scripted `text-basic`, loopback control):
  1. create → plan gán đúng role canon (story=sub-writer/Writer, storyboard=sub-storyboard/
     Storyboarder, assets=sub-asset/Asset Wrangler, scene_setup=sub-unreal/Unreal Tech,
     lighting/camera null);
  2. full advance story stage: advance×4 → agent chạy (story doc có text), REVIEW rồi DONE,
     artifact `story` v1 xuất hiện trong `film_artifacts_list`;
  3. script stage: advance×2 → script doc có scene từ agent;
  4. failure + retry: runtime không provider → advance vào RUNNING → FAILED, retryCount 1;
     `retry` → chạy lại → FAILED, retryCount 3 (1 lần lỗi + 1 lần retry op + 1 lần lỗi);
  5. revision: story → REVIEW, `request_revision` → RUNNING + review revision_requested,
     doc beat thứ 2; advance×2 → DONE artifact v2.
- `film_control.rs`: harness dùng scripted provider để retry thật sự chạy agent;
  `agent_name` giờ là tên canon ("Writer" thay vì "sub-writer").

## Acceptance

- `cargo check -p wind-runtime -p wind-desktop-app -p wind-host --locked` xanh.
- Test target đã chạm xanh; `cargo test -p wind-desktop-app`, architecture 19/19,
  `npx vitest run` + `npm run typecheck` xanh (frontend không đổi).
- Không migration mới, không dependency mới, không file >1000 LOC.

## Known limitations

- Producer text thật hiện chỉ có `story` và `script` (đúng chỗ có document sink). Các stage
  khác (idea, storyboard, assets, …) đi qua state machine 03, agent không chạy — chờ
  `desktop/11`/`12` (Unreal/DaVinci) hoặc branch có sink riêng. Hệ quả: `request_revision`
  trên stage không có producer chỉ ghi review state (như 03), **không** re-open — re-open
  một stage không có việc để chạy sẽ bỏ nó ở RUNNING vô định.
- `retryCount` đếm cả lần lỗi (director +1) lẫn retry op (03 +1), nên một retry thất bại
  tăng 2. Ghi nhận để wave sau thống nhất semantics nếu cần.
- Director session dùng chung một session/film (`director-session:<film_id>`); chưa tách
  sub-agent riêng cho từng stage (delegation runtime thuộc branch khác).
- `StageDetail.logs` vẫn rỗng: chưa có bảng log (không thêm migration ở branch này).
- Prompt gửi agent là text thuần; không parse JSON có cấu trúc từ model — draft được ghi
  nguyên văn vào beat/scene (không suy diễn cấu trúc model không trả).

## Trạng thái capability (REAL/PARTIAL)

| Capability | Trạng thái | Bằng chứng |
|---|---|---|
| Build production plan (assign default roles, persist) | REAL | `wind-adapters/src/film/director.rs:20` + `wind-runtime/src/control/film.rs:58` |
| Assign agents (explicit, canon name) | REAL | `wind-adapters/src/film/pipeline.rs:165` + `roles.rs:19` |
| Run stage work through agent runtime | REAL (story/script) | `composition/film_director.rs:69,144` |
| Inspect stage output | REAL (đọc document/artifact có sẵn) | `film_story_get`/`film_script_get`/`film_artifacts_list` |
| Request revision (re-open + re-run) | REAL (story/script) | `film_director.rs:86,109` + `director.rs:120` |
| Advance stage | REAL | `film_director.rs:69` + 03 state machine |
| Handle failures (FAILED + retry_count) | REAL | `wind-adapters/src/film/director.rs:110` |
| Retry (re-run) | REAL (story/script) | `film_director.rs:69,144` |
| Declare final (artifact on REVIEW→DONE) | REAL (logical URI, như 03) | `wind-adapters/src/film/pipeline.rs:266` |
| Render/shooting/edit | PARTIAL có chủ đích | `studio.rs:shooting/edit` — `unavailable` |

## Kết quả gate (chạy thật, không commit)

| Gate | Kết quả |
|---|---|
| `cargo check -p wind-runtime -p wind-desktop-app -p wind-host --locked` | PASS |
| `cargo build -p wind-host -p wind-router --locked` | PASS |
| `cargo test -p wind-adapters --test film_core --locked -- --test-threads=1` | PASS — 11/11 |
| `cargo test -p wind-runtime --test film_control --locked -- --test-threads=1` | PASS — 3/3 |
| `cargo test -p wind-runtime --test film_director --locked -- --test-threads=1` | PASS — 5/5 |
| `cargo test -p wind-runtime --lib --locked -- --test-threads=1` | PASS — 71/71 |
| `cargo test -p wind-desktop-app --locked -- --test-threads=1` | PASS — 29 unit + p01 1/1 + p04 5/5 (1 ignored) + ui_contract 5/5 |
| `cargo test -p wind-architecture-tests --locked --no-fail-fast -- --test-threads=1` | PASS — 19/19 |
| `npx vitest run` | PASS — 12 files / 112 tests |
| `npm run typecheck` | PASS |
| `cargo fmt --check` (2 crate chạm) | File mới sạch; các diff còn lại là pre-existing (toolchain rustfmt mới hơn, vd `repository.rs`, `studio.rs` dòng cũ) |
