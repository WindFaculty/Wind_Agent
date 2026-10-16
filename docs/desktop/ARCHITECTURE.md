# Desktop V1 — Architecture (Foundation)

Trạng thái: **Foundation freeze** (branch `desktop/00-foundation`).
Kế hoạch nguồn: `wind_agent_v1.md` (mục 3–9, 17, 19–22, 46–47).
Ownership & contract chi tiết: [OWNERSHIP.md](OWNERSHIP.md). Baseline trước khi thay UI: [BASELINE.md](BASELINE.md).

## 1. Sản phẩm & stack

`apps/desktop-app` là **Desktop Product duy nhất** (quyết định mục 2 của kế hoạch).
`apps/desktop` (crate `wind-desktop`) chỉ còn là view-model/compat layer, không nhận UI mới — các
abstraction còn dùng (`AppCore`, `ControlPlaneClient`, `ControlOutcome`, `PrivacyMode`, …) được gọi
từ Rust shell.

```text
Tauri v2 (apps/desktop-app)
  ├── Rust shell        src/main.rs + src/commands/*.rs   (109 commands, 38 pre-V1 + 71 V1)
  └── React 19 + Vite   src/app + src/layouts + src/shared + src/features
        ├── TypeScript (strict)
        ├── Tailwind CSS v4 (design tokens ở src/styles.css)
        ├── react-router v8 (HashRouter)
        └── @tanstack/react-query v5 (server state)
```

## 2. Feature vertical architecture

```text
src/
  app/            App.tsx, router.tsx (registry duy nhất), providers, bootstrap/mocks
  layouts/        DesktopLayout, Sidebar, TopBar, WorkspaceLayout/PageContainer
  shared/
    ui/           22 primitive (Button…Toaster, Split, DataTable, Tree, Chart, Media, AsyncBoundary)
    ipc/          transport seam: transport.ts, mock.ts, tauri.ts, client.ts
    types/        contract DTO cho 7 domain + common (Reading/AppError/PagePhase) + events
    state/        uiStore (theme, sidebar, toasts — useSyncExternalStore)
    lib/          cx, format
  features/
    overview/     Foundation sở hữu (composition, không có backend command riêng)
    agent/ assets/ film/ projects/ router/ local-decision/ settings/   ← mỗi worktree sở hữu 1 nhánh
```

Mỗi feature có `routes.tsx` (đăng ký route của mình), `pages/`, `components/`, `api.ts`,
`mocks/` (fixtures + handlers). `app/router.tsx` chỉ spread các manifest — thêm trang không sửa file chung.

## 3. IPC contract

Một seam duy nhất (`shared/ipc/client.ts`):

```text
React feature → Feature API (api.ts) → client.call() / useDesktopQuery / useDesktopCommand
                                        ├── MockTransport  (mặc định Foundation)
                                        └── TauriTransport (khi backend branch wire xong)
```

Quy tắc dispatch theo từng command: *mock mode BẬT và có mock handler → mock; ngược lại → Tauri*.
Backend branch "wire" một feature bằng cách **xoá mock handler của nó** — command tự rơi xuống Tauri,
không phải sửa file chung.

Wire convention (mục 2 OWNERSHIP):
- Command V1 nhận 0 hoặc 1 tham số tên `query`; Rust deserialize struct có
  `#[serde(rename_all = "camelCase")]`.
- Registry: `generate_handler!` **một lần** trong `main.rs`; mỗi module `src/commands/<feature>.rs`
  chỉ chứa command của mình.
- Gate `apps/desktop-app/tests/ui_contract.rs` reconcile 3 chiều: `main.rs` ↔ `commands.ts`
  (`RENDERER_COMMANDS` + `UNUSED_COMMANDS`) ↔ `bindings.ts` (`CommandMap`/`CommandArgs`), kèm kiểm
  tra tên tham số snake_case/camelCase.

Event plane (mục 7 kế hoạch): contract ở `shared/types/events.ts` — `agent.*` (11), `router.*` (5),
`decision.*` (5), `app.host.health`. Mock transport phát events thật (streaming agent turn ~4s,
router traffic 4s ticker, decision records 5s ticker). Tauri transport subscribe qua
`window.__TAURI__.event.listen` khi backend mở event plane (chưa có — producers land theo branch).

## 4. State

