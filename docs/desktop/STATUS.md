# Desktop V1 — Resume Ledger

Cập nhật: sau khi gỡ `integration/desktop-v1`. **Quy tắc làm việc: các feature branch phát triển
song song trong worktree riêng, KHÔNG merge cho tới khi có yêu cầu rõ ràng.**
(Plan gốc mục 42–43 có nói integration branch + merge theo wave; người dùng yêu cầu giữ song song,
nên phần merge đã được gỡ: worktree + branch `integration/desktop-v1` đã xoá, các feature branch
không bị ảnh hưởng.)

## 1. Điểm neo

| Mục | Giá trị |
|---|---|
| Foundation branch | `desktop/00-foundation` (main repo, `d86a0cc`) |
| DESKTOP_BASE_SHA | `460431984dd7b58e31d9ad1197b58bb0e451be8e` |
| Baseline trước khi thay UI | `faf47564e6f16fb9b5689ec0779476a355f09ebe` (main gốc) |
| main | chưa merge gì (giữ nguyên, đúng yêu cầu) |
| Docs | `docs/desktop/{BASELINE,OWNERSHIP,ARCHITECTURE,STATUS}.md` |
| Evidence | `evidence/desktop-v1/{baseline,foundation}/` |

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
| 13 | `desktop/13-local-model-runtime-contract` | `375413f` | Port `LocalModelRuntime` + trace bền + 8 lệnh `decision_*` (0018 → renumber 0021) | `WindAgent-wt-13-local-contract` |

Mỗi branch: desktop-app tests (p01/p04/ui_contract), architecture gates 19/19, frontend vitest
112–117 tests đều xanh khi verify độc lập (p01/p04 cần `cargo build -p wind-host -p wind-router` trước).

## 4. Chưa làm

- `14-local-model-benchmark`: cần chạy model thật (`Deem-9B-v1 Q4_K_M`) trên phần cứng — không thực thi
  được trong phiên này; đây là branch đo đạc, plan cũng nói runtime chỉ chốt sau benchmark.
- `15-local-model-runtime`: phụ thuộc kết quả 14 — không thể chọn runtime khi chưa có benchmark.
- Integration/merge: **hoãn tới khi người dùng yêu cầu**. Khi đó cần xử lý (đã chuẩn bị sẵn):
  renumber migration 04→0019, 11→0020, 12→0021, 13→0022 (thứ tự chốt khi hợp nhất); hợp nhất
  `architecture-debt.toml`, schema, catalog, `app/bootstrap/mocks.ts` (chỉ còn core),
  `features/router/mocks/*`, ShootingPage (10+11), các điểm cross-branch ghi trong TASK.md
  của 12 (đăng ký `renderJob.outputLocation` vào Projects catalog).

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
