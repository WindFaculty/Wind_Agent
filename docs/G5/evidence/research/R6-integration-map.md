# R6 · WindAgent integration map for M3a

Read-only survey of `D:\code_ca_nhan\Wind_Agent`. The repository is Apache-2.0 (`LICENSE:1-3`), with a Rust 2024 backend (`Cargo.toml:18-19`) and a TypeScript/React desktop UI under `apps/desktop/src` (for example `apps/desktop/src/app/App.tsx:1-37`). No files were modified and no builds, tests or window-opening commands were run.

## 1. Summary table

| # | Feature | Existing foundation | Primary insertion points | Main constraint |
|---|---|---|---|---|
| 1 | Skills | `Tool`/`ToolRegistry`, prompt composer, workspace walker | `crates/agent/src/tools/mod.rs:222-308`, `crates/agent/src/prompt/mod.rs:37-45`, `crates/workspace/src/search.rs:121-138` | `.windagent` is excluded from walks (`search.rs:196-198`); profile is a protected path (`crates/policy/src/action.rs:161-181`) |
| 2 | MCP client | Tool trait, ACP JSON-RPC-over-stdio, Job spawning, reqwest | `crates/agent/src/external/acp.rs:21-119`, `crates/agent/src/external/mod.rs:985-1039`, `crates/protocol/src/v3/settings.rs:142-200` | New tool names/permissions/settings must cross the protocol schema (`crates/protocol/src/v3/mod.rs:43-142`) |
| 3 | Hooks | Loop, turn lifecycle, permission broker, process runner | `crates/agent/src/loop_.rs:670-891`, `crates/agent/src/session/mod.rs:1127-1439` | Hooks are arbitrary code; they must not bypass policy/approval |
| 4 | Plan mode | `InfoTab` already has `plan`; `todo_write` | `apps/desktop/src/state/uiStore.ts:13`, `crates/agent/src/tools/todo.rs:33-69`, `crates/agent/src/session/mod.rs:600-622` | Read-only must be enforced in Rust, not by prompt text |
| 5 | Memory | Compaction/summary pipeline, event log, SQLite index | `crates/agent/src/context/mod.rs:106-171,317-351`, `crates/store/src/eventlog.rs:351-376` | The index is rebuildable; memory stored only there is lost (`crates/store/src/index.rs:1261-1270`) |
| 6 | LSP | Long-lived BrowserManager precedent, Job, JSON-RPC code | `crates/runtime-host/src/state.rs:348-376`, `crates/agent/src/external/acp.rs:21-119`, `apps/desktop/src/features/editor/monaco.ts:1-95` | Long-lived native processes need lifecycle, sandbox and shutdown handling |
| 7 | Checkpoint & rewind | ChangeSets with CAS pre-images, per-turn review, append-only log | `crates/workspace/src/review.rs:87-98,415-462`, `crates/store/src/eventlog.rs:1-6` | The event log cannot be truncated (`eventlog.rs:695-724`) |
| 8 | Browser search backend | `SearchBackend::Browser` enum and labels, BrowserManager | `crates/gateway/src/search.rs:119-126,224-243,292-306`, `crates/browser/src/manager.rs:302-331` | `gateway` does not depend on `browser` (`crates/browser/Cargo.toml:8-18`) |
| 9 | Revoke grant UI | `revoke_workspace_grant`, settings plumbing | `crates/platform/src/sandbox.rs:631-664`, `crates/runtime-host/src/rpc/handlers/workspace.rs:107-121` | No product caller today; only tests call it |
| 10 | Codex warnings | Codex JSONL mapper | `crates/agent/src/external/mod.rs:695-797,933-978` | Warning vs error distinction is lost in `Mapped::Error` |
| 11 | Workspace ready time | Index recovery/rebuild and UI hydration | `crates/runtime-host/src/state.rs:260-276,853-953`, `apps/desktop/src/state/runtime.ts:46-55,128-135` | `session/list` blocks on `IndexHandle::access()` |

