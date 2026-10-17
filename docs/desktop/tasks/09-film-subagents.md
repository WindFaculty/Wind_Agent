# TASK — desktop/09-film-subagents

> Format theo `wind_agent_v1.md` mục 38. Agent phải đọc file này trước khi code.

## Task ID

`desktop/09-film-subagents`

## Branch

`desktop/09-film-subagents` (worktree `D:\code_ca_nhan\WindAgent-wt-09-subagents`)

## Base SHA

`fa08ea7` (`feat(desktop/08-film-director): director service over the persisted pipeline`)
— base branch `desktop/08-film-director`, tip đã rebase vào worktree này.

## Goal

`wind_agent_v1.md` mục 12, 31: specialist worker agents cho film production —
Writer, Storyboard, Asset, Character, Scene, Lighting, Camera, Unreal, Audio,
Editor, Reviewer — dưới dạng **registry** (`FilmAgentRole`), không hard-code 11.
Director instantiate worker theo project, chạy stage qua agent runtime hiện có
(`AgentFacade::chat` — production path của 08), persist output vào document/artifact
đã có. Role không sản xuất được trong môi trường này vẫn **assignable** nhưng
advance path trả typed unavailable nêu tên branch sở hữu.

Recon (file:line):

- `wind-adapters/src/film/roles.rs:19` — 5 UI-canon agents, `stage_work` chỉ
  `story`/`script` (`:90`).
- `wind-adapters/src/film/director.rs:20` — `assign_default_agents`,
  `:55`/`:82` append story/script draft, `:110` mark failed, `:120` reopen.
- `wind-runtime/src/composition/film_director.rs:69` — `apply` chạy một agent
  turn qua `AgentFacade::chat` (`:144`) trong session chung
  `director-session:<film>` (`:151`).
- `wind-adapters/src/film/studio.rs:37` — 14-stage pipeline; `:465`/`:476`
  shooting/edit `unavailable` nêu branch; `wind-adapters/src/film/pipeline.rs:165`
  Assign resolve tên canon; `:266` artifact khai khi REVIEW→DONE (03).
- `wind-runtime/src/delegation/mod.rs:61` — scheduler DAG của WA04 **cố định lúc
  `open`**, worker chạy trên thread nền; `facade/delegation.rs:239` `delegate`
  trả về trước khi worker xong. Pipeline update là control op đồng bộ, output
  phải có ngay khi response trả về (08 tests), nên một stage turn một chat turn
  dùng `AgentFacade::chat` — không dựng scheduler mới, không plan song song.

## Owned files

`wind-adapters`:

- `src/film/roles.rs` — `FilmAgentRole` + `ROLE capability` + `StageProduction`
  + `FilmRoleRegistry` (canon 11 role + custom), giữ nguyên lớp UI canon
  `DirectorAgent`/`DIRECTOR_AGENTS` và các free function 08.
- `src/film/director.rs` — `assign_worker` (persist worker do Director
  instantiate on-demand).
- `src/film/mod.rs` — export type mới.
- `tests/film_core.rs` — test registry shape, typed unavailable, custom role,
  `assign_worker`.

`wind-runtime`:

- `src/composition/film_director.rs` — registry field; on-demand instantiation
  khi advance/retry/revision stage chưa có agent; quyết định producer bằng
  `StageProduction`; worker session riêng theo role (`film-worker:<film>:<role>`);
  prompt theo role.
- `tests/film_director.rs` — harness giữ `Arc<WindRuntime>`; test worker session
  thật + reuse, test non-producer assignable nhưng không chạy agent.

Tài liệu: `TASK.md` (file này).

## Allowed shared files

Chỉ các file trên.

## Forbidden files

- `migrations/sqlite/**` (không cần migration: role là code; assignment nằm trên
  `production_stages`, output nằm trong `film_documents` có sẵn).
- `apps/desktop-app/**` (không có UI affordance nào thiếu: PipelinePage đã render
  agentName, CharactersPage/PipelinePage đã hiển thị assignment).
- `main.rs`, `bindings.ts`, `commands.ts`, `shared/**`, `features/**` — không đổi.
- Mọi thứ ngoài worktree.

