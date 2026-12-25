# WindAgent V2 — Design System & System Architecture (`DESIGN.md`)

> **Scope & Canonical Sources**
> This document is the unified English reference for **WindAgent V2**, combining:
> 1. **Part 1 — Visual & UI/UX Design System** (derived directly from `apps/desktop/src/styles/*`, `apps/desktop/src/app/*`, and `apps/desktop/src/features/*`).
> 2. **Part 2 — System Architecture & Technical Design** (derived directly from `Cargo.toml`, `crates/*`, `apps/desktop/src-tauri/*`, and the WindDoc architecture corpus).
>
> **Canonical Governance Docs:** Project ADRs, gate specifications (`G0`–`G7`), requirements, and verification reports remain canonical in static Vietnamese HTML under `docs/index.html`, validated by `tools/winddoc`.

---

# Part 1: Visual & UI/UX Design System

## 1. Visual Theme & Aesthetic Direction

WindAgent V2 is a **Windows-first, dark-default multi-model coding & autonomous agent workbench** designed for high information density without visual clutter.

- **Aesthetic Character:** *Midnight Cobalt Engineering Console*. Surfaces use deep cool navy-slate tones (`#0a0e18` canvas to `#212d40` raised controls) paired with crisp electric cobalt-blue (`#71a6ff`) and indigo-violet spark accents (`#818bff`). Light mode translates this palette into clean, cool paper-blue surfaces (`#f8faff` / `#ffffff`) with high-contrast ink (`#172237`) and saturated royal blue accents (`#2456c7`).
- **Native CSS Dual-Theming:** All core tokens use standard CSS `light-dark(<light>, <dark>)` governed by `color-scheme` on `:root`:
  - Default (`:root`): `color-scheme: dark`
  - System (`:root[data-theme="system"]`): `color-scheme: light dark`
  - Light (`:root[data-theme="light"]`): `color-scheme: light`
- **Dynamic Color Mixing:** Hover states, subtle tinted pills, focus rings, and translucent backdrops rely on CSS `color-mix(in srgb, ...)` rather than hard-coded RGBA copies, ensuring visual parity across Dark and Light themes.
- **Density Modes:**
  - `compact` (default): `--row-height: 22px`, `--tab-height: 36px`
  - `comfortable` (`:root[data-density="comfortable"]`): `--row-height: 28px`, `--tab-height: 38px`
- **Brand Mark (`WindMark`):** Rounded-square dark navy emblem (`rx="108"` on a `512×512` viewBox, `border-radius: 22%`) with a deep cobalt gradient (`#16223C` → `#0E1629` → `#090E1B`), radial blue-violet aura (`#3B7BFF` / `#5C50DB`), metallic rim stroke (`#7EB2FF` → `#223254`), wind-streaked white-to-ice-blue `W` glyph (`#FFFFFF` → `#8DBDFF`), and a glowing 4-point star spark in the upper-right quadrant.

---

## 2. Color Palette & Semantic Tokens

### 2.1 Core Surface, Ink & Semantic Tokens (`apps/desktop/src/styles/tokens.css`)

| Token | Role | Dark Mode (Default) | Light Mode |
|---|---|---|---|
| `--bg` | Deepest canvas / editor backdrop / code block well | `#0a0e18` | `#f8faff` |
| `--panel-alt` | Secondary chrome (header, activity bar, side view, info pane, tab strip) | `#101724` | `#f1f5fb` |
| `--panel` | Primary elevated card / input / editor / chat surface | `#171f30` | `#ffffff` |
| `--raised` | Active tabs, pressed toggles, hover fills, secondary interactive chips | `#212d40` | `#e2eaf7` |
| `--border` | 1px hairline dividers, inputs, cards, pane separators | `#303b4f` | `#d3dce9` |
| `--text` | Primary foreground ink | `#e8edf5` | `#172237` |
| `--text-muted` | Secondary labels, metadata, inactive icons, timestamps | `#9cacc1` | `#50627a` |
| `--accent` | Primary interactive blue, active borders, links, focus rings | `#71a6ff` | `#2456c7` |
| `--spark` | AI / Agent / Live Assistant indigo-violet accent & hero radial glow | `#818bff` | `#545bd4` |
| `--primary-fill` | Hero CTA, Send button, active progress bar gradient | `linear-gradient(115deg, #2866df, #5c50db)` | `linear-gradient(115deg, #2866df, #5c50db)` |
| `--shadow-glow` | Soft blue ambient glow under brand mark and primary CTAs | `rgb(72 111 255 / 26%)` | `rgb(56 100 215 / 15%)` |
| `--accent-contrast` | Text/icon on solid `--accent` surfaces | `#0b1220` | `#ffffff` |
| `--success` | Healthy provider, completed turn, added diff lines, stored API key | `#67df95` | `#146334` |
| `--warn-bg` | Warning banners, pending permission surfaces | `#3a2d17` | `#fff6e5` |
| `--warn-border` | Warning borders, dirty indicators, paused status, human-lease badge | `#f0b45b` | `#d97706` |
| `--danger` | Destructive actions, failed turns, removed diff lines, circuit open | `#ff9b90` | `#b42318` |

### 2.2 Surface Layering & Specialized Tints

| Surface Context | Dark Mode | Light Mode | Notes |
|---|---|---|---|
| Chat canvas backdrop | `#0d1320` + 4.5% `--accent` top radial glow | `#f6f9ff` + 4.5% `--accent` top radial glow | Slight separation from `--bg` |
| 3-Zone Workbench left stage | `#0c1220` | `#f8faff` | Live VM monitor & stage tabs |
| 3-Zone Workbench right pane | `#0f1625` | `#f2f6fc` | Goal, stepper, todo, spec, telemetry |
| Floating popovers & unified Composer | `#141c2c` | `#ffffff` | Paired with 20–22% `--accent` border tint & deep elevation shadow |
| User message bubble | `color-mix(var(--accent) 13%, var(--panel))` | `color-mix(var(--accent) 9%, #ffffff)` | Asymmetric radius `16px 16px 4px 16px` |
| Modal backdrop | `rgb(4 10 22 / 54%)` or `rgb(0 0 0 / 55%)` | Same | Native `<dialog>::backdrop` |

