# Desktop V1 — Resume Ledger

Cập nhật: sau khi gỡ `integration/desktop-v1`. **Quy tắc làm việc: các feature branch phát triển
song song trong worktree riêng, KHÔNG merge cho tới khi có yêu cầu rõ ràng.**
(Plan gốc mục 42–43 có nói integration branch + merge theo wave; người dùng yêu cầu giữ song song,
nên phần merge đã được gỡ: worktree + branch `integration/desktop-v1` đã xoá, các feature branch
không bị ảnh hưởng.)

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
| 01 | `desktop/01-agent-runtime` | `35444f5` | 14 lệnh `agent_*` thật qua control plane; mock gỡ khỏi production | `WindAgent-wt-01-agent` |
| 02 | `desktop/02-assets` | `9c2bac7` | Asset library: migration 0017, registry, 7 lệnh thật | `WindAgent-wt-02-assets` |
| 03 | `desktop/03-film-core` | `6a0a85b` | Film project + pipeline persistence (migration 0018), 18 lệnh | `WindAgent-wt-03-film` |
| 04 | `desktop/04-projects` | `ed84c9c` | Final output catalog (0018 → sẽ renumber 0019 khi hợp nhất) | `WindAgent-wt-04-projects` |
| 05 | `desktop/05-router-dashboard` | `53e3aa3` | Telemetry thật từ workspace DB (dashboard/health/requests) | `WindAgent-wt-05-router-dash` |
| 06 | `desktop/06-router-provider` | `1d01aba` | Multi-provider admin trên RouterConfig thật; credential chỉ lưu ref | `WindAgent-wt-06-router-prov` |
| 07 | `desktop/07-settings` | `f93acbd` | Settings catalog thật với metadata scope/source/restart/hot-reload | `WindAgent-wt-07-settings` |
| 08 | `desktop/08-film-director` | `fa08ea7` | Director service: plan, assign, advance/retry/revision cho story/script | `WindAgent-wt-08-director` |
| 09 | `desktop/09-film-subagents` | `cd2d55e` | FilmRoleRegistry 11 vai + custom; worker theo yêu cầu | `WindAgent-wt-09-subagents` |
| 10 | `desktop/10-film-recording` | `0d5af3b` | Capture thành production path (7 lệnh mới + attach artifact) | `WindAgent-wt-10-recording` |
| 11 | `desktop/11-film-unreal` | `f17b66d` | Unreal plugin + render dispatch thật (0019 → renumber 0020) | `WindAgent-wt-11-unreal` |
| 12 | `desktop/12-film-davinci` | `913eafd` | DaVinci edit production path: resolve crate vào workspace, lane scripting→bridge→OTIO, `film_edit_get` thật + `film_edit_submit` (0019 → renumber khi hợp nhất) | `WindAgent-wt-12-davinci` |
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
- Integration/merge branch 01–12: **vẫn hoãn tới khi người dùng yêu cầu** (đã kiểm bằng
  `git merge-base --is-ancestor`: không branch nào trong 01–12 nằm trong `main`). Khi đó
  cần xử lý (đã chuẩn bị sẵn):
  renumber migration 04→0019, 11→0020, 12→0021, 13→0022 (thứ tự chốt khi hợp nhất); hợp nhất
  `architecture-debt.toml`, schema, catalog, `app/bootstrap/mocks.ts` (chỉ còn core),
  `features/router/mocks/*`, ShootingPage (10+11), các điểm cross-branch ghi trong TASK.md
  của 12 (đăng ký `renderJob.outputLocation` vào Projects catalog).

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

## 5. Quy tắc vận hành

1. Mỗi tính năng một worktree/branch; branch từ `DESKTOP_BASE_SHA` hoặc từ dependency đã ghi
   (08←03, 09←08, 10/11/12←03).
2. Không merge, không rebase lẫn nhau trừ khi được yêu cầu.
3. Mỗi branch tự chạy gate: `cargo test -p wind-desktop-app --locked -- --test-threads=1`,
   `cargo test -p wind-architecture-tests --locked --no-fail-fast -- --test-threads=1`,
   `npx vitest run` + `npm run typecheck`.
4. File bẩn có sẵn ở main repo (không phải của đợt này): `.agent/agent.md`, `Cargo.lock`,
   `evidence/g00/contracts/run.json`, `.agents/`, `architecture-audit/`, `docs/audit/2026-10-06/`,
   `wind_agent_v1.md` — không stage.
