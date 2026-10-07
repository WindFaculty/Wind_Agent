# Desktop V1 — Resume Ledger (safe stop)

Dừng an toàn: 2026-10-07. Không còn tiến trình nền (wind-host/node/cargo đều đã dừng).
Tài liệu này là điểm vào để tiếp tục: đọc mục 3 (trạng thái) và mục 5 (việc kế tiếp).

## 1. Điểm neo (freeze)

| Mục | Giá trị |
|---|---|
| Foundation branch | `desktop/00-foundation` |
| DESKTOP_BASE_SHA | `460431984dd7b58e31d9ad1197b58bb0e451be8e` |
| Baseline trước khi thay UI | `faf47564e6f16fb9b5689ec0779476a355f09ebe` (main) |
| main | **chưa merge Foundation** (chủ ý — merge tại Release Gate hoặc theo yêu cầu) |
| Docs | `docs/desktop/{BASELINE,OWNERSHIP,ARCHITECTURE}.md` |
| Evidence | `evidence/desktop-v1/baseline/` (trước), `evidence/desktop-v1/foundation/` (sau) |

## 2. Đã hoàn thành

**Phase 0 — Baseline Freeze**: đo đầy đủ (frontend 110 tests, cargo check, desktop Rust tests,
architecture gates 18/19 với 1 failure có sẵn là `state.rs` vượt trần, screenshot UI cũ). Chi tiết: `docs/desktop/BASELINE.md`.

**Phase 1 — Foundation (frontend hoàn chỉnh + contract + command namespaces)**: ĐẠT toàn bộ gate mục 22:

- 8 vertical UI với mock thật: overview/agent/assets/film/projects/router/local-decision/settings.
- DesktopTransport seam (mock mặc định; backend branch wire bằng cách xoá mock handler của mình).
- 71 lệnh V1 đăng ký dạng stub trong `apps/desktop-app/src/commands/*.rs`; registry một lần ở `main.rs`.
- `ui_contract` gate mở rộng quét command modules; bindings/commands.ts khớp 3 chiều.
- 112 frontend tests + 29 unit + 5 ui_contract + p01/p04 Rust tests PASS; typecheck/lint/build PASS.
- Architecture gates 19/19: đã tách `wind-router/src/state.rs` (1356 → các module ≤650) và xoá debt entry.
- App thật chạy được với UI mới (screenshot evidence). Chi tiết: `docs/desktop/ARCHITECTURE.md`.

**Wave A — HOÀN TẤT (7/7 branch, đã commit, đã verify độc lập)**: 01-agent-runtime `35444f5`,
02-assets `9c2bac7`, 03-film-core `6a0a85b`, 04-projects `ed84c9c`, 05-router-dashboard `53e3aa3`,
06-router-provider `1d01aba`, 07-settings `f93acbd`. Mỗi branch: desktop-app tests (incl. p01/p04,
ui_contract), architecture gates 19/19, frontend 112-113 tests đều xanh khi verify lại (sau khi
`cargo build -p wind-host -p wind-router` trong worktree — p01/p04 cần exe cạnh test binary).

Ghi chú integration (sẽ xử lý ở `integration/desktop-v1`):
- **03 và 04 độc lập cùng đánh số migration 0018** (0018_film_core vs 0018_projects_outputs) — phải
  renumber một cái (04 → 0019) khi merge.
- 05 và 06 cùng tách `features/router/mocks/*` — aggregator `index.ts` khác nhau giữa hai branch.
- `architecture-debt.toml` (wiring LOC) được mỗi branch ghi giá trị riêng — merge lấy giá trị đúng
  sau khi hợp nhất (đo lại).
- 04 giữ bản ghi "DB đã migrate lên v17 từ 02 sẽ bị refuse fail-closed cho tới khi merge" — sau
  integration phải chạy lại đường migrate liên tục 0017→0018→0019.

## 3. Đang dở — Wave B/C batch 1 (3 worktree)

| Worktree | Branch | Base | Phạm vi |
|---|---|---|---|
| `D:\code_ca_nhan\WindAgent-wt-08-director` | `desktop/08-film-director` | `6a0a85b` (03) | Director + dynamic production pipeline |
| `D:\code_ca_nhan\WindAgent-wt-10-recording` | `desktop/10-film-recording` | `6a0a85b` (03) | Capture/recording → film artifact production path |
| `D:\code_ca_nhan\WindAgent-wt-13-local-contract` | `desktop/13-local-model-runtime-contract` | `4604319` | LocalModelRuntime port, 8 lệnh decision_* thật |

## 4. Chưa bắt đầu

- Wave B còn lại: `09-film-subagents` (từ 08), `11-film-unreal`, `12-film-davinci` (từ 03).
- Wave C còn lại: `14-local-model-benchmark` (từ 13; cần model thật), `15-local-model-runtime` (từ 14).
- Integration: `integration/desktop-v1` (merge 01→07→05...→03→04→08→..., xử lý các ghi chú ở mục 2),
  Desktop Release Gate (mục 43–44).

## 5. Việc kế tiếp (theo thứ tự)

1. Tiếp tục 3 worktree WIP: giao lại agent với cùng brief + "continue from existing WIP, read TASK.md first",
   chạy verify như trong TASK.md (cargo check/test targeted, ui_contract, architecture gates, vitest, catalog).
2. Review Diff từng branch (chỉ phần feature của nó), commit trên branch, merge theo thứ tự mục 42:
   `01-agent → 02-assets → 07-settings → 05-router-dashboard → 06-router-provider → 03-film-core → 04-projects`.
3. Tạo worktree `03/04/05/06` từ `DESKTOP_BASE_SHA` (không branch từ branch khác trừ dependency Wave B).
4. Sau Wave A: integration regression, rồi Wave B, rồi Wave C.
5. Cuối: `integration/desktop-v1` → Desktop Release Gate (mục 44) → quyết định merge main.

## 6. Ghi chú vệ sinh

- Main repo còn file bẩn **có sẵn từ trước, không phải của đợt này**: `.agent/agent.md`, `Cargo.lock`,
  `evidence/g00/contracts/run.json` (modified) và `.agents/`, `architecture-audit/`,
  `docs/audit/2026-10-06/`, `wind_agent_v1.md` (untracked). Không stage chúng.
- Cargo dùng chung `CARGO_TARGET_DIR=D:\code_ca_nhan\WindAgent\target` cho các worktree để tái dùng
  artifact (agent briefs ghi rõ) — lock contention khi chạy song song là bình thường.
- `apps/desktop-app/gen/schemas/*.json` là artifact build của Tauri; diff ở worktree là noise, không commit.
- `wind_agent_v1.md` (kế hoạch nguồn) hiện untracked — nên add vào repo khi tiếp tục để kế hoạch nằm trong lịch sử.
