# Desktop V1 — Resume Ledger

Cập nhật: Wave A, các branch desktop/01–12, đã tích hợp vào `desktop/00-foundation`; branch 12 merge commit `f33b577`. Gates sau mỗi merge được ghi ở các mục 4d–4o.

## 1. Điểm neo

| Mục | Giá trị |
|---|---|
| Foundation branch | `desktop/00-foundation` (main repo, `019f054`) — **đã rebase lên `main`** |
| DESKTOP_BASE_SHA | `460431984dd7b58e31d9ad1197b58bb0e451be8e` (12 branch 01–12 vẫn bám SHA này) |
| Baseline trước khi thay UI | `faf47564e6f16fb9b5689ec0779476a355f09ebe` (main gốc) |
| `main` | `82c3bcc` — đã chứa foundation + branch 13 + 3 commit local-model |
| Docs | `docs/desktop/{BASELINE,OWNERSHIP,ARCHITECTURE,STATUS}.md` |
| Evidence | `evidence/desktop-v1/{baseline,foundation}/` |

**`main` không còn là `faf4756`.** Nó đã đi tiếp: `375413f` (branch 13) + `cbddb0a` +
`f2498f2` + `82c3bcc`. Trước khi rebase, `main` và `desktop/00-foundation` **không phải
ancestor của nhau** (mỗi bên lệch 4 commit). Nay `desktop/00-foundation` đã nằm trên
`main`: `82c3bcc` → 4 commit ledger → B-01 `9d74422` → `019f054`. Một xung đột duy nhất
(`architecture-debt.toml`); branch 01–12 không bị đụng vì chúng không dựa vào
`desktop/00-foundation`.

## 2. Đã hoàn thành

**Phase 0 — Baseline Freeze** và **Phase 1 — Foundation**: ĐẠT toàn bộ gate mục 22
(112 tests, typecheck/lint/build, ui_contract, architecture 19/19 sau khi tách `state.rs`,
app thật chạy + screenshot). Chi tiết: `BASELINE.md`, `ARCHITECTURE.md`.

## 3. Các branch song song (worktree riêng, đã commit, đã verify)

| # | Branch | SHA | Nội dung chính | Worktree |
|---|---|---|---|---|
| 01 | `desktop/01-agent-runtime` | `35444f5` | 14 lệnh `agent_*` thật qua control plane; đã tích hợp tại `99053ca`, follow-up `8f1dd33` + `59f47d7` | `WindAgent-wt-01-agent` |
| 02 | `desktop/02-assets` | `9c2bac7` | Asset library: đã tích hợp tại `d85d0cf`; migration đổi từ 0017 sang 0019 | `WindAgent-wt-02-assets` |
| 03 | `desktop/03-film-core` | `6a0a85b` | Film project + pipeline persistence (migration 0020), 18 lệnh; tích hợp tại `07df06e` | `WindAgent-wt-03-film` |
| 04 | `desktop/04-projects` | `ed84c9c` | Final output catalog (migration gốc 0018 → 0021 khi hợp nhất); tích hợp tại `06f9371` | `WindAgent-wt-04-projects` |
| 05 | `desktop/05-router-dashboard` | `53e3aa3` | Router telemetry thật; đã tích hợp tại `72e3097` | `WindAgent-wt-05-router-dash` |
| 06 | `desktop/06-router-provider` | `1d01aba` | Multi-provider admin trên RouterConfig thật; credential chỉ lưu ref; tích hợp tại `7a697ef` | `WindAgent-wt-06-router-prov` |
| 07 | `desktop/07-settings` | `f93acbd` | Settings catalog thật; đã tích hợp tại `f236ba2` | `WindAgent-wt-07-settings` |
| 08 | `desktop/08-film-director` | `fa08ea7` | Director service: plan, assign, advance/retry/revision cho story/script; tích hợp tại `2189546` | `WindAgent-wt-08-director` |
| 09 | `desktop/09-film-subagents` | `cd2d55e` | FilmRoleRegistry 11 vai + custom; worker theo yêu cầu; tích hợp tại `7998a15` | `WindAgent-wt-09-subagents` |
| 10 | `desktop/10-film-recording` | `0d5af3b` | Capture thành production path (7 lệnh mới + attach artifact); tích hợp tại `799c005` | `WindAgent-wt-10-recording` |
| 11 | `desktop/11-film-unreal` | `f17b66d` | Unreal plugin + render dispatch thật (0019 → 0022); tích hợp tại `a380dbd` | `WindAgent-wt-11-unreal` |
| 12 | `desktop/12-film-davinci` | `913eafd` | DaVinci Resolve Edit: scripting → in-app bridge → EDL handoff; `film_edit_get` + `film_edit_submit`; migration `0023`; merge `f33b577` | `WindAgent-wt-12-davinci` |
| 13 | `desktop/13-local-model-runtime-contract` | `375413f` | Port `LocalModelRuntime` + trace bền + 8 lệnh `decision_*` — **đã merge vào `main`, branch đã xoá** | — |

