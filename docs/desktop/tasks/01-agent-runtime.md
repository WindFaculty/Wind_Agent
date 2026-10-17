# TASK — desktop/01-agent-runtime

Task ID: `desktop/01-agent-runtime`
Branch: `desktop/01-agent-runtime`
Base SHA: `460431984dd7b58e31d9ad1197b58bb0e451be8e`

## Goal

Expose the EXISTING agent runtime to the desktop over the control plane and wire
the V1 `agent_*` commands end to end. Do NOT rewrite the agent loop, scheduler,
tool pipeline, or durable runtime — they already exist. Work is: control-plane
read/write methods backed by durable data, thin Tauri wrappers over `AppCore`,
mock removal for wired commands, tests.

## Owned files

- `apps/desktop-app/src/commands/agent.rs`
- `apps/desktop-app/src/core/agent.rs` (new, plus tiny `core/mod.rs` registration)
- `apps/desktop-app/src/features/agent/**` (mocks, test-only, tests)
- `core/protocol/wind-protocol/src/control.rs` (new ControlMethod variants — additive)
- `runtime/wind-runtime/src/control/**` (new handler methods + DTOs — additive)
- `runtime/wind-runtime/src/facade/**` (additive helpers if required)

## Allowed shared files

- `Cargo.toml` / crate manifests only if a new dependency is unavoidable (should not be).
- `apps/desktop-app/src/main.rs` only if `generate_handler!` registration needs the
  new module (module is already registered as stubs per Foundation — verify).
- Generated capability catalog only if `CAPABILITY.toml` changes (should not).

## Forbidden files

- `apps/desktop-app/src/bindings.ts`, `src/commands.ts` (frozen contract)
- `apps/desktop-app/src/shared/**` (Foundation)
- `apps/desktop-app/src/app/**`, `src/layouts/**` (Foundation)
- `apps/desktop-app/src/main.rs` registry shape (must not add/remove commands)
- Any other feature's `src/features/**`
- Agent loop / scheduler / delegation runtime semantics (reuse only)

## Contracts

- V1 IPC: every command takes exactly one argument named `query` (Tauri camelCase)
  or none. Rust declares `query: Option<Q>` with `#[serde(rename_all = "camelCase")]`.
- `apps/desktop-app/tests/ui_contract.rs` reconciles `main.rs` ↔ `commands.ts` ↔
  `bindings.ts`; must stay green (arity per command unchanged).
- `apps/desktop-app/src/bindings.ts` CommandMap/CommandArgs and
  `src/shared/types/agent.ts` DTO shapes are frozen; Rust must match them exactly.

## Implementation

1. Control-plane read methods + DTOs backed by durable tables:
   `agent_sessions_list`, `agent_session_get`, `agent_messages_list`,
   `agent_subagents_list`, `agent_subagent_get`, `agent_tools_list`,
   `agent_logs_list`, `agent_usage_get`, `agent_events_poll`, `agent_todos_list`.
   Reuse `usage_get` / `task_list` / `task_subscribe` where they already answer.
2. Write methods: `agent_session_create`, `agent_message_send`,
   `agent_turn_cancel`, `agent_session_delete` backed by existing session/turn
   machinery (`AgentFacade::chat`, cancellation paths).
3. Honesty rule: where the backend cannot produce data, return the contract shape
   with explicit unavailability semantics (error/absence that UI renders as
   unknown/unavailable), never a fake empty when data merely is not published.
4. Tauri: implement the 14 `agent_*` commands as thin wrappers over new `AppCore`
   methods; arity per command exactly as current stubs.
5. Frontend: remove mock handlers for wired commands from
   `features/agent/mocks/index.ts`; move fixtures the vitest suite needs into
   `features/agent/mocks/test-only.ts` imported ONLY by tests; `app/bootstrap/mocks.ts`
   must not register them; update `features/agent/agent.test.tsx`.
6. Tests: targeted Rust tests (DTO round-trip against durable store where cheap);
   keep whole vitest suite green.

## Tests

- `cargo check -p wind-desktop-app -p wind-runtime -p wind-host --locked`
- `cargo test -p wind-runtime --locked -- --test-threads=1` (narrow to control/delegation targets)
- `cargo test -p wind-desktop-app --locked -- --test-threads=1` (ui_contract green)
- `cargo test -p wind-architecture-tests --locked --no-fail-fast -- --test-threads=1`
- `npx vitest run`, `npm run typecheck` in `apps/desktop-app`
- `python scripts/generate-capability-catalog.py --check` if manifests touched

## Acceptance

- All 14 `agent_*` commands return real data from the durable store (or explicit
  typed unavailability), with `ui_contract` and architecture tests green.
- No mock handler for a wired command remains on the production path.
- Every claim traceable to `file:line` evidence actually opened.

## Known limitations

Final state of `desktop/01-agent-runtime` after the resumed session. Every
reference below was read in this worktree; line numbers are from the final files.

### Command status (14/14 wired, no mock on the production path)