## 2. Shared substrate

**Tool contract and model visibility.** A tool implements `Tool`: `manifest()` plus optional `actions()` and async `execute()` (`crates/agent/src/tools/mod.rs:222-231`). Its `ToolManifest` carries the model-facing English description, a schemars-generated JSON Schema, a `ToolKind` and a `DefaultPolicy` (`tools/mod.rs:39-55`). `ToolRegistry::m1()` registers the built-ins (`tools/mod.rs:242-258`), `register()` adds more (`tools/mod.rs:268-270`), and `specs()` converts manifests to gateway `ToolSpec`s (`tools/mod.rs:289-302`). The loop sends those specs on every model request (`crates/agent/src/loop_.rs:228,286-297`). Optional tools use `register_browser_tools`/`unregister_browser_tools` as a template (`tools/mod.rs:272-281`).

**Policy and approvals.** Before execution the loop calls `tool.actions(args, ctx)` (`loop_.rs:698-706`), evaluates each action against `Rules` (`loop_.rs:707-730`; `crates/policy/src/decision.rs:59-60`), and for `Ask` mints a one-time token bound to session, turn, tool call and argument hash (`crates/agent/src/permission.rs:64-107`). The UI answers `permission/respond` (`permission.rs:113-139`); the loop waits (`permission.rs:144-169`) and passes `outside_approved`, `secret_approved`, `network_approved` into `ToolContext` (`loop_.rs:781-835`; `tools/mod.rs:150-161`). `PermissionCategory` is a closed protocol enum (`crates/protocol/src/v3/common.rs:254-267`).

**Prompt assembly.** `compose_system()` appends workspace `AGENTS.md`/`CLAUDE.md` to the compiled Vietnamese system prompt (`crates/agent/src/prompt/mod.rs:8,13,20-45`). `build_system()` adds an `extra` string and the compaction summary (`crates/agent/src/context/mod.rs:298-313`); the loop currently passes `""` for `extra` (`loop_.rs:226`), which is the cheapest injection point for skills, plan-mode rules or memory.

**Persistence.** Sessions are JSONL event logs: append-only, one `write_all`+`sync_data` per batch, with sync lines for torn-tail detection (`crates/store/src/eventlog.rs:1-6,695-752`). `StoredEvent` is a closed enum with a `Raw` fallback that preserves unknown events (`eventlog.rs:340-376,410-467`); readers validate sequence continuity (`eventlog.rs:767-773,902-948`). The SQLite index is a rebuildable projection (`crates/store/src/index.rs:25-140,1223-1237,1261-1302`). Protocol v3 DTOs are the single source of truth for the JSON Schema and generated TypeScript (`crates/protocol/src/v3/mod.rs:1-5`; `crates/protocol/src/bin/gen-schema.rs:15-148`; `scripts/gen-protocol.ts:6-32`; `package.json:13`).

**Changesets and revert.** Every agent write goes through a `ChangeSet` commit with a write-ahead journal and CAS pre-images (`crates/workspace/src/changeset/mod.rs:1-7`; `crates/workspace/src/changeset/commit.rs:1-7,73-88`; `crates/workspace/src/changeset/journal.rs:1-6`). `ReviewStore` keeps per-turn changesets (`crates/workspace/src/review.rs:60-98`) and revert builds an inverse changeset from current content, reporting conflicts instead of overwriting (`review.rs:1-8,415-462`).

**Process sandbox and external agents.** `run_command` runs under a Job Object and, by default, a restricted token; `SandboxGrant::prepare` creates persistent profile/workspace ACEs and a per-run scratch (`crates/agent/src/exec.rs:1-11,535-554`; `crates/platform/src/sandbox.rs:567-623`). External Codex/Claude/ACP agents use the same Job primitives with scrubbed environments and stdin-delivered tasks (`crates/agent/src/external/mod.rs:1-6,985-1039`; `crates/platform/src/job.rs:628,684-693`).