Branch 13 không còn là ref, nhưng **không phải mất mát**: `375413f` là ancestor của
`main`. Một entry có SHA mà không có ref là trạng thái bình thường sau merge, không phải
ledger nói sai. Ngược lại, `main` đã đi tiếp 3 commit trên hướng local-model mà mục 4
dưới đây vẫn ghi là "chưa làm".

Mỗi branch: desktop-app tests (p01/p04/ui_contract), architecture gates 19/19, frontend vitest
112–117 tests đều xanh khi verify độc lập (p01/p04 cần `cargo build -p wind-host -p wind-router` trước).

## 4. Chưa làm

- `main` đã chạy tiếp hướng local-model **ngoài các branch này**: `cbddb0a` (3-tier safety
  layer), `f2498f2` (chốt `Deem-9B-v1 Q4_K_M` trên llama-server), `82c3bcc` (workspace
  benchmark). Nghĩa là `14`/`15` không còn là "chưa làm" — chúng đang chạy trên `main`, và
  `main` **không** phải ancestor của `desktop/00-foundation` (ngược lại cũng đúng):
  hai nhánh lệch nhau 4 commit mỗi bên, chênh lệch code chỉ là phần local-model.
- Tích hợp Wave A 01–12 đã merge vào `desktop/00-foundation` tại `f33b577`; gate 12 ở mục 4o.
  Resolve lưu EDL hoặc timeline URI trong Edit job; V1 chưa tạo video final nên không ghi các giá trị này vào Projects outputs.

### 4a. Bảng renumber migration — đo lại, không chép kế hoạch cũ

Kế hoạch cũ ghi `04→0019, 11→0020, 12→0021, 13→0022`. Sai, vì nó không biết hai điều:
`main` đã chiếm **0018** (`0018_local_decision_trace.sql`, commit `375413f`), và branch 01
có thêm `0017_turn_lease.sql` mà lúc đó chưa tồn tại. Đo bằng
`git diff --name-status --diff-filter=A 4604319 <branch> -- migrations/sqlite`:

| Branch | File mới tự thêm | Ghi chú |
|---|---|---|
| 01 | `0017_turn_lease.sql` | |
| 02 | `0019_assets.sql` | đổi số vì 0017 là turn lease và 0018 là local decision |
| 03 | `0018_film_core.sql` → `0020_film_core.sql` | **08/09/10/11/12 thừa hưởng file này** (base của chúng là 03) |
| 04 | `0018_projects_outputs.sql` → `0021_projects_outputs.sql` | sau Film Core |
| 05/06/07 | — | không thêm migration |
| 11 | `0019_film_render.sql` → `0022_film_render.sql` | phần delta của riêng 11 |
| 12 | `0019_film_edit.sql` → `0023_film_edit.sql` | phần delta của riêng 12 |
| 13 | `0018_local_decision_trace.sql` | đã ở `main` |

Số cuối cùng, theo đúng thứ tự merge (0018 đã bị `main` chiếm, nên dãy mới bắt đầu từ 0019):