| Command | Status | Control method | Evidence |
|---|---|---|---|
| `agent_sessions_list` | REAL | `AgentSessionsList` | runtime `control/agent.rs:57`; dispatch `control/handler.rs:261`; client `control/client.rs:425`; core `core/agent.rs:87`; Tauri `commands/agent.rs:95` |
| `agent_session_create` | REAL | `AgentSessionCreate` | `control/agent.rs:89`; `handler.rs:262`; `client.rs:435`; `core/agent.rs:174`; `commands/agent.rs:103` |
| `agent_session_get` | REAL | `AgentSessionGet` | `control/agent.rs:77`; `handler.rs:263`; `client.rs:460`; `core/agent.rs:99`; `commands/agent.rs:116` |
| `agent_session_delete` | REAL (archive) | `AgentSessionDelete` | `control/agent.rs:123`; `handler.rs:264`; `client.rs:473`; `core/agent.rs:230`; `commands/agent.rs:128` |
| `agent_messages_list` | REAL | `AgentMessagesList` | `control/agent.rs:151`; `handler.rs:265`; `client.rs:486`; `core/agent.rs:107`; `commands/agent.rs:140` |
| `agent_message_send` | REAL | `AgentMessageSend` | `control/agent.rs:195`; `handler.rs:266`; `client.rs:504`; `core/agent.rs:204`; `commands/agent.rs:152` |
| `agent_turn_cancel` | REAL | `AgentTurnCancel` | `control/agent.rs:257`; `handler.rs:267`; `client.rs:520`; `core/agent.rs:214`; `commands/agent.rs:164` |
| `agent_subagents_list` | REAL | `AgentSubagentsList` | `control/agent.rs:306`; `handler.rs:268`; `client.rs:542`; `core/agent.rs:117`; `commands/agent.rs:176` |
| `agent_subagent_get` | REAL (logs/todos empty, see 3) | `AgentSubagentGet` | `control/agent.rs:320`; `handler.rs:269`; `client.rs:554`; `core/agent.rs:125`; `commands/agent.rs:188` |
| `agent_todos_list` | PARTIAL (typed refusal) | `AgentTodosList` | `control/agent.rs:380` returns `CapabilityUnsupported`; `client.rs:571`; `core/agent.rs:141`; `commands/agent.rs:200` |
| `agent_tools_list` | REAL | `AgentToolsList` | `control/agent.rs:393`; `handler.rs:271`; `client.rs:578`; `core/agent.rs:134`; `commands/agent.rs:209` |
| `agent_logs_list` | REAL | `AgentLogsList` | `control/agent.rs:405`; `handler.rs:272`; `client.rs:590`; `core/agent.rs:146`; `commands/agent.rs:221` |
| `agent_usage_get` | REAL | `AgentUsageGet` | `control/agent.rs:426`; `handler.rs:273`; `client.rs:607`; `core/agent.rs:156`; `commands/agent.rs:233` |
| `agent_events_poll` | PARTIAL (no token deltas, see 2) | `AgentEventsPoll` | `control/agent.rs:517`; `handler.rs:274`; `client.rs:619`; `core/agent.rs:161`; `commands/agent.rs:245` |

### Limitations

1. **`agent_todos_list` is an explicit PARTIAL.** Todos are not a durable
   concept in this runtime, so the host answers `CapabilityUnsupported`
   (`runtime/wind-runtime/src/control/agent.rs:380-390`) instead of `[]`. The
   desktop core propagates the typed error unchanged
   (`apps/desktop-app/src/core/agent.rs:141`) and the UI renders UNAVAILABLE.
2. **No token-delta streaming.** Deltas are transient by design (ADR-008);
   `agent_events_poll` maps `turn.created` to `agent.turn.started` and every
   other durable kind to `agent.log.appended`
   (`runtime/wind-runtime/src/control/agent.rs:513-556`). Per-message `tokens`
   is always `null` (`control/agent/render.rs:150`) because only per-request
   aggregates survive in `model_usage`. The UI cannot grow a streaming message
   token by token over the control plane.
3. **`SubAgentDetail.logs` and `.todos` are empty lists**
   (`control/agent.rs:368,370`): durable events and todos are not keyed by task
   id, and attributing session-wide events to one sub-agent would be a lie.
   `messages` and `tools` are real (filtered by the task's turn and task id).
4. **`agent_session_delete` is an archive (soft delete).** The durable tables
   have no DELETE path; `{ deleted: true }` means the session was archived and
   left `agent_sessions_list` (`control/agent.rs:123-149`). The durable row
   survives and is visible with `include_archived`.
5. **Session `title`/`model` at creation are app-side display metadata.** The
   runtime has no durable column for them; `AppCore` persists them in
   `agent.json` and overlays them on reads
   (`apps/desktop-app/src/core/agent.rs:39,174-202`). A session created outside
   the desktop renders an id-derived title (`render.rs:session_title`).
6. **`agent_message_send` is text-only.** A non-empty `attachments` payload is
   refused with `CapabilityUnsupported` at the control plane
   (`control/agent.rs:204-211`); the desktop command does not forward an
   attachment list and the Composer sends only `sessionId` + `text`
   (`apps/desktop-app/src/features/agent/components/Composer.tsx:19`), so no
   attachment is silently dropped.
7. **`PageInfo.total` is the returned page size**, not the session's total
   message count (`control/agent.rs:181`), matching the mock contract the UI
   was written against; paging relies on `hasMore` + `oldestCursor`.
8. **Pre-existing failures, not regressions.** The full
   `cargo test -p wind-runtime --locked --no-fail-fast -- --test-threads=1`
   result is **221 passed / 7 failed**; all 7 are
   `tests/delegation_join_production.rs` cases whose identical failure
   signatures (missing `target/debug/deps/wind-blender-plugin.exe`, join never
   settles) are already recorded in `audit/2026-10-03/failures.json` from
   before this branch. They exercise the delegation runtime directly, which
   this branch does not touch; building the plugin into `deps/` does not change
   them.
9. **Shared target dir caveat.** With several worktrees sharing
   `D:\code_ca_nhan\WindAgent\target`, a concurrent build of another checkout
   can clobber `wind-protocol`/`wind-adapters` artifacts with stale ones. The
   green runs above were produced by touching the edited crates' sources and
   running build+test in one cargo invocation; a rerun in a quiet tree is the
   reliable check.