### 2.3 Routing Tier & Provider Brand Accents (`models.css`)

- **Auto-Model Routing Tiers:**
  - `light` (Teal): Light `#078077` / Dark `#56dbc0`
  - `standard` (Accent Blue): `var(--accent)`
  - `strong` (Purple): Light `#7242c6` / Dark `#b295ff`
  - `fallback` (Amber, dashed border card): Light `#a35f09` / Dark `#efb665`
- **Provider Brand Marks** (rendered as monochrome CSS masks tinted by `--brand-color`, except full-color Gemini):
  - `anthropic`: `#bd4f24` / `#f4a27c`
  - `openai`: `#077b66` / `#55dec0`
  - `openrouter`: `#5654cf` / `#ada6ff`
  - `nvidia`: `#4f8000` / `#92cf36`
  - `exa`: `#244ae2` / `#75a2ff`
  - `opencode`: `#18181b` / `#f4f4f5`
  - `gemini`: full-color SVG (`gemini-color.svg`)
  - `ollama`: inherits `var(--text)`
- **File-Type Icon Accents (`style.css`):**
  - JSON/config: `#127861` / `#78c6ae`
  - Code: `var(--accent)`
  - Git: `#b44431` / `#ef7b62`
  - Text/docs: `#935509` / `#dfb878`

---

## 3. Typography & Hierarchy

### 3.1 Font Families

- **UI Sans:** `system-ui, "Segoe UI", sans-serif` (native Windows Variable/Segoe UI crisp rendering with zero webfont network fetches, compliant with strict CSP).
- **Monospace (`--font-mono`):** `"Cascadia Mono", Consolas, "Courier New", monospace` — used for file paths, tool verbs/targets, model IDs, code blocks, diffs, `<kbd>` hints, terminal output, and telemetry.

### 3.2 Type Scale & Usage

| Role | Token / Size | Weight | Tracking / Leading | Usage |
|---|---|---|---|---|
| Welcome Hero Heading | `clamp(22px, 4cqw, 30px)` | `650`–`700` | `-0.035em` / `1.25` | Empty workspace welcome screen |
| Page Title | `22px` (`1.85rem` start screen) | `650`–`700` | `-0.03em` to `-0.04em` | Models/Providers/Settings views |
| Shell Brand Title | `19px` | `650` | `-0.5px` | Top header `WindAgent` wordmark |
| Section / Side Heading | `--font-16` (`16px`–`17px`) | `600`–`650` | `-0.015em` / `1.3` | Side view titles, auto-routing header |
| Primary Prose & Chat | `--font-14` (`14px`) | `400` | `1.5`–`1.55` | User messages, markdown answers (`max-width: 90ch`), composer input |
| Dense UI & Controls | `--font-13` (`13px`, body default) | `400`–`600` | `1.3`–`1.45` | Tree rows, session list, tool rows, buttons, select triggers |
| Secondary Metadata & Tabs | `--font-12` (`12px`) | `500`–`600` | `1.25`–`1.35` | Turn telemetry, info tabs, status bar, badges, filter inputs |
| Micro Kickers & Uppercase Labels | `10.5px`–`11px` | `600`–`700` | `+0.04em` to `+0.06em` | Group headers, section kickers, activity bar labels, pills |

### 3.3 Typographic Rules

- Apply `font-variant-numeric: tabular-nums` to all token counts, percentages, durations, context meters, pagination counts, and rank numbers.
- Use `overflow: hidden; text-overflow: ellipsis; white-space: nowrap` for single-line paths, tab labels, and session titles; use `overflow-wrap: anywhere` inside multiline cards, URLs, and command outputs.
- Clamp long user prompts to 8 lines (`-webkit-line-clamp: 8`) and goal cards to 3 lines with an explicit expand/collapse toggle.

---

## 4. Spacing, Density, Radii, Elevation & Motion

### 4.1 Spacing & Density Tokens

| Token | Value | Usage |
|---|---|---|
| `--space-1` | `4px` | Micro gaps, icon-to-text spacing, tight list padding |
| `--space-2` | `8px` | Standard control gaps, card padding, toolbar clusters |
| `--space-3` | `12px` | Section separation, panel gutters, turn item spacing |
| `--space-4` | `16px` | Major view insets, multi-column grid gaps |
| `--row-height` | `22px` (compact) / `28px` (comfortable) | Tree items, change rows, single-line tool rows |
| `--tab-height` | `36px` (compact) / `38px` (comfortable) | Centre tab bar, inspector tab strip |

### 4.2 Border Radius Scale

- `4px`: Inline code badges, `<kbd>` chips, compact pills.
- `6px` (`--radius`): Standard buttons, tree rows, inputs, tool output blocks, icon buttons.
- `7px`–`9px`: Activity buttons (`7px`), select triggers & inputs (`8px`), session rows & primary buttons (`9px`).
- `10px`–`12px`: Popovers (`10px`), model menus (`11px`), cards & standby panels (`10px`–`12px`).
- `14px`: Unified Composer shell, configuration panels, native chooser dialogs.
- `16px 16px 4px 16px`: Right-aligned user chat bubble.
- `999px`: Status pills, counters, jump-to-bottom button, context ring pill, switches.

### 4.3 Elevation, Borders & Scrollbars

- **Hairline-First Structure:** Structural chrome (header, activity bar, split panes, tab bars) relies on `1px solid var(--border)` rather than drop shadows.
- **Layered Elevation:** Reserved for floating surfaces (`ui-select-popover`, `model-menu`, `model-chooser` dialog, floating `jump-bottom` pill, unified `composer`):
  - Popover shadow (dark): `0 14px 36px -6px rgb(0 0 0 / 0.58), 0 4px 12px -2px rgb(0 0 0 / 0.36), inset 0 1px 0 rgb(255 255 255 / 0.06)`
  - Focus ring: `0 0 0 2.5px` to `3px` of `color-mix(in srgb, var(--accent) 16%–18%, transparent)`