```text
01 turn_lease        -> 0017   (giữ nguyên)
02 assets            -> 0019
03 film_core         -> 0020   (08/09/10 đi kèm, không thêm số)
04 projects_outputs  -> 0021   (trước 11/12: 12 cần Projects catalog có trước)
11 film_render       -> 0022
12 film_edit         -> 0023
```

Sáu file, không phải bốn như kế hoạch cũ.

### 4c. Chốt contract tên capability và suite còn đỏ

Cả hai đều **đã kiểm bằng cách stash thay đổi của mình rồi chạy lại**, không phải suy đoán:

- `delegation_join_production` (wind-runtime): 7 test đỏ, "the fan-out never finished".
  `ke_hoach.md` P01 của phiên 2026-10-16 ghi cùng kết luận bằng một lần stash độc lập — hai
  nguồn, cùng một kết quả.
- Capability name chuẩn là `CAPABILITY.toml.id`, không phải `root`: ví dụ `services/router/CAPABILITY.toml:3-4`
  khai `id = "router"`, `root = "services/router"`; `architecture.rs:21-51` đối chiếu catalog theo
  crate member rồi trả `id`, và `architecture.rs:493-499` kiểm contract này. Vì vậy đã đổi expected
  của P21 và P18 từ tên zone sang ID.
- P18 `planner_routing` xanh sau đổi expected: 1 suite pass (186.03s). P21 `p21_acceptance` còn
  3 mismatch về ý nghĩa route, không còn 17 mismatch tên: `feature-python-symbols` → `agent`
  (expected `intelligence`), `arch-intelligence-doc` → `agent` (expected `intelligence`),
  `reg-dirty-index` → `features` (expected `intelligence`). Chưa đổi ba expected này; cần xác định
  owner theo chức năng trước khi sửa planner hoặc fixture.

### 4d. Gate checkpoint sau merge 01

- Pass: `cargo check -p wind-desktop-app -p wind-runtime -p wind-host`; `cargo fmt --all --check`;
  catalog check; architecture 19/19; frontend typecheck và Vitest 113/113; protocol 31/31;
  adapter `agent_cas` 6/6, `session_message_window` 5/5, `stale_commit` 2/2; `planner_routing` 1/1.
- Còn đỏ / chưa kết luận: P21 còn 3 route mismatch như mục 4c; `delegation_join_production` treo
  (đã ngắt, cùng lỗi fan-out đã ghi ở trên); `wind-runtime` full test bị sandbox `POLICY_DENIED` ở
  `context_economics_probe`; `wind-platform` 91 pass, 1 AppContainer profile error `0x80070002`;
  `wind-desktop-app` test không có output sau hơn 5 phút nên đã ngắt, không tính là pass.

### 4e. Gate checkpoint sau merge 02

- Pass: `cargo fmt --all --check`; catalog 21 capability; `cargo check -p wind-desktop-app -p wind-runtime -p wind-host` (14 crates); protocol 31/31; adapter assets/migration/provenance 29/29; runtime `assets_control` 3/3; frontend typecheck và Vitest 113/113; architecture 19/19 sau khi cập nhật desktop LOC lên 5,420.
- Migration dãy 0017 turn lease → 0018 local decision → 0019 assets được kiểm qua migration runner và các test adapter.
- `wind-platform` vẫn 91 pass, 1 AppContainer profile error `0x80070002`, cùng lỗi đã có trước merge; ba mismatch route P21 ở mục 4c vẫn đang mở.

### 4f. Gate checkpoint sau merge 07

- Pass: `cargo fmt --all --check`; catalog 21 capability; compile 14 crates; protocol 32/32; runtime `settings_set` 1/1; platform `space` 4/4; desktop app lib 43/43; frontend typecheck và Vitest 113/113; architecture 19/19 sau khi cập nhật desktop LOC lên 6,798.
- Full `wind-platform` vẫn có lỗi AppContainer đã ghi ở 4e; P21 còn ba mismatch route tại 4c.

### 4g. Gate checkpoint sau merge 05