## Contracts

- `film_pipeline_update` response vẫn là `PipelineStageView[]` (không đổi wire).
- Registry canon 11 role khớp `wind_agent_v1.md` mục 31; 4 worker id của UI canon
  giữ nguyên (`sub-writer`/`sub-storyboard`/`sub-asset`/`sub-unreal`) để 08 và
  frontend không đổi.
- Worker id mới: `sub-character`, `sub-scene`, `sub-lighting`, `sub-camera`,
  `sub-audio`, `sub-editor`, `sub-reviewer`.
- Role capability: `Text` sản xuất được text khi stage có sink
  (`story`/`script` — 08); các capability engine (`Unreal`, `Audio`, `Video`,
  `Image`, `Asset`) trả `StageProduction::Unavailable { branch }`.
- Stage nào không role nào sở hữu (`final`, custom stage) → `Unassigned`, đi
  qua state machine 03 như cũ.
- Session: một worker session thật mỗi (film, role), idempotent key
  `film-worker:{film_id}:{role_key}`; turn key suy từ idempotency key như 08.
  Không thêm bảng/store song song.
- Không network: test dùng scripted provider (`text-basic`).

## Implementation

### Adapters

1. `roles.rs`:
   - `RoleCapability { Text, Image, Asset, Unreal, Audio, Video }`.
   - `FilmAgentRole { key, worker_id, label, display_role, description, prompt,
     stages, capability, owner_branch }`; `FILM_AGENT_ROLES: [..; 11]`.
   - `StageProduction { Producible(StageWork), Unavailable { role, branch },
     Unassigned }`.
   - `FilmRoleRegistry { canon(), register(), roles(), role(), by_worker_id(),
     for_stage(), role_for(stage, agent), production_for(stage, agent) }`.
   - Free function 08 giữ nguyên hành vi: `default_agent` vẫn là UI canon;
     `agent_name`/`role_of_agent` resolve thêm 7 role mới.
2. `director.rs`: `assign_worker(film_id, stage_id, worker_id, label)` — một
   transaction qua `mutate_stage`, đúng đường persist 08.
3. `pipeline.rs`/`studio.rs`: không đổi (đi qua `agent_name`/`role_of_agent`).

### Runtime

`FilmDirector` thêm `roles: FilmRoleRegistry` (canon trong `new`):

1. `apply`: xác định stage + `runs` (advance từ READY/FAILED, retry, revision);
   nếu stage chưa có agent và registry có role cho stage key → `assign_worker`
   **trước** `update_pipeline` (để response đọc lại thấy assignment).
2. Sau `update_pipeline`, resolve `production_for(stage.key, agent_id)`:
   - `Producible` + `runs` → chạy turn trong session role, prompt role, persist
     draft story/script (nguyên 08 persistence).
   - `Unavailable` → không chạy gì (state machine 03 vẫn đi tiếp); đây là typed
     path nêu branch.
   - `Unassigned` → như 08.
3. `run_agent_turn` nhận `Option<&FilmAgentRole>`; session key
   `film-worker:{film_id}:{role.key}` thay cho director session chung.

## Tests

- `wind-adapters/tests/film_core.rs`:
  1. registry canon 11 role, label/worker_id, `production_for` story/script =
     Producible, shooting/edit = Unavailable nêu `desktop/11-film-unreal` /
     `desktop/12-film-davinci`, final = Unassigned;
  2. custom role: `register` thêm/ghi đè, `for_stage`, `production_for` với
     custom worker vẫn theo sink;
  3. `assign_worker` persist agent_id/agent_name và đọc lại thấy.
- `wind-runtime/tests/film_director.rs` (scripted `text-basic`, loopback):
  4. advance story rồi script → worker Writer chạy trong **một session thật**
     (`runtime.sessions.list`), dùng lại cùng session; draft story/script persist;
  5. advance lighting (không có agent sau plan) → on-demand gán
     `sub-lighting`/`Lighting Agent`, advance tiếp vẫn không tạo session/turn
     nào (non-producer honest-unavailable);
  6. giữ nguyên 5 test 08 xanh.

