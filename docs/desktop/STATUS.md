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

## 3. Đang dở — Wave A (3 worktree, WIP chưa commit)

Ba agent backend đã chạy được một phần rồi bị dừng theo yêu cầu. **Toàn bộ WIP nằm trên branch
riêng, chưa commit, không ảnh hưởng main.** Mỗi worktree đã có `TASK.md` (spec đầy đủ) — đó là
source of truth khi tiếp tục.

| Worktree | Branch | TASK.md | Files changed | Phạm vi |
|---|---|---|---|---|
| `D:\code_ca_nhan\WindAgent-wt-01-agent` | `desktop/01-agent-runtime` | có | 20 | 14 lệnh `agent_*` thật trên control plane; wire frontend |
| `D:\code_ca_nhan\WindAgent-wt-02-assets` | `desktop/02-assets` | có | 22 | migration 0017 + asset registry/repository; 7 lệnh `assets_*` |
| `D:\code_ca_nhan\WindAgent-wt-07-settings` | `desktop/07-settings` | có | 14 | settings catalog/set/reset/storage/updates/about thật; metadata scope/source/restart/hot-reload |

Kiểm tra nhanh khi tiếp tục: `git -C <worktree> status --short` và đọc `<worktree>\TASK.md`.

## 4. Chưa bắt đầu

- Wave A còn lại: `desktop/03-film-core`, `04-projects`, `05-router-dashboard`, `06-router-provider`.
- Wave B: `08-film-director` → `09-film-subagents`, `10-film-recording`, `11-film-unreal`, `12-film-davinci`
  (chỉ branch từ merge commit của 03).
- Wave C: `13-local-model-runtime-contract` → `14-local-model-benchmark` → `15-local-model-runtime`.
- Integration: `integration/desktop-v1`, Desktop Release Gate (mục 43–44) — chưa tạo.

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