- Pass: `cargo fmt --all --check`; schema JSON hợp lệ; protocol 32/32; runtime router unit 10/10 và integration `router_telemetry` 9/9; adapter `provider_health_store` 3/3; desktop app lib 43/43; compile 15 crates; frontend typecheck và Vitest 113/113; catalog 21 capability; architecture 19/19.
- `delegation_join_production` vẫn không thoát sau gần 4 phút, không có output; đã ngắt đúng tiến trình test của phiên này. Đây là suite fan-out đỏ đã ghi trước integration. `wind-platform` vẫn có AppContainer error; P21 vẫn còn ba mismatch tại 4c.

### 4h. Gate checkpoint sau merge 06

- Pass: `cargo fmt --all --check`; frontend typecheck và Vitest 113/113; catalog 21 capability; architecture 19/19 sau khi cập nhật desktop LOC lên 8,458.
- `cargo test -p wind-desktop-app --lib --locked -- --test-threads=1`: 55 pass, 1 fail tại `apps/desktop-app/src/core/router_v1/tests.rs:313`; bài kiểm chứng non-disclosure gọi `CredWriteW` và môi trường trả mã 1312. Audit trước đã phân loại cùng lỗi này là `ENVIRONMENT_FAILURE` (`audit/2026-10-03/build_report.py:97-100`, `failures_classified.json:63-70`). Không đổi test hoặc bỏ qua assertion.
- Production mock bootstrap bỏ registrar router; provider và dashboard fixtures chỉ được đăng ký trong test harness. `architecture-debt.toml` dùng đúng LOC đo bởi architecture gate.
- `wind-platform` vẫn có AppContainer error; `delegation_join_production` vẫn treo như mục 4g; P21 còn ba mismatch route tại 4c. Kế tiếp: merge 03, rồi 04, 08 → 09 → 10 → 11 → 12.

### 4i. Gate checkpoint sau merge 03

- Pass: `cargo check -p wind-desktop-app -p wind-runtime -p wind-host -p wind-platform -p wind-adapters --locked` (14 crates); `cargo fmt --all --check`; schema generate/check (7 artifacts); protocol 32/32; adapter `film_core` 10/10, migration-upgrade tests 22/22; platform migrations 7/7; runtime `film_control` 3/3; desktop `ui_contract` 5/5; frontend typecheck và Vitest 113/113; catalog 21 capability; architecture 19/19 với desktop LOC 8,805.
- `cargo test -p wind-desktop-app --locked -- --test-threads=1` dừng ở lib: 55 pass, 1 fail trong credential non-disclosure tại `apps/desktop-app/src/core/router_v1/tests.rs:325`, do `CredWriteW` trả mã 1312. Audit 2026-10-03 đã phân loại cùng mã này là lỗi môi trường (`audit/2026-10-03/build_report.py:97-100`). Cargo fail-fast nên integration target chưa chạy; `ui_contract` được chạy riêng và đạt 5/5.
- Film migration được đặt ở `0020_film_core.sql` sau 0017 turn lease, 0018 local decision và 0019 assets; protocol allowlist có 75 method, schema được regenerate từ contract. P21 còn ba mismatch route tại 4c. Kế tiếp: merge 04, rồi 08 → 09 → 10 → 11 → 12.

### 4j. Gate checkpoint sau merge 04

- Pass: `cargo fmt --all --check`; catalog 21 capability; schema check 7/7; architecture 19/19 với desktop LOC 8,885; compile 14 crates (không warning sau khi bỏ helper `not_implemented` chết); adapter `projects_catalog` 8/8, delegation/provenance 22/22; platform migrations 7/7; runtime `projects_control` 2/2; protocol 32/32; desktop `ui_contract` 5/5; frontend typecheck và Vitest 114/114.
- Projects catalog đăng ký qua `OutputCatalog`; migration đã đổi sang `0021_projects_outputs.sql`; allowlist có 79 method và schema được regenerate. Production bootstrap không đăng ký Projects mocks; chúng chỉ còn trong test harness.
- Full `wind-desktop-app` test chưa đạt: lần chạy có skip credential test treo im lặng hơn 5 phút và đã ngắt, không tính là pass. Lần chạy đầy đủ trước đó dừng ở 55 pass/1 fail tại credential non-disclosure do `CredWriteW` trả mã 1312; cùng lỗi đã được phân loại là môi trường ở `audit/2026-10-03/build_report.py:97-100`. P21 vẫn còn ba mismatch route tại 4c; `delegation_join_production` và AppContainer issue vẫn mở như 4g–4i. Kế tiếp: 09 → 10 → 11 → 12.