## Acceptance

- `cargo check -p wind-runtime -p wind-desktop-app -p wind-host --locked` xanh.
- `cargo test -p wind-adapters --test film_core`, `cargo test -p wind-runtime
  --test film_director`, `cargo test -p wind-runtime --test film_control` xanh.
- `cargo test -p wind-desktop-app`, architecture 19/19 xanh (frontend không đổi,
  `npx vitest` chỉ chạy nếu chạm frontend — không chạm).
- Không migration mới, không dependency mới, file mới ≤700 LOC.

## Known limitations

- Producer text thật vẫn chỉ Writer (`story`/`script`). Storyboard/Asset/
  Character/Reviewer chưa có sink có endpoint để đọc; Unreal/Audio/Editor thuộc
  desktop/11,10,12. Ghi rõ trong `owner_branch` thay vì bịa output.
- WA04 delegation DAG scheduler không được engage cho stage turn: plan cố định
  lúc open, worker chạy nền, còn `film_pipeline_update` là op đồng bộ trả về
  pipeline đã persist (08 tests). Worker dùng `AgentFacade::chat` — agent runtime
  hiện có — trong session thật; không viết scheduler mới.
- Custom role chưa có command đăng ký: `FilmRoleRegistry::register` mở ở tầng
  registry (test), operator-assigned worker id lạ vẫn nhận tên = id (như 08).
- Worker session không có title trong `SessionSummary`; danh tính worker nằm ở
  idempotency key + prompt ("You are the Writer..."). điều hướng session list
  thuộc desktop/01.
- Không thêm cột branch vào `StageDetail.logs` (vẫn rỗng, như 08).

## Trạng thái capability (REAL/PARTIAL)

| Capability | Trạng thái | Bằng chứng |
|---|---|---|
| Role registry 11 canon + custom | REAL | `roles.rs:117` (`FILM_AGENT_ROLES`), `roles.rs:313` (`register`) |
| Director instantiate worker per stage on demand | REAL | `film_director.rs:88,117-125` → `director.rs:112` (`assign_worker`) |
| Producer role runs + persists | REAL (Writer: story/script) | `film_director.rs:183` (`run_agent_turn`) + `append_*_draft` |
| Non-producer typed unavailable + owning branch | REAL | `roles.rs:270` (`StageProduction`), `roles.rs:355` (`production_for`) |
| Workers visible as real sessions/turns | REAL | session `film-worker:<film>:<role>` (`film_director.rs:192`); test `film_director.rs:340` |
| Storyboard/Asset/Character/Review/engine production | PARTIAL có chủ đích | `production_for` trả `Unavailable`, branch named trong `FILM_AGENT_ROLES` |

## Kết quả gate (chạy thật, không commit)

| Gate | Kết quả |
|---|---|
| `cargo check -p wind-runtime -p wind-desktop-app -p wind-host --locked` | PASS |
| `cargo build -p wind-host -p wind-router --locked` | PASS |
| `cargo test -p wind-adapters --test film_core --locked -- --test-threads=1` | PASS — 14/14 |
| `cargo test -p wind-runtime --test film_director --locked -- --test-threads=1` | PASS — 7/7 (5 test 08 + 2 mới) |
| `cargo test -p wind-runtime --test film_control --locked -- --test-threads=1` | PASS — 3/3 |
| `cargo test -p wind-runtime --lib --locked -- --test-threads=1` | PASS — 71/71 |
| `cargo test -p wind-desktop-app --locked -- --test-threads=1` | PASS — 29 unit + p01 1/1 + p04 5/5 (1 ignored) + ui_contract 5/5 |
| `cargo test -p wind-architecture-tests --locked --no-fail-fast -- --test-threads=1` | PASS — 19/19 |
| `npx vitest run` | KHÔNG chạy — frontend không đổi |
| `rustfmt --check` (file mới/sửa) | PASS — `roles.rs`, `director.rs`, `film_director.rs` sạch; `film_core.rs` chỉ còn diff pre-existing của 03/08 (toolchain rustfmt mới hơn) |