- **Scrollbars:** Styled uniformly with `scrollbar-width: thin` and `scrollbar-color: color-mix(in srgb, var(--text-muted) 28%–35%, transparent) transparent`.

### 4.4 Motion & Reduced-Motion Policy

- Micro-interactions use fast, crisp transitions: `0.1s`–`0.16s ease` for hover/focus/border states; `0.14s–0.18s cubic-bezier(0.16, 1, 0.3, 1)` for popovers and chevrons.
- Streaming indicators use `@keyframes pulse` (`1s infinite alternate`) and busy spinners use `@keyframes spin` (`0.9s linear infinite`).
- `@media (prefers-reduced-motion: reduce)` explicitly disables popover entrance animations and UI transitions.

---

## 5. Desktop Shell Layout & Responsive Geometry

WindAgent V2 uses an **IDE-grade 5-region desktop shell** (`apps/desktop/src/app/AppShell.tsx`) built on `react-resizable-panels` inside a `100vh` locked viewport (minimum window size `640×520`, default `920×680`).

```text
┌────────────────────────────────────────────────────────────────────────────┐
│ ShellHeader (46–60px): WindMark · AI Status Pill · Pane Toggles · Bell · W │
├─────┬──────────────────┬─────────────────────────────┬─────────────────────┤
│ Act │ SideView         │ CentreGroups                │ InfoPane            │
│ Bar │ (200–480px,      │ (min 320px / 296px narrow;  │ (280–560px,         │
│ 60px│  default 260px / │  split right into 2 groups) │  default 340px /    │
│     │  21% auto)       │  • Session (Chat/Workbench) │  26% auto)          │
│     │  • Explorer      │  • Monaco File Editor       │  Mode 1: Assistant  │
│     │  • Sessions      │  • ChangeSet Diff Review    │  Mode 2: Inspector  │
│     │  • Review        │  • Output / Models /        │   (Changes, Plan,   │
│     │  • Browser       │    Providers / Settings     │    Subagents, Web,  │
│     │  • Manager       │                             │    Context, Ckpt,   │
│     │  • VM            │                             │    VM)              │
├─────┴──────────────────┴─────────────────────────────┴─────────────────────┤
│ StatusBar: Host · Lock · Model · Context % · MCP · LSP · Budgets           │
└────────────────────────────────────────────────────────────────────────────┘
```

### 5.1 Region Specifications

1. **ShellHeader (`ShellHeader.tsx`):**
   - Height: `clamp(46px, 6vh, 60px)`, `background: var(--panel-alt)`.
   - Left: `WindMark` (28px) + title.
   - Right cluster: live `catalog-status` dot pill (`ready` green, `paused` amber, `setup`/`loading` accent), segmented `panel-toggles` (Left SideView, Right InfoPane), Settings icon button, Notification Bell with pending Manager approval badge, and circular 30px workspace-initial avatar (`linear-gradient(135deg, #477399, #464678)`).
2. **ActivityBar (`ActivityBar.tsx`):**
   - Fixed width `60px`, vertical icon + `11px` label stack (`52px` wide buttons, `20px` Lucide icons at `stroke-width: 1.65`).
   - Top items (toggle SideView): `explorer`, `sessions`, `review` (with count badge), `browser`, `manager` (with pending approval badge), `vm`.
   - Bottom items (open Centre tabs): `models`, `providers`, `settings`.
   - At `max-height: 570px`, labels collapse and button height tightens to `38px`.
3. **SideView (`SideView.tsx`):**
   - Width bounds: `SIDE_MIN = 200px`, `SIDE_DEFAULT = 260px`, `SIDE_MAX = 480px` (`21%` when `autoSize` is enabled).
   - Houses workspace switcher (`Select` ghost variant) + active side view (file tree with container-aware filter, grouped session list, review queue, browser controls, background manager, or VM fleet panel).