**Settings and UI plumbing.** `HostSettings` is the host-owned config DTO (`crates/protocol/src/v3/settings.rs:142-200`), loaded from `<profile>/config/settings.json` (`crates/runtime-host/src/state.rs:1088-1114`) and held in `HostState.settings` (`state.rs:348-376`). `settings/update` validates, persists, then pushes changes into every live session (`crates/runtime-host/src/rpc/handlers/misc.rs:664-740`). Every new RPC method must be added to `ClientMethod` (`crates/protocol/src/v3/mod.rs:43-142`), the Tauri bridge allowlist (`apps/desktop/src-tauri/src/rpc_v3.rs:102-111,125-199`), the TS `MethodTypes` map (`apps/desktop/src/ipc/client.ts:138-192`) and the Rust router (`crates/runtime-host/src/rpc/handlers/mod.rs:28-77`).

## 3. Item-by-item map

### 1. Skills (SKILL.md from workspace dirs, app store, Git installs)

No skill loader exists in `crates/*/src` or `apps/desktop/src`; the product design only mentions a per-workspace skill catalog (`docs/product/agent-workbench.html:197,211`).

- Discovery in a workspace starts at `Workspace::root()` (`crates/workspace/src/registry.rs:110-117`). `walk_files` is the existing walker (`crates/workspace/src/search.rs:121-138`) but it skips hidden/gitignored entries by default (`search.rs:162-173`) and `walk_entries` is private (`search.rs:155-161`); `.windagent` is explicitly filtered out (`search.rs:196-198`). A skill scanner needs a new public workspace API or direct `fs` reads.
- The app-owned store is `ProfileRoot`: `config_dir()` for configuration (`crates/store/src/paths.rs:82-84`), the root itself for data (`paths.rs:17-33`), CAS for blobs (`paths.rs:64-72`), and `.windagent` for workspace-local state (`paths.rs:26-29`).
- Model exposure: add a `skill` tool (manifest description pattern at `crates/agent/src/tools/mod.rs:47-55,222-231`) and/or inject the skill index through `build_system(..., extra)` at `crates/agent/src/loop_.rs:226` (`crates/agent/src/context/mod.rs:298-313`).
- Git installs would normally use `run_command` (`crates/agent/src/exec.rs:64-90`), but the profile root is a protected path (`crates/policy/src/action.rs:161-181`) and the restricted token only owns workspace plus sandbox scratch/cache (`crates/platform/src/sandbox.rs:467-509`). Installing into the app store therefore needs a host-side handler, not an agent tool.
- Settings/UI: extend `HostSettings` (`crates/protocol/src/v3/settings.rs:142-200`) and `SettingsView` (`apps/desktop/src/features/settings/SettingsView.tsx:191-421`).

Risks/questions: skill text is instruction content and a prompt-injection vector; a git-installed skill is untrusted code/content; how to scope skills per workspace; token cost of listing versus loading; whether skills may instruct tool use that bypasses policy (they must not).

### 2. MCP client (stdio + streamable HTTP)

No MCP client exists; `docs/G4/index.html:214` records that MCP was deliberately deferred to M3.

