# Desktop V1 — Ownership contract

`wind_agent_v1.md` sections 3, 21, 39. Foundation freeze commit creates this
file; every worktree branch reads it before writing code.

## 1. Path ownership

| Path | Owner |
|---|---|
| `src/app/**` | Foundation |
| `src/layouts/**` | Foundation |
| `src/shared/**` | Foundation |
| `src/bindings.ts`, `src/commands.ts` | Foundation (V1 surface frozen; extend via foundation patch) |
| `src/styles.css` | Foundation |
| `features/overview/**` | Foundation |
| `features/agent/**` | `desktop/01-agent-runtime` |
| `features/assets/**` | `desktop/02-assets` |
| `features/film/**` | `desktop/03-film-core` (core), `desktop/11/12` (production pages) |
| `features/projects/**` | `desktop/04-projects` |
| `features/router/**` | `desktop/05-router-dashboard`, `desktop/06-router-provider` |
| `features/local-decision/**` | `desktop/13/14/15-local-model-*` |
| `features/settings/**` | `desktop/07-settings` |
| `src/commands/*.rs` (Rust) | one module per feature, see section 5 |

Rule: a feature branch **never** edits `shared/**`, `app/router.tsx`,
`bindings.ts` or `commands.ts`. Missing shared primitive → small foundation
patch on `desktop/00-foundation`, merge, rebase. Never copy-paste a component
into seven features.

## 2. IPC contract

- Every command takes **one** argument named `query` (or none at all). The
  Rust side declares `query: Option<Query>` where `Query` is a serde struct
  with `#[serde(rename_all = "camelCase")]` — this is the one place camelCase
  request fields are legal, because Tauri renames top-level arguments only,
  serde does not rename nested ones by default.
- The TypeScript surface is frozen in `src/bindings.ts` (`CommandMap`,
  `CommandArgs`) and `src/commands.ts` (`RENDERER_COMMANDS`). `tests/ui_contract.rs`
  reconciles all three against `src/main.rs` in both directions; a mismatch is
  a red Rust test, not a runtime surprise.
- Features call `call(command, args)` or the React Query helpers from
  `src/shared/ipc/client.ts`. Nothing imports `invokeMock`/`invokeReal` directly.

## 3. Mock backend

- Handlers live in `features/<f>/mocks/` and are registered from
  `app/bootstrap/mocks.ts` (Foundation file — already wired).
- A backend branch wires a feature by **deleting its handlers** (and the
  registrar call, in the same branch): `call()` then falls through to Tauri IPC
  automatically. No shared edit needed.
- List endpoints pass fixtures through `scenarioList(...)` so the topbar mock
  scenario switch exercises EMPTY and PARTIAL states.
- Continuous streams (router traffic, decision records) use
  `ensureMockTicker(id, ms, tick)`; it is idempotent and cleared by
  `clearMockTimers()` in tests.
- Fixtures must be realistic and cross-feature consistent. Canon (use these
  exact ids so Overview, Router and Projects tell one story):
  - Sessions: `sess-a1b2c3` (RUNNING, "Film pipeline: Episode 1"),
    `sess-d4e5f6` (COMPLETED, "Router config audit"),
    `sess-g7h8i9` (FAILED, "Asset import batch").
  - Subagents of `sess-a1b2c3`: `sub-writer`, `sub-storyboard`, `sub-asset`,
    `sub-unreal`.
  - Films: `film-otr-001` ("Orbital Tide — Episode 1", S1E1),
    `film-otr-002` ("Orbital Tide — Episode 2").
  - Outputs: `out-otr-e1-v3` (film-otr-001), `out-otr-e2-v1` (film-otr-002).
  - Assets: `asset-hero-mika` (character), `asset-prop-obsidian-key` (prop),
    `asset-env-ceres-station` (environment), `asset-model-ceres-cockpit`
    (model3d), `asset-mat-glass-hud` (material), `asset-tex-hull-panel`
    (texture), `asset-img-storyboard-014` (image), `asset-vid-shot-042-take3`
    (video), `asset-aud-score-orbital` (audio).
  - Providers: `openrouter`, `kiraai`, `openai`, `anthropic`, `google`.
  - Local model: `Deem-9B-v1`, quantization `Q4_K_M`.
  - Workspace: `D:\code_ca_nhan\some-project` (matches `app_status` mock).

## 4. State rules

- Server/backend data → React Query (`useDesktopQuery` / `useDesktopCommand`).
- Global UI state (theme, sidebar, toasts) → `shared/state/uiStore.ts`.
- Feature-local state (selected scene, zoom, form drafts) → `useState` inside
  the feature. No new global store, no second source of truth.
- Query keys come from `desktopQueryKey`/`useDesktopQuery`; the transport
  revision is already folded in, so mock/real switches refetch automatically.

## 5. Rust command modules

`src/commands/{app,onboarding,mission,agent,assets,film,projects,router,local_decision,settings}.rs`.
The registry (`tauri::generate_handler![...]`) lives **once** in `main.rs`.
A feature branch only edits its own module. Foundation registered every V1
command as a stub returning a clear "not implemented" error; a backend branch
replaces its stubs with real implementations and removes the matching mock
handlers.

## 6. UX states (required, not optional)

`wind_agent_v1.md` section 17: INITIAL, LOADING, READY, EMPTY, PARTIAL,
OFFLINE, DEGRADED, ERROR, PERMISSION_REQUIRED, UNAVAILABLE.

- Every page renders through `AsyncBoundary` (or `PhasePanel` for explicit
  phases). A page that only handles READY is incomplete.
- The topbar scenario switch (mock mode) forces the failure states; tests set
  `setMockScene({ mode: "offline" })` etc. and assert the rendered panel.
- Telemetry that the backend cannot produce renders `Reading.available: false`
  with a reason — never `0`, never an empty string.

## 7. Styling

- Tailwind utilities over the semantic tokens: `bg-bg`, `bg-surface-1..3`,
  `border-line`, `border-line-strong`, `text-text`, `text-heading`,
  `text-muted`, `text-subtle`, `text-accent`, `text-ok/warn/bad/info` and the
  `-soft` variants. **No raw hex, no new CSS files.**
- Dense, minimal decoration; cards only for entities/metrics as section 8 of
  the plan requires. Charts: `shared/ui/Chart.tsx`. Resizable panels:
  `shared/ui/Split.tsx`.

## 8. Tests (per feature)

- Colocated `*.test.tsx` under `features/<f>/`. Use `setupMockBackend()` and
  `renderWithProviders` from `src/test/`.
- Minimum per feature: renders READY with fixture content; renders EMPTY
  (`setMockScene({mode:"empty"})`); renders OFFLINE/ERROR panel; one test per
  non-trivial derivation or interaction (filters, sorting, tab switching,
  mutation wiring).
- Honesty tests where telemetry is involved: unknown must not render as `0`.