4. **CentreGroups (`CentreGroups.tsx`):**
   - Supports side-by-side split pane groups (`Ctrl+\`), each with its own scrollable tab bar (tab width `78px`–`220px`, active focused tab marked by a `2px` top `--accent` inset bar).
   - Tab kinds: `session`, `file` (Monaco Editor + Compare Diff), `review`, `output`, `models`, `providers`, `settings`.
5. **InfoPane (`InfoPane.tsx`):**
   - Width bounds: `INFO_MIN = 280px`, `INFO_DEFAULT = 340px`, `INFO_MAX = 560px` (`26%` when `autoSize` is enabled).
   - Top 2-column mode bar toggles between:
     - **Assistant Mode (`AssistantPanel`):** Gemini Live voice/multimodal assistant with reactive glowing orb (`assistant-orb`), connection status dot, audio controls, and inline settings drawer.
     - **Inspector Mode:** 7 tabs (`changes`, `plan` with pending badge, `subagents`, `browser`, `context`, `checkpoints`, `vm`). Collapses into a 3-column grid when container width `< 435px`.
6. **StatusBar (`StatusBar.tsx`):**
   - Single compact footer displaying Host health dot (`ready` / `starting` / `disconnected` / `mock`), Workspace edit lock state, active model short name, context usage percentage, interactive MCP & LSP status buttons, and budget warnings.

### 5.2 Responsive Breakpoints & Container Queries

- **Narrow Window Mode (`max-width: 879px`):** `AppShell` automatically shows at most one auxiliary pane (`SideView` OR `InfoPane`, controlled by `foregroundPane`) to preserve at least `296px` for `CentreGroups`.
- **Container Queries (`container-type: inline-size`):** Used extensively inside `centre-content`, `chat-panel`, `info-pane`, `file-tree`, `models-view`, `auto-panel`, `model-catalog`, and `provider-dashboard` so split panes adapt independently of total window width (e.g., `< 560px` collapses chat agent indentation; `< 535px` and `< 355px` reflow Welcome action cards; `< 780px` stacks Models/Providers into a single column).
- **Layout Persistence:** Per-workspace layout (`PersistedUiLayout`, version `1`, capped at `64 KiB`) stores theme, density, pane visibility, pixel widths, active tabs, and split groups.

---

## 6. Session Experience & 3-Zone Agent Workbench

Every coding session supports two switchable layouts from the session topbar (`chat-layout-switch`):

1. **Classic Chat Stream (`session.css`):**
   - Centered column (`width: min(100%, 840px)`) backed by `@tanstack/react-virtual` for 60fps rendering of long histories.
   - **User Bubble:** Right-aligned tinted card (`max-width: min(86%, 640px)`) with attached file chips and 8-line clamping.
   - **Agent Turn:** Left-aligned identity badge + model pill + optional routing/safety verdict pills + right-aligned telemetry (tokens, duration, colored stop-reason pill).
   - **Reasoning & Tool Calls:** Collapsible `<details>` reasoning blocks and single-line expandable `.tool-row` entries (`status icon · kind icon · mono verb · truncated target · +added/-removed or exit code · duration · caret`) with inline `<pre>` output.
   - **Subagent Cards:** Left `3px solid var(--accent)` accent strip showing agent name, version, status pill, model, task summary, and collapsible final output.
2. **3-Zone Agent Workbench (`workbench.css`):**
   - **Left Stage (`WorkbenchLeftStage`):** Tabbed workspace featuring the **Live VM Display** (embedded `noVNC` canvas with connection status pill, scale mode segmented toggle, Human vs. Agent control lease button, and rich standby/live-activity card when headless), plus Chat/Terminal/Output stage tabs, inline pending-permission banner, live activity ticker, and docked Composer.
   - **Right Telemetry & Spec Pane (`WorkbenchRightPane`):** Pinned **Goal Card** (gradient accent tint), **7-Phase Workflow Stepper** (7-column track highlighting `done` green and `active` accent steps), Todo checklist with gradient progress bar, Plan/Spec viewer, and runtime telemetry.
   - **Bottom VM Configuration Dock (`WorkbenchVmDock`):** Live CPU/RAM hotplug, disk status, and VM lifecycle controls.
3. **Unified Composer (`Composer.tsx` & `session.css`):**
   - Elevated `14px`-radius card with focus ring (`3px` accent halo).
   - Top attachment strip (`attachment-chip` with mono path and remove button).
   - Auto-growing borderless textarea (`min-height: 54px`, `max-height: 190px`).
   - Bottom action row: Attach button, searchable grouped **Model Picker** popover (opens upward), segmented **Mode Switcher** (`Ask` / `Plan` / `Auto` etc.), circular SVG **Context Ring** (`warn` amber / `high` red thresholds), and `32×32` gradient **Send** button (swaps to red-tinted **Stop** button while running).

---

## 7. Core Component Catalog & Interactive Patterns

- **Buttons:**
  - Default: `1px solid var(--border)`, `var(--panel)` fill, `0.4rem` radius.
  - Primary CTA: `var(--primary-fill)` gradient or `var(--accent)` fill with `var(--accent-contrast)` / `#ffffff` text, `brightness(1.12)` hover.
  - Ghost: transparent fill, `var(--raised)` hover.
  - Danger: `var(--danger)` text and border (or 14% danger tint fill in composer).
  - Icon Button: `24×24` to `28×28` centered grid hit target.
- **Custom Select (`apps/desktop/src/ui/Select.tsx`, `select.css`):**
  - Replaces native `<select>` across the app with accessible portal/fixed popover (`z-index: 1200`), automatic top/bottom flip placement, keyboard navigation, optional sticky search input, grouped options with descriptions/badges/status dots, and variants: default (`36px`), `ui-select-sm` (`30px`), and `ui-select-ghost` (`28px` sidebar switcher).
- **Status Dots & Health Indicators:**
  - `6px`–`8px` circles with subtle `2.5px` translucent halo (`box-shadow: 0 0 0 2.5px color-mix(...)`) for `healthy`/`done` (`--success`), `running`/`accent` (`--accent`), `degraded`/`waiting` (`--warn-border`), and `open`/`failed` (`--danger`).
- **Native Modals (`<dialog>`):**
  - Used for `model-chooser`, `checkpoint-dialog`, `LspInstallDialog`, and `manager-wide-dialog` (`min(90vw, 72rem)`) so focus trapping, Escape dismissal, and top-layer stacking work reliably over Monaco Editor and split panes.
- **Permission Toast & Inline Banner:**
  - Non-blocking notification + actionable approval card tied to host-issued opaque approval tokens (`allow once`, `deny`, etc.), never bypassing host policy.

---

## 8. Accessibility, Keyboard Shortcuts & Localization

- **Accessibility:**
  - Full semantic landmarks (`<header>`, `<nav>`, `<main>`, `<aside>`, `<footer>`), `role="tablist"` / `role="tab"` / `aria-selected`, `role="meter"` for context usage, `role="switch"` for toggles, `aria-pressed` on pane/activity toggles, and visible `:focus-visible` outlines.
  - `AppErrorBoundary` guards the React root against unhandled render exceptions.
- **Keyboard Shortcuts (`apps/desktop/src/app/shortcuts.ts`):**

| Shortcut | Action |
|---|---|
| `Ctrl+B` | Toggle Left SideView |
| `Ctrl+Alt+B` | Toggle Right InfoPane |
| `Ctrl+P` | Focus Explorer File Filter |
| `Ctrl+Shift+E` | Show Explorer SideView |
| `Ctrl+Shift+H` | Show Sessions SideView |
| `Ctrl+Shift+R` | Show Review SideView |
| `Ctrl+L` | Focus Active Session Composer |
| `Ctrl+N` | Create New Session |
| `Ctrl+\` | Split Centre Group Right |
| `Ctrl+W` | Close Active Centre Tab (or empty split group) |

- **Localization:** User-facing UI strings live centrally in `apps/desktop/src/i18n/vi.ts` (Vietnamese primary locale, `vi-VN` number/locale formatting).
- **CSP & Asset Constraints (`tauri.conf.json`):** `default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' blob:; font-src 'self'; connect-src ipc: http://ipc.localhost ws://127.0.0.1:*; worker-src 'self'`. All fonts, icons (`lucide-react` + local SVGs), and Monaco workers are bundled locally—never load external CDN fonts, scripts, or images.

---

## 9. UI Design Do's and Don'ts

- **Do** use tokens from `tokens.css` (`var(--bg)`, `var(--panel)`, `var(--accent)`, `light-dark(...)`, `color-mix(...)`) for every new component so Dark, Light, and System themes work automatically.
- **Do** use CSS container queries (`@container`) for components placed inside `SideView`, `CentreGroups`, or `InfoPane`, because users resize split panes independently of window width.
- **Do** use the shared `Select` component (`src/ui/Select.tsx`) and native `<dialog>` elements for dropdowns and modals so they stack cleanly over Monaco and `noVNC` canvases.
- **Do** preserve compact density (`--row-height`) and `tabular-nums` in lists, diffs, and telemetry strips.
- **Don't** hard-code dark-only hex colors without `light-dark()` or theme-aware `color-mix()`.
- **Don't** load external fonts, external images, or inline scripts (blocked by Tauri CSP).
- **Don't** create nested scrollbars inside inline tool rows—tool output expands cleanly within the virtualized chat scroll container.
- **Don't** read/write filesystem paths, credentials, or network APIs directly from React/WebView2; all I/O flows through typed Tauri commands/channels to `windagent-runtime-host`.

---

## 10. Companion Documentation Portal (`docs/assets/docs.css` · v3 "Spec")

The static HTML documentation portal (`docs/`) follows a sister visual language optimized for long-form technical reading (`--measure: 44rem`, 3-column docs shell with sticky left nav `16.5rem` and right TOC `13rem`, zero JavaScript, `file://` compatible):
- **Palette:** Light `#fbfbfc` / `#ffffff` with ink `#10141c` and indigo accent `#3b4fd8`; Dark `#0d1016` / `#131720` with ink `#eef1f6` and accent `#8b9bff`.
- **Typography:** `"Segoe UI Variable Text"` / `"Segoe UI"` / `"Inter"` for body, `"Cascadia Code"` / `"JetBrains Mono"` for code.
- **Status Chips:** Styled strictly via `data-state` (`pass`, `approved`, `in-review`, `draft`, `done`, `planned`, `fail`), keeping `data-status` reserved for WindDoc entity metadata.

---

# Part 2: System Architecture & Technical Design

## 1. Product Identity & Technology Stack

**WindAgent V2** (`io.windagent.v2`) is a local-first, multi-model desktop AI coding workbench and autonomous agent platform built primarily for **Windows x64** (with Linux guest binaries for its embedded microVM execution plane).

| Layer | Technology & Pinned Versions |
|---|---|
| **Desktop Shell** | Tauri `2.13.0` (`wry` WebView2, `tray-icon`, `dialog`, `notification`, `single-instance`), NSIS current-user installer |
| **Frontend UI** | React `19.3.1`, TypeScript `5.9.3`, Vite `8.4.1`, Bun `1.4.5`, Zustand `5.1.0`, `oxlint` `1.96.0` |
| **Rich UI Widgets** | `monaco-editor` `0.58.0`, `react-resizable-panels` `4.27.2`, `@tanstack/react-virtual` `3.14.32`, `@xterm/xterm` `5.5.0`, `@novnc/novnc` `1.7.0`, `lucide-react` `1.89.0` |
| **Backend & Sidecar** | Rust `1.97` (Edition `2024`, Cargo resolver `3`), `tokio` multi-thread runtime, `axum` `0.8.9`, `reqwest` (`rustls`), `rusqlite` `0.43.0` (bundled SQLite WAL) |
| **Protocols & Extensions** | Protocol v3 (ACP-aligned JSON-RPC 2.0), `schemars` `1.2.3` → `json-schema-to-typescript` `16.0.0`, `rmcp` `3.12.1` (MCP client), `lsp-types` `0.97.0`, `chromiumoxide` `0.9.1` (CDP) |
| **Virtualization (G6/G7)** | OpenVMM / NVX fork on Windows Hypervisor Platform (WHP), Ubuntu Linux guest, `windagent-guestd` + `windagent-guest-runtime`, `cua-driver` (MIT, AT-SPI GUI control) |

---

## 2. Monorepo & 14-Member Cargo Workspace Topology

```text
Wind_Agent/
├── apps/desktop/              # React 19 + Vite UI (@windagent/desktop)
│   └── src-tauri/             # Cargo member: windagent-desktop (Tauri shell & IPC bridge)
├── crates/                    # 13 Rust backend/guest crates
├── docs/                      # Canonical static HTML specs, ADRs (G0–G7, DOC), Atlas
├── scripts/                   # Bun orchestration (g0.ts, gen-protocol.ts)
└── tools/                     # winddoc CLI, bench, guest-build, safety-eval, vm-patch
```

| Cargo Member | Package Name | Responsibility |
|---|---|---|
| `apps/desktop/src-tauri` | `windagent-desktop` | Native Windows window, tray icon, dialogs, Tauri IPC bridge, Job Object supervisor for sidecar |
| `crates/runtime-host` | `windagent-runtime-host` | Sidecar binary (`windagent-runtime-host.exe`): sole writer of state, JSON-RPC v3 router, actors, MCP/LSP/Hooks/Skills/Scheduler/GuestdHub |
| `crates/protocol` | `windagent-protocol` | Canonical Protocol v3 wire structs, JSON Schema generation (`gen-schema`), shared domain types |
| `crates/agent` | `windagent-agent` | Agent turn loop, context projection & compaction, bundled skills, tools, plan/spec/mode gates, repeat guard, review, checkpoints, subagents, VM exec bridge |
| `crates/gateway` | `windagent-gateway` | Multi-provider LLM streaming gateway, loopback translation proxy, routing/failover/circuit-breakers, budgets, Ollama discovery, web search, Decision Provider & Safety Judge |
| `crates/workspace` | `windagent-workspace` | Workspace registry, safe path resolution, file read/search, repo map, file watcher, atomic multi-file NTFS ChangeSet compiler/commit/rollback & 3-way review |
| `crates/store` | `windagent-store` | Append-only JSONL session event log, rebuildable SQLite WAL projection index, SHA-256 Content-Addressed Store (CAS), redacted audit logs, retention |
| `crates/policy` | `windagent-policy` | Hard security rules, command classification, auto-permission evaluation, opaque single-use approval tokens |
| `crates/platform` | `windagent-platform` | Windows OS primitives: profile paths, Credential Manager, Job Objects, restricted tokens, process utilities |
| `crates/browser` | `windagent-browser` | Native Chrome DevTools Protocol (`chromiumoxide`) browser lifecycle, actions, DOM/accessibility snapshots, screencast |
| `crates/vm` | `windagent-vm` | NVX/OpenVMM microVM lifecycle on WHP, sparse/fixed virtual disks, admission control, hotplug CPU/RAM, network egress presets (Internet on / LAN blocked), GUI template |
| `crates/guestd-proto` | `windagent-guestd-proto` | Framing, message schemas, and constants for host ↔ guest daemon protocol |
| `crates/guestd` | `windagent-guestd` | Long-lived Linux guest supervisor daemon (reverse TCP tunnel with per-session token, parallel exec/PTY, file watch, streaming sync, guest-runtime supervision) |
| `crates/guest-runtime` | `windagent-guest-runtime` | Linux guest agent runtime executing the full `windagent-agent` loop inside the VM (`ADR-G7-005`) |

---

## 3. Four Trust Boundaries & Process Lifecycle

WindAgent V2 enforces **four strict trust boundaries** (`DES-ARCH-001` / `DES-G3-001`):

```text
[Zone 1 · Least Trusted]    WebView2 UI (React 19 + Monaco + xterm + noVNC)
                              │  Tauri invoke + Channel (typed)
                              ▼
[Zone 2 · Shell & Bridge]   Desktop Shell (WindAgent.exe)
                              │  JSON-RPC 2.0 · Protocol v3 · length-prefixed stdio
                              ▼
[Zone 3 · Execution & Keys] Runtime Host Sidecar (windagent-runtime-host.exe)
                              │  (owns AppData profile, SQLite, CAS, Credential Manager)
        ┌─────────────────────┼──────────────────────┬─────────────────────┐
        ▼                     ▼                      ▼                     ▼
[Zone 4 · External / Untrusted]
  Model Providers (HTTPS)   Web / CDP Browser   Child Job Objects     Workspaces &
                                                & External Agents     Linux MicroVM
                                                (MCP/LSP/ACP/Hooks)   (OpenVMM/WHP)
```

- **Zone 1 (WebView2 UI):** Zero direct access to filesystem, processes, arbitrary network, or secrets.
- **Zone 2 (`WindAgent.exe`):** Validates IPC payloads against protocol types, owns native windows and OS file dialogs, supervises the sidecar inside a Windows Job Object (`KILL_ON_JOB_CLOSE`), holds no API keys or session records.
- **Zone 3 (`windagent-runtime-host.exe`):** Single-writer authority for sessions, SQLite index, audit logs, CAS objects, and workspace edits; loads API keys into memory only while calling providers.
- **Zone 4 (Untrusted):** Remote LLM APIs, fetched web content, child processes, external ACP/CLI agents, workspace file contents, and guest VM processes.

### Lifecycle Guarantees (`DES-G3-002`, `DES-G3-004`)
1. **Startup:** Shell opens immediately → spawns sidecar → `initialize` handshake (capabilities & max frame size) → background recovery: (a) ChangeSet WAL journal rollback/cleanup before workspace requests, (b) SQLite index check/rebuild, (c) CAS retention cleanup. Any leftover `Queued`/`Running`/`CancelRequested` turns are closed as `Interrupted`.
2. **Graceful Shutdown vs. User Cancel:**
   - **Shutdown:** Bridge sends `shutdown` → host cooperatively stops active turns as `interrupted` (`stop_reason: "shutdown"`, resumable via `session/resume`), flushes event-log batches, checkpoints SQLite WAL, closes child Job Objects, and exits (bridge waits up to `3 s` before terminating the Job).
   - **User Cancel:** `session/cancel` is idempotent (`ADR-G1-002`), drops provider streams, resolves pending approvals as cancelled, terminates child Job Objects, and emits `turn_completed { stop_reason: "cancelled" }` (5 s cleanup watchdog → `FailedCleanup`).

---

## 4. Protocol v3 & Host Concurrency Model

- **Wire Protocol (`ADR-G3-001`, `ADR-G3-009`):** JSON-RPC 2.0 framed with length prefixes over `stdio`. Rust types in `crates/protocol` are the single source of truth; `bun run gen:protocol` runs `gen-schema` and generates `apps/desktop/src/generated/protocol.ts`.
- **Low-Latency Streaming (`NFR-M1-001`):** Provider SSE → Gateway adapter → `SessionActor` → `rpc_writer` (unbatched over IPC) → Bridge → Tauri Channel → React store. Disk writes to the JSONL event log are batched (`≤ 64` events or `250 ms`).
- **Actor Concurrency (`DES-G3-005`, `ADR-G3-008`):**
  - `rpc_reader` / `rpc_writer`: Single owner of `stdout` with bounded backpressure (never silently drops notifications; splits oversized payloads by API design).
  - `WorkspaceActor` (1 per open workspace): Owns `WorkspaceEngine`, serializes atomic ChangeSet commits, manages workspace edit locks, rejects stale base-file revisions.
  - `SessionActor` (1 per loaded session): Single writer of that session's JSONL event log; enforces at most one active turn per session while allowing multiple sessions to run concurrently across or within workspaces.
  - **SQLite Writer Thread:** Single blocking writer fed via channel; concurrent reads use read-only WAL connections via `spawn_blocking`.
  - **Memory Budget (`NFR-M1-004`):** File content cache capped at `64 MB` LRU per host; session history paged in `500`-item slices.

---

## 5. Core Subsystems

### 5.1 Agent Runtime (`crates/agent`)
- **Session / Turn / Item Model (`ADR-G3-002`):** Structured turn loop executing context projection, automatic compaction, tool dispatch, verification/finish gates, repeat guards, steering, subagent delegation, and checkpoint/rewind (`ADR-G5-008`).
- **Rust-Side Mode Gate (`ADR-G5-001`, `ADR-G5-005`):** Enforces read-only `Plan` mode and structured Specs (`requirements.md`, `design.md`, `tasks.md`) before normal tool permission evaluation.
- **Bundled Skills (`crates/agent/src/bundled/`):** Ships built-in skills (`repo-orientation`, `writing-spec`, `working-checklist`, `scope-discipline`, `systematic-debugging`, `test-first-bugfix`, `verification-before-completion`, `requesting-review`, `time-and-budget`) alongside workspace/user Agent Skills (`ADR-G5-002`).

### 5.2 Workspace Engine & Atomic ChangeSets (`crates/workspace`)
- **Path & Repo Services (`ADR-G3-006`):** Normalized workspace-rooted path resolution, `.gitignore`-aware search/tree traversal, repo map generation, and debounced file watching (`notify`).
- **Atomic NTFS ChangeSets (`POC-G3-003`):** Multi-file edits compile into a ChangeSet with pre-image snapshots stored in CAS and a WAL commit journal (`journal/<workspace_id>/<changeset_id>.wal`). Interrupted commits roll back deterministically by SHA-256 hash; applied edits emit `changeset_applied` and update Monaco via `pushEditOperations` with undo stops.

### 5.3 Model Gateway, Loopback Proxy & Routing (`crates/gateway`)
- **Built-in Providers (`crates/gateway/src/providers.rs`):** `openai`, `openai-codex`, `anthropic`, `gemini`, `openrouter`, `nvidia`, `opencode-go`, `opencode-zen`, and local `ollama` (`http://127.0.0.1:11434`), plus user-defined custom providers.
- **Multi-Protocol Translation & Loopback (`ADR-G4-001`):** Supports OpenAI Chat Completions, OpenAI Responses, Anthropic Messages, Gemini `generateContent` / Live / Decisions, and Ollama APIs, including a local loopback gateway that issues scoped **leases** so external agents or guest VMs can call models without ever seeing provider API keys.
- **Routing, Failover & Budgets (`ADR-G4-002`, `ADR-G4-003`):** Circuit-breaker health tracking, tiered auto-model routing (`light` / `standard` / `strong` / `fallback`) backed by a fast classifier, rate-limit handling, and per-provider/global spend budgets.
- **Web Search (`ADR-G4-004`):** Multi-backend web search (e.g., Exa and configured search backends) plus policy-gated `web_fetch`.

### 5.4 Storage & Profile Layout (`crates/store`, `DES-G3-006`)
Profile root is `%APPDATA%\io.windagent.v2.dev\` (Dev) or `%APPDATA%\io.windagent.v2\` (Prod), overridable with an absolute `WINDAGENT_PROFILE_ROOT`:

```text
<profile_root>/
├── sessions/<yyyy>/<session_id>.jsonl        # Append-only canonical event log
├── index/windagent.sqlite (+ -wal)           # Rebuildable SQLite projection index
├── audit/<yyyy-mm>.jsonl                     # Append-only, redacted audit trail
├── store/objects/<aa>/<sha256>               # CAS for pre-images & large tool outputs
├── journal/<workspace_id>/<changeset_id>.wal # Atomic ChangeSet commit journals
├── catalog/models.user.json                  # Refreshed & custom model catalog
├── config/settings.json, workspaces.json     # User settings & workspace registry
└── logs/host-<date>.log                      # Rotating redacted logs (7 × 10 MB)
```

API credentials are stored exclusively in **Windows Credential Manager** under `WindAgentV2.Dev/<provider>` or `WindAgentV2.Prod/<provider>` (never written to disk or exposed to WebView2/guest VMs).

### 5.5 Extensibility, Browser & Background Runs (`G4` / `G5`)
- **Host Process Substrate (`ADR-G5-001`):** Unified supervisor for long-lived child processes (`MCP` stdio servers, `LSP` servers, and `Hooks`) using `KILL_ON_JOB_CLOSE`, `CREATE_NO_WINDOW`, and allowlisted environments.
- **MCP Client (`ADR-G5-003`):** Built on `rmcp` supporting stdio and streamable HTTP with OAuth.
- **Hooks (`ADR-G5-004`):** Claude Code-compatible lifecycle hooks (event matchers, JSON over stdin/stdout, exit code `2` to block).
- **LSP (`ADR-G5-007`):** Language server integration for Rust, TypeScript/JavaScript, and Python with automatic diagnostics and install prompts.
- **Browser Automation (`crates/browser`, `ADR-G4-005`):** Native CDP control (`chromiumoxide`) with accessibility snapshots and live screencast preview in the UI.
- **Agent Manager, Schedules & ACP (`ADR-G5-010`..`012`):** Background runs, cron/scheduled tasks, external ACP client registry, and system tray approval notifications.

---

## 6. Virtual Machine Execution & Dual Execution Modes (`G6` & `G7`)

### 6.1 MicroVM Foundation (`G6`, `ADR-G6-001`, Implemented)
- Runs an Ubuntu Linux guest inside an **NVX / OpenVMM microVM** on Windows Hypervisor Platform (WHP) with root privileges inside the guest.
- **Network Isolation:** Open Internet egress for package installs and research, **LAN blocked**, and reverse TCP tunnel (`10.0.0.1:<guestd_port>`) authenticated by per-session token back to `GuestdHub` on the host.
- **Daemon (`windagent-guestd`):** Handles parallel command execution, PTY terminals (`@xterm/xterm`), file watching, streaming sync, and re-attachment after host restarts.
- **Live Display & Accessibility GUI (`DOC-G6-006`):** Supports live CPU/RAM hotplug, embedded `noVNC` streaming display with Human/Agent input lease toggling, and GUI automation via `cua-driver` (MIT) over Linux AT-SPI accessibility trees (no raw screenshots required for control).

### 6.2 Dual Execution Modes (`G7`, `DOC-G7-001` & `ADR-G7-001..005`, Target Architecture)
G7 refines execution into two cleanly separated modes:

```text
┌─────────────────────────── Windows Host (Control Plane) ───────────────────────────┐
│ Tauri UI ── IPC ──► runtime-host                                                   │
│                      ├─ Session Registry, SQLite Event Log, Workspace ChangeSets   │
│                      ├─ Model Gateway (API keys, budgets, scoped VM leases)        │
│                      ├─ Decision Provider (Ollama local → Gateway API fallback)    │
│                      ├─ [Mode 1: Host Auto]                                        │
│                      │    Hard Policy Rules → Fast Path → Safety Judge (allow/block)│
│                      │    → Restricted Token + Job Object Sandbox                  │
│                      └─ [Mode 2: Shared AgentVm (Default)]                         │
│                           VM Proxy ◄── token tunnel ──► windagent-vm (WHP/OpenVMM) │
│                           Fixed virtual disk (default 32 GiB, 2 vCPU, 4 GiB RAM)   │
└────────────────────────────────────────────┬───────────────────────────────────────┘
                                             ▼
┌────────────────────── AgentVm (Long-Lived Ubuntu Linux, Root) ─────────────────────┐
│ windagent-guestd (supervisor)                                                      │
│   ├─ windagent-guest-runtime (Session A · /agents/A/work · cgroup A)               │
│   ├─ windagent-guest-runtime (Session B · /agents/B/work · cgroup B)               │
│   └─ Shared toolchains (git, Rust, Node, Bun, Python, ripgrep) & GUI template      │
└────────────────────────────────────────────────────────────────────────────────────┘
```

1. **Host Auto Mode (`ADR-G7-001`, `ADR-G7-002`, `ADR-G7-003`):**
   - For Windows-native tasks (Tauri, MSVC, PowerShell, desktop apps).
   - Every side-effecting action flows through: **Hard Rules (`windagent-policy`)** → **Fast Path** (workspace reads/edits and safe read-only commands) → **Fail-Closed Safety Judge** (receives *only* trusted user intent, normalized action, and host-computed facts—never untrusted tool outputs or web text; returns binary `allow` or `block`, never prompts the user; timeouts/errors fail closed to `block`).
   - Approved commands still execute inside Windows Restricted Token + Job Object sandboxes (`ADR-G4-006`).
2. **Shared VM Mode (`ADR-G7-004`, `ADR-G7-005` — Default for new sessions when WHP is available):**
   - One long-lived shared `AgentVm` backed by a fixed-size virtual disk (default `32 GiB`, `2 vCPU`, `4 GiB RAM`, adjustable in UI with CPU/RAM hotplug).
   - Each session runs a full `windagent-guest-runtime` process inside its own directory and cgroup without rebooting the VM; sessions survive Desktop/Host restarts and reattach seamlessly.
   - Code enters by streaming copy (skipping secrets) and returns via streamed diff → host 3-way **ChangeSet** (host never mounts guest filesystems, never follows guest symlinks, and never runs `git` on guest-produced trees).

---

## 7. Security Boundaries, Build & Verification

### 7.1 Security Invariants
- **Profile Isolation (`ADR-G0-002`):** Dev (`io.windagent.v2.dev`) and Production (`io.windagent.v2`) maintain separate AppData directories, WebView2 user-data folders, and Credential Manager namespaces.
- **No Secret Leakage:** API keys never enter WebView2 state, log files (redacted), audit logs (redacted), or guest microVMs (gateway lease only).
- **Single-Use Approval Tokens (`DES-G3-004`):** Bound to `{session_id, turn_id, tool_call_id, action_hash}` (SHA-256 of canonicalized tool + paths + args), invalidated on turn completion or cancellation, and re-checked against the cancellation token immediately before execution.

### 7.2 Standard Workspace Commands (Run from Repo Root)

| Command | Purpose |
|---|---|
| `bun run bootstrap` | Bootstrap local dependencies and environment |
| `bun run dev` | Run Vite HMR + Tauri Desktop in Dev profile |
| `bun run check` | Typecheck, lint (`oxlint`), and Rust checks |
| `bun run test` | Run workspace test suites |
| `bun run build` | Build production desktop bundle and NSIS installer |
| `bun run smoke` | Run release smoke checks |
| `bun run gen:protocol` | Regenerate JSON Schema from `windagent-protocol` and TypeScript types |
| `pnpm run winddoc -- sync` | Synchronize nav, breadcrumbs, metadata, TOC, and pagers in `docs/` |
| `pnpm run winddoc -- validate` | Validate WindDoc IDs, relations, links, and static HTML security gates |

### 7.3 Canonical Documentation Index

- **Hub & Gate Status:** `docs/index.html` (`DOC-HUB-000`)
- **Agent Workflow & Style Guide:** `docs/contributing/agent-workflow.html` (`DOC-GOV-101`), `docs/contributing/style-guide.html` (`DOC-GOV-102`)
- **Architecture by Gate:** `docs/G1/system-architecture.html`, `docs/G3/system-architecture.html`, `docs/G4/index.html`, `docs/G5/index.html`, `docs/G6/agent-vm-report.html`, `docs/G7/index.html`
- **Architecture Decision Records:** `docs/adr/index.html` (`ADR-G0-*` through `ADR-G7-*`, `ADR-DOC-*`)