- Tool adapter: implement `Tool` (`crates/agent/src/tools/mod.rs:222-231`) per MCP tool, register through `Session::register_tool` (`crates/agent/src/session/mod.rs:609-612`) or `set_tools` (`session/mod.rs:614-622`). Names collide in a `BTreeMap` keyed by name (`tools/mod.rs:235-238`), so namespace as `mcp__server__tool`.
- Stdio transport: the ACP client is a working JSON-RPC-over-stdio precedent (`crates/agent/src/external/acp.rs:21-70,73-119`), and process spawning with pipes/Job is in `crates/agent/src/external/mod.rs:985-1039` and `crates/platform/src/job.rs:684-693`.
- HTTP transport: the agent crate already depends on reqwest (`crates/agent/Cargo.toml:10`); SSRF/private-network handling and approval live in `web_fetch` (`crates/agent/src/tools/web_fetch.rs:29-36,128`) and policy (`crates/policy/src/decision.rs:40-46`).
- Config/secrets: add an MCP section to `HostSettings` (`crates/protocol/src/v3/settings.rs:142-200`), but environment secrets should use the credential abstraction (`crates/gateway/src/credentials.rs:16-19`; `crates/platform/src/cred.rs:127-195`) rather than plaintext settings. `SettingsView`'s ACP agent list is the closest UI pattern (`apps/desktop/src/features/settings/SettingsView.tsx:371-421`).
- Lifecycle: host-owned managers live as `HostState` fields (`crates/runtime-host/src/state.rs:348-376`); `BrowserManager` is the precedent (`state.rs:421-429`) with shutdown at `state.rs:1052`. Per-session wiring happens in `actors.rs:394-431` and `450-490`.
- Permissions: either reuse `ExternalAgent`/`InstallOrDownload` (`crates/policy/src/decision.rs:186-200`) or add a category, which means touching `common.rs:254-267`, i18n (`apps/desktop/src/i18n/vi.ts:325+`), the schema and every exhaustive match.