### 4k. Gate checkpoint sau merge 08

- Pass: `cargo fmt --all --check`; catalog 21 capability; `cargo check -p wind-runtime --locked` (22 crates); architecture 19/19; adapter `film_core` 11/11; runtime `film_director` 5/5 và `film_control` 3/3; desktop `ui_contract` 5/5; schema check 7/7; frontend typecheck và Vitest 114/114.
- Director được nối qua `RuntimeControl` với `Arc<FilmStudio>`; Projects và Assets dispatch vẫn còn nguyên. Lúc đầu architecture phát hiện `handler.rs` ở 1006 LOC; chuyển health projection sang `control/handler/health.rs` giữ file dispatch dưới ngưỡng mà không thêm debt exception.
- Branch 08 không thêm migration hay control method. P21 còn ba mismatch route tại 4c; `delegation_join_production` và AppContainer issue vẫn mở như 4g–4i. Kế tiếp: 09 → 10 → 11 → 12.

### 4l. Gate checkpoint sau merge 09

- Pass: `cargo fmt --all --check`; catalog 21 capability; `cargo check -p wind-runtime -p wind-desktop-app -p wind-host --locked`; architecture 19/19; adapter `film_core` 14/14; runtime `film_director` 7/7 và `film_control` 3/3; desktop `ui_contract` 5/5; schema check 7/7; frontend typecheck và Vitest 114/114.
- Film role registry giữ 11 role canon và custom role, worker session dùng khóa theo `(film, role)`; stage không có producer vẫn được báo unavailable mà không tạo agent turn. Không đổi migration hay control protocol.
- Full `cargo test -p wind-desktop-app --locked -- --test-threads=1`: 55 pass, 1 fail ở `apps/desktop-app/src/core/router_v1/tests.rs:325`; Windows `CredWriteW` trả mã 1312. Audit phân loại cùng lỗi là `ENVIRONMENT_FAILURE` tại `audit/2026-10-03/build_report.py:97-100`; giữ assertion, không tính gate này là pass. P21 còn ba mismatch route tại 4c; `delegation_join_production` và AppContainer issue vẫn mở. Kế tiếp: 10 → 11 → 12.

### 4m. Gate checkpoint sau merge 10

- Pass: `cargo fmt --all --check`; catalog 21 capability; `cargo check -p wind-desktop-app -p wind-runtime -p wind-host -p wind-capture --locked` (12 crates); protocol 32/32; adapter `film_core` 16/16; runtime `recording_control` 4/4, `film_director` 7/7, `film_control` 3/3; desktop `ui_contract` 5/5; architecture 19/19; schema check 7/7; frontend typecheck và Vitest 117/117.
- Synthetic recording path pass: `wind-capture --bin wind-capture-plugin` 11/11 framed-RPC tests; adapter tests 19/19. Full `cargo test -p wind-capture --locked -- --test-threads=1` có 178 pass, 10 fail vì `FFmpegUnavailable("ffmpeg: program not found")`; audit phân loại thiếu executable này là `EXTERNAL_DEPENDENCY_FAILURE` tại `audit/2026-10-03/build_report.py:97-98`. WGC/WASAPI thật cần desktop session nên chưa được chạy.
- Full desktop-app gate có 57 pass, 1 fail ở credential non-disclosure (`apps/desktop-app/src/core/router_v1/tests.rs:325`): `CredWriteW` trả mã 1312, cùng lỗi môi trường tại `audit/2026-10-03/build_report.py:97-100`. Giữ assertion, không tính gate này là pass.
- Recording thêm 7 ControlMethod, allowlist tổng 86 method; Projects và Recording cùng được giữ trong contract/schema đã generate. Không có migration mới; artifact attach dùng bảng `stage_artifacts` sẵn có. P21 còn ba mismatch route tại 4c; `delegation_join_production` và AppContainer issue vẫn mở. Kế tiếp: 11 → 12.