| Loại | Owner | Ở đâu |
|---|---|---|
| Server/backend state | React Query | `useDesktopQuery`/`useDesktopCommand`, key `[command, args, transportRevision]` |
| Global UI state | `shared/state/uiStore.ts` | theme, sidebar collapsed, toasts |
| Feature state | feature | `useState` cục bộ (selected scene, form draft, live stream reducer) |

Không có global store thứ hai. Backend là source of truth cho persistent state (mục 4 kế hoạch).

## 5. Global UX states (mục 17)

`AsyncBoundary` + `PhasePanel` chuẩn hoá 10 trạng thái; mọi query đi qua đó. TopBar có **mock scenario
switch** (`live/loading/empty/partial/offline/degraded/error/permission_required/unavailable`) để demo
và test mọi state. Nguyên tắc honesty: telemetry không đo được render `unknown` + lý do
(`Reading<T>` / `ReadingValue`) — không bao giờ `0`.

## 6. V1 command surface (71 lệnh mới)

| Namespace | Số lệnh | Module Rust | Owner |
|---|---|---|---|
| `agent_*` | 14 | `commands/agent.rs` | `desktop/01-agent-runtime` |
| `assets_*` | 7 | `commands/assets.rs` | `desktop/02-assets` |
| `film_*` | 18 | `commands/film.rs` | `desktop/03-film-core` → Wave B |
| `projects_*` | 4 | `commands/projects.rs` | `desktop/04-projects` |
| `router_*` (V1) | 14 | `commands/router.rs` | `desktop/05/06` |
| `decision_*` | 8 | `commands/local_decision.rs` | `desktop/13` |
| `settings_*` | 6 | `commands/settings.rs` | `desktop/07-settings` |

38 lệnh pre-V1 vẫn đăng ký (còn thật, dùng bởi p01/p04 tests) và được khai trong `UNUSED_COMMANDS`
cho tới khi branch tương ứng migrate xong. 71 lệnh V1 hiện là stub trả lỗi rõ ràng
`not_implemented` — renderer chạy mock nên không thấy lỗi này ở Foundation.

## 7. Design system

Dark-first, neutral surfaces, bright-blue accent, dense telemetry (mục 8 kế hoạch). Token semantic
trong `src/styles.css` (`bg-surface-1`, `text-muted`, `text-accent`, `border-line`, …), light mode là
class `.light` trên `<html>`. Feature code không dùng hex thô, không thêm CSS file. Charts SVG tự
viết (không thêm dependency), panel resizable tự viết (`Split`, persist localStorage), icons là một
registry `<Icon name=…>`.

Dependencies thêm trong Foundation: `react-router`, `@tanstack/react-query`, `tailwindcss` +
`@tailwindcss/vite`, `oxlint` (dev). Không thêm thư viện UI/chart/icon.

## 8. Foundation acceptance (evidence)

| Gate (mục 22) | Kết quả |
|---|---|
| Frontend typecheck | PASS — `npm run typecheck` sạch |
| Frontend lint | PASS — `oxlint src` exit 0 |
| Frontend tests | PASS — 12 files / **112 tests** |
| Production frontend build | PASS — `npm run build` |
| `cargo check` desktop | PASS — `cargo check -p wind-desktop-app -p wind-host --locked` |
| Tauri command registry | PASS — `cargo test -p wind-desktop-app` (29 unit + 5 `ui_contract` + p01 + p04) |
| Navigation all routes | PASS — `src/app/app.test.tsx` render đủ 8 khu vực + NotFound |
| Dark/light rendering | PASS — theme toggle test + ảnh chụp app thật |
| Responsive minimum window | PASS — `tauri.conf.json` minWidth 960 / minHeight 640; layout dùng Split/auto-fit |
| Loading/Empty/Error states | PASS — scenario switch + test EMPTY/OFFLINE cho từng feature |
| Mock event streaming | PASS — agent turn streaming test + ticker router/decision |
| No console error | PASS — không có React/act warning trong 112 test; app launch sạch |
| Architecture gates (repo) | PASS — 19/19, gồm `file_size` (đã tách `wind-router/src/state.rs` 1356 → các module ≤650, xoá debt entry) |
| Launch app thật | PASS — `evidence/desktop-v1/foundation/ui-foundation-overview.png` (Tauri binary, mock transport, dữ liệu canon) |

## 9. Những gì Foundation cố ý KHÔNG làm (mục 46)

real Unreal/DaVinci, local inference runtime, browser/desktop automation mới, provider adapter mới,
agent scheduler mới, film backend, asset database. Đó là việc của các worktree Wave A/B/C từ
`DESKTOP_BASE_SHA`.