Risks/questions: MCP servers are arbitrary executables; tool results are untrusted and must be wrapped (the loop's `<untrusted>` wrapper is at `crates/agent/src/loop_.rs:1000-1019`); server crash/restart; HTTP auth and SSRF; secret handling; capability negotiation for UI management.

### 3. Hooks (before/after tool calls, session/turn events, Claude Code compatible)

There is no hook engine. The existing "hook" names are unrelated: changeset commit stage callbacks (`crates/workspace/src/changeset/commit.rs:80-88`) and shutdown hooks (`crates/runtime-host/src/rpc/context.rs:37-45`).

- Pre-tool: `execute_one` is the single choke point (`crates/agent/src/loop_.rs:670-841`), with policy at `698-730`, approval at `750-781`, and the actual call at `826-836`. Post-tool: `append_tool_result` (`loop_.rs:843-891`).
- Session/turn events: `start_turn` (`crates/agent/src/session/mod.rs:1127-1196`), `finish_turn` (`session/mod.rs:1376-1439`), `prompt` (`1108-1114`), `cancel` (`1269`), `compact_now` (`1785`). The host drives turns from `spawn_turn` (`crates/runtime-host/src/rpc/handlers/session.rs:63-78`).
- Claude Code compatibility: the repo's own `.claude/settings.json:1-27` shows the settings file Claude reads (schema URL at line 2); a `hooks` object would live there [inferred].
- Execution should reuse the sandboxed command runner (`crates/agent/src/exec.rs:64-90,535-554`) rather than raw `std::process`.
- Observability/persistence: audit kinds are in `crates/store/src/audit.rs:31-41`; a new `SessionUpdate` variant requires `notification.rs:92-310` plus `event_for_update` (`session/mod.rs:2034-2193`) and an event-log type (`crates/store/src/eventlog.rs:351-376`).
- Config/UI: `HostSettings` and `SettingsView` as above.

Risks/questions: hooks are code execution and must not silently bypass approvals; blocking versus non-blocking semantics; timeout/cancel; recursion if a hook triggers a tool; output injection into context; Claude hook exit-code conventions.

### 4. Plan mode (read-only light plan + full spec requirements/design/tasks)

No plan-mode state exists. The UI already reserves a `plan` tab (`apps/desktop/src/state/uiStore.ts:13`) whose panel only renders the todo list (`apps/desktop/src/app/InfoPane.tsx:87-93,216-217`), fed by the `todo_write` tool (`crates/agent/src/tools/todo.rs:33-69`).

- Enforcement: filter the registry with `ToolRegistry::without` (`crates/agent/src/tools/mod.rs:262-266`) or `Session::set_tools` (`crates/agent/src/session/mod.rs:614-622`), keeping `ToolKind::Read` tools (`crates/protocol/src/v3/common.rs:220-231`; loop partitioning at `crates/agent/src/loop_.rs:593-599`) plus `todo_write` and a plan-writer.
- Policy backup: `set_rules` exists (`session/mod.rs:600-607`) but has no production caller; `Rules` only supports deny lists (`crates/policy/src/decision.rs:15-22`), so a true read-only allowlist needs either new rules or a mode gate in `loop_.rs:698-730`.
- Mode carrier: `SessionParams` (`session/mod.rs:131-150`), `SessionPromptParams` (`crates/protocol/src/v3/session.rs:163-175`) or a new `session/set_mode` method (full plumbing listed in §2).
- Spec artifacts: plan files could be normal workspace files (written through changesets, `crates/workspace/src/changeset/mod.rs:1-7`) or app state under `.windagent` (`crates/store/src/paths.rs:13,26-29`). The `plan` InfoPane tab and `Composer` (`apps/desktop/src/features/chat/Composer.tsx:57-115`) are the UI surfaces.

Risks/questions: prompt-only "read-only" is bypassable by MCP/skill/subagent tools; plan files polluting review; how "full spec" documents are versioned; switching modes mid-turn.

### 5. Automatic persistent memory + management UI

No semantic-memory subsystem exists. `crates/runtime-host/src/memory.rs:1-60` is host path/session-store plumbing, not agent memory.

- The compaction pipeline is the closest automatic mechanism: `plan_compaction` (`crates/agent/src/context/mod.rs:106-171`), `summary_request` (`context/mod.rs:315-351`), threshold-driven background prepare (`crates/agent/src/loop_.rs:203-214`), and `compact_now` (`crates/agent/src/session/mod.rs:1785`).
- Injection: `build_system(..., extra)` (`context/mod.rs:298-313`; `loop_.rs:226`) or a `Note` item (`context/mod.rs:248-251`).
- Persistence must not live only in the index: the index is a projection rebuilt from logs (`crates/store/src/index.rs:1261-1270`). Either append new event types (`crates/store/src/eventlog.rs:351-376,410-467`) or use a separate SQLite file like the budget ledger (`crates/store/src/paths.rs:50-53`). Redaction before disk is mandatory (`eventlog.rs:35-64`; `crates/store/src/audit.rs:1-7`).
- Management UI: a new `ActivityView` (`apps/desktop/src/state/uiStore.ts:5-11`) or a Settings panel (`SettingsView.tsx:191-421`), plus new RPC methods and TS types.

Risks/questions: memory poisoning by tool/web content, privacy and secret leakage, unbounded growth, user control (edit/delete), whether memory is per workspace or global, rebuild survival.

### 6. LSP code intelligence (Rust/TS/Python)

No LSP code exists. The design is entirely new.

- Long-lived process ownership: `HostState` fields (`crates/runtime-host/src/state.rs:348-376`) with `BrowserManager` as precedent (`state.rs:368,421-429`) and shutdown integration (`state.rs:1052`).
- Transport: the JSON-RPC line protocol in `crates/agent/src/external/acp.rs:21-119` is directly reusable; spawn under `Job` (`crates/platform/src/job.rs:628,684-693`).
- Tools: implement `Tool` and register optionally like browser tools (`crates/agent/src/tools/mod.rs:272-281`; `crates/agent/src/tools/browser.rs:23-36,65`).
- File identity/versioning: `VersionToken` (`crates/protocol/src/v3/common.rs:194-201`) and the workspace read cache/watcher (`crates/workspace/src/registry.rs:55-70,173-217`).
- Diagnostics to UI: new `SessionUpdate` variant (`crates/protocol/src/v3/notification.rs:92-310`) or Monaco markers in `apps/desktop/src/features/editor/monaco.ts:1-95`.
- Config: `HostSettings`; UI in `SettingsView`; sandbox via `SandboxSpec` (`crates/agent/src/exec.rs:64-90`).

Risks/questions: language servers are large native binaries and arbitrary code; Windows path-to-URI conversion; workspace root(s) and multi-root; indexing cost; diagnostic storms; server crashes; writes to caches outside the sandbox.

### 7. Checkpoint & rewind (files + conversation)

- Files are already checkpointable: each turn's ChangeSets have CAS pre-images and journal records (`crates/workspace/src/changeset/commit.rs:1-7,73-88`), are grouped per turn (`crates/workspace/src/review.rs:87-98`), and revert produces an inverse ChangeSet through the normal commit path with conflict detection (`review.rs:1-8,415-462`). `Snapshot` adds cheap full-tree fingerprints (`crates/workspace/src/snapshot.rs:1-7,58-90`).
- RPC/UI: `changeset/review` is registered at `crates/runtime-host/src/rpc/handlers/changeset.rs:20-30`; the Review view exposes per-turn keep/revert (`apps/desktop/src/features/review/ReviewView.tsx:98-152,196-210`) and the chat view shows per-turn changes (`apps/desktop/src/features/chat/ChatPanel.tsx:245-355`).
- Conversation rewind is the hard part: the event log is append-only and sequence-validated (`crates/store/src/eventlog.rs:1-6,695-724`), and `Session::load` reconstructs items from it (`crates/agent/src/session/mod.rs:327`). `build_messages` only skips items covered by a compaction record (`crates/agent/src/context/mod.rs:175-184`), so a rewind needs either a new persisted rewind/checkpoint event honoured there, or a forked session log. `resume_from` resumes an interrupted turn but does not remove history (`session/mod.rs:1216`). Turn boundaries are recorded as `started_seq`/`ended_seq` (`session/mod.rs:1181-1191,1421-1425`).
- The index can be rebuilt, so deleting projected rows is safe only if the log is authoritative (`crates/store/src/index.rs:1223-1237`).

Risks/questions: uncommitted external edits, revert conflicts, subagent/worktree changesets, what "rewind conversation" means when the log is append-only, index consistency after rewind.

### 8. Browser backend for `web_search`

The enum and labels already exist, but the backend is skipped.

- `SearchBackend::Browser` is declared in the protocol (`crates/protocol/src/v3/settings.rs:101-107`) and mapped to a display name (`crates/gateway/src/search.rs:119-126`); the UI already has a label (`apps/desktop/src/i18n/vi.ts:241`; `apps/desktop/src/features/chat/turnFormat.ts:245-280`).
- `has_configured_backend` returns `false` for Browser (`crates/gateway/src/search.rs:233-243`), `default_backends` omits it (`search.rs:224-227`), and `search()` pushes a "not supported" attempt (`search.rs:292-306`).
- `SearchClient` is constructed both in `HostState::new` and shared with the loopback gateway (`crates/runtime-host/src/state.rs:476-490`; `crates/gateway/src/loopback.rs:105-106,134-158`), and again inside the `web_search` tool (`crates/agent/src/tools/web_search.rs:110-125`).
- `BrowserManager` is already a `HostState` field (`state.rs:368`), with `open_url`/`snapshot` (`crates/browser/src/manager.rs:968,1008`) and browser tools (`crates/agent/src/tools/browser.rs:23-36,65`). Sessions receive it via `set_browser_manager` (`crates/agent/src/session/mod.rs:671-683`).
- Dependency direction: `browser` depends on platform/policy/protocol, not gateway (`crates/browser/Cargo.toml:8-18`), so either gateway gains a browser dependency or gateway defines a trait implemented outside [inferred].

Risks/questions: browser search is HTML extraction, not structured results; latency and anti-bot pages; profile/session state; whether the user's Edge window may be taken over; network policy; headless reliability on Windows.

### 9. UI to revoke a workspace write grant

`revoke_workspace_grant` is implemented (`crates/platform/src/sandbox.rs:631-664`) and has no product caller: only tests call it (`crates/platform/tests/sandbox.rs:432-453,584`). `revoke_all_grants` is likewise test-only (`sandbox.rs:666-707`; tests at `457-482`). The grant itself is applied on the first restricted run (`crates/agent/src/exec.rs:535-554`), the mode is read from `settings.json` by the exec tool (`crates/agent/src/tools/exec_tool.rs:326-336`), and startup sweeps stale grants (`crates/runtime-host/src/state.rs:396-405`).

- Add a host handler near `workspace/close` or `workspace/set_storage` (`crates/runtime-host/src/rpc/handlers/workspace.rs:107-144,146-176`) that calls revoke, then expose it through `ClientMethod`/bridge/TS.
- Wire `settings/update` when the sandbox mode becomes `job_only` (`crates/runtime-host/src/rpc/handlers/misc.rs:664-740`).
- UI: the workspace-scoped storage panel is the natural template (`apps/desktop/src/features/settings/SettingsView.tsx:259-275`), with status in `StatusBar` (`apps/desktop/src/features/workspace/StatusBar.tsx:19-101`).

Risks/questions: revoking while a sandboxed process is still running; DACL removal failures; whether closing a workspace should revoke automatically; per-workspace versus global mode.

### 10. Codex CLI warnings shown as `[lỗi]`

Codex `error` messages are mapped to `Mapped::Error` (`crates/agent/src/external/mod.rs:695-709` for top-level errors and `764-768` for `item.type == "error"`). `Mapped` has no warning variant (`external/mod.rs:933-947`), and `apply` renders every `Mapped::Error` as an assistant notice prefixed `[lỗi]` (`external/mod.rs:949-978`, prefix at `969-973`). `emit_external_notice` persists that text as an ordinary assistant message (`crates/agent/src/session/mod.rs:821-845`). Claude Code's `is_error` result uses the same path (`external/mod.rs:916-922`).

A fix belongs in the mapper (`parse_codex_line`) plus a distinct `Mapped::Notice`/`Warning` and styling; the UI renders these as Markdown (`apps/desktop/src/features/chat/ChatPanel.tsx:114-160`). Risks: Codex JSON schema drift, warnings that arrive on stderr rather than JSONL, and deciding which messages are actionable errors.

### 11. "Workspace ready" 3.5 s → ~5.1 s due to index rebuild

The wait is real but its exact attachment point should be re-measured.

- Startup recovery checks `needs_rebuild` and rebuilds from all logs in the background (`crates/runtime-host/src/state.rs:853-953`; `crates/store/src/index.rs:1223-1237,1261-1302`). Recovery is started on `initialize` (`crates/runtime-host/src/rpc/handlers/mod.rs:83-91`).
- `IndexHandle::access()` explicitly waits for the rebuild (`state.rs:260-276`). Its v3 callers include `session/list` (`crates/runtime-host/src/rpc/handlers/session.rs:121-129`), `session/delete` (`session.rs:298`) and `ensure_session` (`state.rs:747-753`).
- React startup awaits `host/status`, settings, `workspace/list` and `models/list` (`apps/desktop/src/state/runtime.ts:100-126`); none of those reads the index. However, `openWorkspace` awaits `hydrateWorkspace`, which calls `session/list` (`runtime.ts:46-55,128-135`), and startup fires the same hydration for open workspaces (`runtime.ts:119-121`).
- The UI already displays rebuild progress (`apps/desktop/src/state/hostStore.ts:19,48-57,68-73`), so a non-blocking path could render the workspace and fill sessions when the index becomes ready.

Risks/questions: if the 5.1 s is measured at first paint of `StartScreen` (`App.tsx:14-37`), the stated cause does not match this tree; if it is measured after opening a workspace, `session/list` is the blocking call. Also `workspace/open` separately waits for ChangeSet journal recovery (`state.rs:770-783`; handler at `workspace.rs:107-121`). A schema bump forces a full rebuild and makes the delay recur.

## 4. Patterns worth copying

1. Optional tool families: browser tools are registered/unregistered at runtime (`tools/mod.rs:272-281`), ideal for MCP, LSP and skills.
2. One write path: every edit is a ChangeSet with pre-images, a journal and review/revert (`crates/workspace/src/changeset/mod.rs:1-7`; `review.rs:415-462`).
3. Token-bound approvals: bind a one-time token to the exact action hash (`crates/agent/src/permission.rs:64-139`).
4. Job-contained external processes with scrubbed env and stdin payloads (`crates/agent/src/external/mod.rs:985-1039`).
5. Append-only log plus rebuildable index (`crates/store/src/eventlog.rs:1-6`; `index.rs:1261-1270`).
6. Protocol DTOs as the single schema source, then generated TS (`crates/protocol/src/v3/mod.rs:1-5`; `package.json:13`).
7. Settings fan-out to live sessions after persistence (`misc.rs:684-736`).

## 5. Pitfalls and risks (Windows especially)

- **Two tool layers exist.** `crates/runtime-host/src/tool.rs:18-40` is the legacy v1/v2 `RiskTier` tool runner; the v3 product path is `crates/agent/src/tools/mod.rs`. New features belong in the latter.
- **Enum changes are cross-cutting.** `SessionUpdate`, `PermissionCategory`, `ClientMethod`, `ErrorCode`, `HostSettings` all feed the schema, TS, exhaustive switches and the Tauri allowlist (`crates/protocol/src/v3/mod.rs:43-142`; `apps/desktop/src/generated/protocol.exhaustive.ts:1-3`; `apps/desktop/src-tauri/src/rpc_v3.rs:125-199`).
- **Never mutate history.** The event log and audit log are append-only (`crates/store/src/eventlog.rs:1-6`; `crates/store/src/audit.rs:1-7`); rewind/memory features must append, not delete.
- **Path protection.** The whole profile store is denied to tools (`crates/policy/src/action.rs:161-181`), so app-owned skill/memory stores are host-side concerns.
- **Sandbox boundaries.** Restricted runs only own the workspace plus sandbox scratch/cache (`crates/platform/src/sandbox.rs:467-509`); anything writing to the profile must run unsandboxed in the host or via a carefully scoped grant.
- **Arbitrary code.** MCP servers, hooks, LSP servers and external agents are all executable code; each needs Job containment, scrubbed environment, explicit consent and audit records.
- **Windows specifics.** `.cmd`/`.bat` shims need `cmd /d /s /c` quoting (`crates/agent/src/external/mod.rs:158-180`); DACL grant/revoke races are serialised per path (`crates/platform/src/sandbox.rs:95-102,518`); antivirus and file locks make SQLite rebuilds and file replacement slower.

## 6. Recommendation for WindAgent [opinion]

Build three shared primitives before the eleven features: a **host-owned long-lived process manager** (browser/MCP/LSP all fit the `HostState` + `Job` + JSON-RPC pattern), a **server-side mode gate** in the agent loop (because tool filtering and prompt text alone are bypassable), and a **persistent memory/log schema decision** (event-log events versus a separate profile SQLite). Then sequence the low-risk M2 leftovers first: the Codex warning mapping (#10) is a parser/UI fix, revoking grants (#9) is an RPC plus a Settings panel, and decoupling `session/list` from `IndexHandle::access()` (#11) removes a measurable startup wait. For #8, inject a browser-search capability into `SearchClient` rather than adding a gateway→browser dependency. For #1–#7, keep every new tool behind the existing `Tool` trait and permission broker, and push all new state through protocol DTOs so the generated TypeScript, the Tauri allowlist and the exhaustive UI switch stay in sync.

What I skipped: runtime timing verification of #11 (no builds allowed), and actual Claude Code hook semantics beyond the repo's `.claude/settings.json` [inferred]. Main risk: the biggest features (#1–#7) each touch protocol, persistence, permissions and UI simultaneously; treating them as tool-registry additions alone would under-scope them.