## 4b. B-01 — approval decision (đã làm trên `desktop/00-foundation`)

Blocker #1 của audit `docs/audit/2026-10-06` (`00 · Kết luận`): control API có `GrantsGet`
nhưng không có approve/deny, nên mọi turn cần quyền treo ở `WAITING_APPROVAL` tới hết TTL
và UI không có nút nào để đi tiếp. Trước đó **không branch nào trong 01–13 sửa nó**.

- `ControlMethod::GrantsDecide` + `is_mutating` + allowlist (`approval_id`, `approved`,
  `reason`) — `core/protocol/wind-protocol/src/control.rs`.
- `runtime/wind-runtime/src/control/grants.rs`: handler delegate xuống
  `ApprovalService::decide` (CAS + expiry + principal đã có sẵn, không viết lại).
- Client typed `grants_decide`, Tauri command `decide_grant`, `AppCore::decide_grant`.
- UI `features/agent/components/ApprovalQueue.tsx`: hàng chờ + nút Approve/Deny, mount ở
  `AgentWorkspacePage`. Hàng chờ đọc được nhưng rỗng thì không render gì; đọc **không** được
  thì báo, không bao giờ hiển thị thành "không có gì cần duyệt".
- Bằng chứng: `runtime/wind-runtime/tests/g04_e2e.rs`
  (`control_worker_waits_for_approval_without_committing_failure`) đi trọn vòng
  mission → `WAITING_APPROVAL` → `grants_get` → `grants_decide` → hàng chờ rỗng, cộng
  replay cùng key và conflict khi đổi payload. Gates xanh: architecture 19/19,
  desktop-app 70 test, vitest 113, typecheck, lint, schema drift.

Còn nợ, ghi lại thay vì làm vội: `decide_approval` nuốt `ApprovalError` thành
`AppError::Internal`, nên approval hết hạn / không tồn tại trả code `Internal` (lý do có
trong message). Đã đánh dấu `ponytail:` trong `grants.rs`.

Lưu ý khi tích hợp: commit này đã rebase lên `main` (`9d74422`), nên nó sẵn sàng merge
vào bất kỳ nhánh nào lấy `main` làm gốc.

### 4n. Gate checkpoint sau merge 11

- `desktop/11-film-unreal` (`f17b66d`) đã merge vào `desktop/00-foundation` tại `a380dbd`.
  Runtime có nhánh render typed trong `runtime/wind-runtime/src/control/handler/production.rs:29`;
  protocol có 87 method và khai `film_shooting_render` là mutation trong
  `core/protocol/wind-protocol/src/control.rs:202,466`.
- Migration riêng của branch đổi từ `0019_film_render.sql` thành `0022_film_render.sql` vì
  0017–0021 đã phát hành; registry giữ nguyên API re-export ở
  `infrastructure/platform/wind-platform/src/database/migration.rs:23` và liệt kê thứ tự
  0017–0022 tại `infrastructure/platform/wind-platform/src/database/migrations.rs:100-127`.
  File-size ceiling của runner giữ nguyên 1002 LOC (`architecture-debt.toml:96`). Để gate
  kiến trúc xanh, artifact attach chuyển sang `infrastructure/adapters/wind-adapters/src/film/artifacts.rs:28`,
  production routing sang `runtime/wind-runtime/src/control/handler/production.rs`; `infrastructure/adapters/wind-adapters/src/film/studio.rs`
  còn 982 LOC, `runtime/wind-runtime/src/control/handler.rs` còn 987 LOC.
- Pass: `cargo fmt --all -- --check`; compile check desktop-app/runtime/host/Unreal; Unreal
  plugin 41/41; film persistence 19/19; adapter migration-upgrade 22/22; platform migrations
  7/7; protocol 32/32; runtime film control 7/7 (plugin binary build + synthetic render e2e),
  selected runtime suites 140/140 trước extraction và 24/24 production suites sau extraction;
  desktop `ui_contract` 5/5; architecture 19/19; Vitest 118/118; typecheck; catalog 21;
  schema check 7/7.
- Full `cargo test -p wind-desktop-app --locked -- --test-threads=1`: 57 pass, 1 fail tại
  `apps/desktop-app/src/core/router_v1/tests.rs:325`; môi trường trả `CredWriteW` 1312. Giữ
  assertion và không tính suite này là pass. Test persistence ban đầu cũng lộ thứ tự takes
  bất định khi timestamp bằng nhau; repository giờ sắp theo shot và take number
  (`infrastructure/adapters/wind-adapters/src/film/render_repository.rs:169`), sau đó
  film_core pass 19/19.
- Không đổi P21; ba mismatch semantic route còn mở như mục 4c. Xem gate branch 12 tại mục 4o.

### 4o. Gate checkpoint sau merge 12

- `desktop/12-film-davinci` (`913eafd`) được tích hợp tại `f33b577`. Migration riêng `0019_film_edit.sql` được đánh số phát hành `0023_film_edit.sql`; protocol có 88 method. `FilmStudio` giữ đồng thời backend Unreal và Resolve.
- `film_edit_jobs.output_location` là đường dẫn EDL ở handoff hoặc URI timeline Resolve ở lane scripting/in-app (`features/film/resolve/wind-integration-resolve`); V1 chưa render cut. Không đăng ký trường này vào Projects outputs: catalog chỉ nhận container video `mp4`, `mov`, `mkv` (`infrastructure/adapters/wind-adapters/src/projects/catalog.rs:40,249`), còn output Resolve chưa phải video (`infrastructure/adapters/wind-adapters/src/film/edit.rs:254,280,316`).
- Pass: `cargo fmt --all -- --check`; `cargo check -p wind-desktop-app -p wind-runtime -p wind-host -p wind-integration-resolve --locked` (16 crates); catalog 21 capability; schema 7/7; protocol 32/32; Resolve 49/49; adapter `film_core` + `film_edit` + hai migration suites 51/51; platform migrations 7/7; runtime `film_control` 9/9; architecture 19/19; desktop `ui_contract` 5/5; frontend typecheck và Vitest 120/120.
- Full `cargo test -p wind-desktop-app --locked -- --test-threads=1`: 57 pass, 1 fail tại `apps/desktop-app/src/core/router_v1/tests.rs:325`; `CredWriteW` trả code 1312. Assertion giữ nguyên; đây là cùng lỗi credential-store đã ghi ở 4n, không tính full suite là pass.
- Contract capability giữ theo `CAPABILITY.toml.id`: `router`; `services/router` là `root` cho đường dẫn (`services/router/CAPABILITY.toml:3` và `:4`). P21 không bị sửa trong merge này; ba mismatch route theo nghĩa chức năng còn được ghi ở 4c.

## 5. Quy tắc vận hành

1. Mỗi tính năng một worktree/branch; branch từ `DESKTOP_BASE_SHA` hoặc từ dependency đã ghi
   (08←03, 09←08, 10/11/12←03).
2. Không merge, không rebase lẫn nhau trừ khi được yêu cầu.
3. Mỗi branch tự chạy gate: `cargo test -p wind-desktop-app --locked -- --test-threads=1`,
   `cargo test -p wind-architecture-tests --locked --no-fail-fast -- --test-threads=1`,
   `npx vitest run` + `npm run typecheck`.
4. File bẩn có sẵn ở main repo (không phải của đợt này): `.agent/agent.md`, `Cargo.lock`,
   `evidence/g00/contracts/run.json`, `run.ps1`, `.agents/`, `architecture-audit/`,
   `docs/audit/2026-10-06/`, `docs/audit/desktop-v1-progress-2026-10-08.html`,
   `evaluation/bench/deem_v2/`, `wind_agent_v1.md` — không stage.
