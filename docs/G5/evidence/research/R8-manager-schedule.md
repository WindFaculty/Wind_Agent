# R8 · Agent manager, scheduled automations and background runs

Static source research for WindAgent (closed-source Windows desktop agent: Rust runtime-host,
Tauri 2 shell, Rust policy/approval layer). Owner decisions taken as given: schedules run while
minimized to tray (full quit stops them); agent manager is a view in the main window opened from
the activity bar; background model is per-task (default free/local, own budget); ACP agents
(OpenCode, Antigravity, Claude Code, Codex) can be delegated to.

Licences (read from each repo's `LICENSE`): goose Apache-2.0 (`goose/LICENSE:1-3`), cline
Apache-2.0 (`cline/LICENSE:1-3`), codex Apache-2.0 (`codex/LICENSE:1-3`), opencode MIT
(`opencode/LICENSE:1-3`), gemini-cli Apache-2.0 (`gemini-cli/LICENSE:2-4`). Relevant code
languages: goose/codex = Rust; cline/opencode/gemini-cli = TypeScript. WindAgent citations use
absolute paths under `D:/code_ca_nhan/Wind_Agent/`.

## 1) Summary table per project

| Project | Time-based schedules? | Representation / storage | Run = | Overlap policy | Unattended permission |
|---|---|---|---|---|---|
| goose (Rust) | Yes | Cron string on a recipe job; `schedule.json` + copied recipe files (`goose/crates/goose/src/scheduler/common.rs:94-105`, `:166-187`) | New `SessionType::Scheduled` session in process CWD (`goose/crates/goose/src/scheduler/full.rs:880-888`) | `run_now` rejects if running (`full.rs:641-646`); cron path shows no such check (`full.rs:185-205`) | Hard-coded `GooseMode::Auto` = auto-approve all tool calls (`goose/crates/oi-kit-provider-types/src/goose_mode.rs:22-35`; applied `full.rs:886,905`) |
| cline (TypeScript) | Yes | Cron pattern or one-off sentinel + `run_at`; SQLite `cron.db` spec/run tables (`cline/sdk/packages/core/src/cron/store/cron-schema.ts:11-71`) | New hub session via `startSession` with spec workspace/provider/model/mode (`cline/sdk/packages/core/src/cron/runner/cron-runner.ts:703-753`) | Queued rows + transactional lease claims; global capacity (default 10) and per-spec `maxParallel` (`sqlite-cron-store.ts:1649-1670`) | Default `yolo`; `*` autoApprove, `ask` tool disabled (`cron-runner.ts:84-108`; default `sqlite-cron-store.ts:414`) |
| codex (Rust, app-server) | **Not found** in app-server/core searched | No cron entity; plugin manifest exposes `ScheduledTaskSummary` (`codex/codex-rs/app-server-protocol/src/protocol/v2/plugin.rs:777-818`) | Thread + turn driven by client (`codex/codex-rs/app-server/README.md:352`) | Per-session child-thread cap `max_concurrent_threads_per_session` (`codex/codex-rs/config/src/config_toml.rs:814`) | Configurable `approval_policy` (incl. `Never`) + sandbox modes, constrainable by requirements (`codex/codex-rs/config/src/config_requirements.rs:1269`) |
| opencode (TypeScript) | Yes ("automations") | Triggers `at`/`every`/`cron`/`event` in JSON (`opencode/packages/schema/src/automation.ts:43-64`); SQLite table (`opencode/packages/core/src/automation/sql.ts:13-45`) | Prompt to existing session or new child session of creator (`opencode/packages/core/src/automation.ts:433-476`) | One leader per DB via SQLite lease (`automation.ts:127-129,842`); tick concurrency 4 (`automation.ts:150`); inflight counted per automation (`automation.ts:262-275`) | `ask` becomes `deny` unattended unless explicit unattended allow rules (`opencode/packages/core/src/permission.ts:267-277`) |
| gemini-cli (TypeScript) | **Not found** (its `Scheduler` schedules tool calls, `gemini-cli/packages/core/src/agents/agent-scheduler.ts:43-50`) | n/a | Interactive / non-interactive CLI session | n/a | `ApprovalMode` `default`/`auto_edit`/`yolo`/`plan` (`gemini-cli/packages/cli/src/config/config.ts:353-355`), yolo disableable by admin settings (`config.ts:817-834`) |

## 2) Answers

### Q1. Scheduler design in goose and cline (and the others)

**Goose.** A job is `ScheduledJob { id, source (recipe path), cron, last_run, currently_running,
paused, current_session_id, process_start_time, parameters, recipe_base_dir }`
(`goose/crates/goose/src/scheduler/common.rs:166-187`). Cron is a string; legacy 5-field forms are
converted to 6-field (seconds first) at registration (`full.rs:149-167`), and the CLI accepts
5/6-field and `@shorthand` forms (`goose/crates/goose-cli/src/commands/schedule.rs:11-51`).
Storage is one JSON file in the data dir (`common.rs:94-98`) plus verbatim recipe copies under
`scheduled_recipes/` (`common.rs:100-105`); persistence rewrites the whole list with `fs::write`
(`full.rs:75-86`). Execution builds the recipe (parameters substituted), resolves provider/model
from recipe settings (`full.rs:868-878`), creates a **new scheduled session in the process CWD —
not the recipe's directory** (`full.rs:880-888`; `recipe_base_dir` only resolves sub-recipes,
`full.rs:858-866`), and forces `GooseMode::Auto` twice (`full.rs:886,905`). Overlap: `run_now`
errors when `currently_running` (`full.rs:641-646`), pause/update also refuse while running
(`full.rs:714-718`, `:750-754`), but the cron callback itself only checks `paused`
(`full.rs:185-195`) before setting `currently_running = true` (`full.rs:197-205`) — [inferred] a
slow job can therefore be started twice by its own cron. Missed runs: on startup, jobs are
reloaded, stale running flags cleared (`full.rs:448-461`), and tasks re-registered
(`full.rs:463-499`); no catch-up comparison against `last_run` exists in that path — [inferred]
missed slots are silently skipped until the next future tick. History is via sessions:
`sessions()` filters `session.schedule_id == sched_id`, newest first (`full.rs:613-634`), exposed
over ACP as `_goose/unstable/schedules/sessions/list`
(`goose/crates/goose-acp-types/src/custom_requests/schedule.rs:106-114`). No OS notification for
run completion was found in `scheduler/full.rs` / `agents/schedule_tool.rs` (searched
`notify|toast`) — **not found**. Security tests
(`goose/crates/goose/tests/schedule_tool_security.rs`) pin: regular-file-only recipes (`:266-276`),
non-blocking FIFO rejection (`:278-312`), 1 MiB cap (`:340-355`), parse/schema errors that never
reflect recipe contents (`:210-264`), and that `session_content` strips user-only messages
(`:129-208`; implementation `goose/crates/goose/src/agents/schedule_tool.rs:502-524`). Underlying
reads use `O_NONBLOCK|O_NOFOLLOW` and `0600` on Unix (`common.rs:42-46`, `:71-82`).

**Cline.** Schedules are SQLite rows: `cron_specs` (trigger kind `one_off|schedule|event`, cron
expr, timezone, workspace, mode, provider/model, max_iterations, timeout, max_parallel)
(`cron-schema.ts:11-51`) and `cron_runs` (status `queued|running|done|failed|cancelled`, claim
token/lease, `session_id`, `report_path`) (`cron-schema.ts:52-71`). One-off schedules reuse the
cron column with a sentinel pattern plus `run_at` metadata
(`cline/apps/cline-hub/src/server/schedules.ts:52-67`). A runner polls the DB, atomically claims
due runs (`BEGIN IMMEDIATE`, global capacity default 10, per-spec `max_parallel`, lease reclaim
after expiry: `sqlite-cron-store.ts:1635-1728`), heartbeats the lease while running
(`cron-runner.ts:656-675`), starts a hub session in `spec.workspaceRoot`/`cwd` with per-spec
provider/model/mode (`cron-runner.ts:703-753`), and writes a Markdown report per run
(`~/.cline/cron/reports/<run-id>.md`, `cron-report-writer.ts:14-18`). Missed runs: exactly **one**
overdue catch-up run is materialized, then `next_run_at` advances from *now*, not from the missed
slot (`sqlite-cron-store.ts:1216-1255`; policy stated in `cron-materializer.ts:86-99`). One-offs
materialize exactly once per revision, enforced by a unique index (`cron-schema.ts:92-95`).
History/upcoming/active executions are first-class hub commands
(`cline/apps/cline-hub/src/server/schedules.ts:84-115`). No desktop OS notification for cron
completion was found in the runner/report code searched — **not found**.

**OpenCode** (closest model to copy): triggers are `at|every|cron|event`
(`opencode/packages/schema/src/automation.ts:43-64`, `:209-211`); one SQLite leader lease elects a
single scheduler per DB (`automation.ts:127-129`, `:842`); the loop re-reads the table at least
every 30 s so clock jumps are caught (`automation.ts:142-143`); missed slots are skipped, not
burst (`automation.ts:197-208`, `:419-430`); minimum intervals are enforced (prompt ≥1 min, code
≥15 s, cron at most once/minute: `automation.ts:1116-1127`).

**Codex**: no scheduler found in `app-server/` or `app-server-protocol/` (searched
`cron|schedule|automation`; only hits are the plugin manifest type above and an `automation_run`
input source at `codex/codex-rs/app-server/src/extensions.rs:75`). A host-side scheduler in
WindAgent would itself call `session/new` + prompt. **Gemini-cli**: no time trigger found; its
`Scheduler` schedules batches of tool calls (`agent-scheduler.ts:43-50`).

### Q2. Unattended-permission models; WindAgent's rule

Goose scheduled runs auto-approve everything (`GooseMode::Auto`, `goose_mode.rs:22-35`; hard-coded
at `full.rs:886`). Cline defaults schedules to `yolo`, sets `autoApproveTools: true`
(`cron-runner.ts:747`) and tool policy `* = autoApprove` with the `ask` tool disabled because
"headless runs cannot wait for a human" (`cron-runner.ts:84-108`). OpenCode is the opposite
default: when a policy decision is `ask` and unattended rules don't explicitly allow, it becomes
`deny` with "nobody is present to give it" (`permission.ts:267-277`); starting a subagent child
additionally re-checks permission under an explicit unattended-deny rule (`automation.ts:311-325`).
Codex separates the axes: `approval_policy` (e.g. `Never`) from sandbox mode
(`read-only`/`workspace-write`/`danger-full-access`), both constrainable by managed requirements
(`config_requirements.rs:1269`, `:1431`). Gemini's `yolo` can be disabled by admin policy and is
downgraded to `default` in untrusted folders (`config.ts:817-843`).

WindAgent already has the right shape: `Decision::{Allow, Ask, Deny}` with non-configurable hard
denies (protected paths, bad schemes, password typing) before user rules
(`D:/code_ca_nhan/Wind_Agent/crates/policy/src/decision.rs:38-49`, `:77-111`), and an explicit ask
list — secret/outside-workspace paths, delete, install/download/network commands, git
remote/history commands (`decision.rs:142-220`). ADR-G3-005 records the same list as the
"must ask" set (`D:/code_ca_nhan/Wind_Agent/docs/adr/ADR-G3-005-auto-permission-policy.html:252-255`).

**Recommended rule [opinion]:** in a background run, `Allow` proceeds; `Deny` stays denied;
`Ask` becomes *deny-and-report* (run ends with outcome `needs_approval`, surfaced in the manager
inbox), never auto-approve, never block waiting — `PermissionRequested` already carries
`expires: TurnEnd` (`notification.rs:21-23`), i.e. the current broker assumes a present human.
Concretely blocked unattended: everything in the ask list above, browser submit/download/credential
(`decision.rs:260-276`, `:327-411`), private-network fetch (`decision.rs:221-240`), non-readonly or
unremembered MCP/external tool calls (`decision.rs:277-298`), and first use of an external/ACP
agent in the run (`decision.rs:241-257` — the owner decision to delegate to ACP agents should be
recorded per-schedule at creation time, by a human, not inferred at run time).

### Q3. Parallel agents and isolation

Codex spawns child *threads* from a parent session with a configurable cap
`max_concurrent_threads_per_session` (`config_toml.rs:814`; tests set it to 2–4, e.g.
`codex/codex-rs/core/tests/suite/agent_execution.rs:202`). A `Feature::Worktrees` flag exists
(`codex/codex-rs/features/src/lib.rs:272`) but no per-spawn worktree creation was found in
`codex-rs/core/src` + `app-server/src` (searched `worktree add|create_worktree`) — **not found**;
[inferred] children share the parent CWD. Cline cron runs execute directly in
`spec.workspaceRoot` — no `worktree` string exists under `cline/sdk/packages/core/src/cron`
(searched); its CLI separately offers `--worktree` creating a detached worktree under
`~/.cline/worktrees/<taskId>/<repoName>` for interactive/one-shot runs
(`cline/apps/cli/src/utils/worktree.ts:101-128`). Goose scheduled sessions are independent
sessions but in the shared process CWD (`full.rs:880-888`); no worktree-per-job code was found in
`goose/crates/goose/src` (only import-boundary tests mention worktrees). Gemini has a real
implementation gated by `experimental.worktrees` (`gemini-cli/packages/cli/src/config/settings.ts:814-815`,
`--worktree` flag at `config.ts:279`, service at `gemini-cli/packages/core/src/services/worktreeService.ts:50,121`).
OpenCode automation runs are child sessions inheriting the creator's location *and* permissions,
verified at creation, with a deterministic run-derived session id so retries adopt rather than leak
(`automation.ts:442-475`).

WindAgent already has most of the machinery: real child `SessionActor`s whose updates stream like
normal sessions (`D:/code_ca_nhan/Wind_Agent/crates/runtime-host/src/subagents.rs:1-6`), depth cap
for internal agents (`subagents.rs:78-80`) and tool removal at depth (`subagents.rs:136-138`),
optional worktree isolation requiring a **clean** git tree (`subagents.rs:772-782`), detached
`git worktree add … HEAD` under `<profile>/worktrees/<uuid>` (`subagents.rs:785-799`), logs kept in
the main workspace store (`subagents.rs:103-107`), merge-back as one reviewable ChangeSet even
when the child failed (`subagents.rs:197-221`), cleanup via `git worktree remove --force`
(`subagents.rs:827-850`), shared-workspace size limits that force worktree use
(`subagents.rs:33-35`, `:689-699`), serialized merges (`state.rs:367-368`), and ACP delegation via
`AgentTarget::External` + `acp_agents` settings
(`subagents.rs:69-77`; `D:/code_ca_nhan/Wind_Agent/crates/protocol/src/v3/settings.rs:329-330`).

**Gaps:** (a) no global concurrency cap for `spawn_agent` — only "up to three consecutive calls in
one step" (`D:/code_ca_nhan/Wind_Agent/crates/agent/src/loop_.rs:814-819`); (b) worktree lifecycle
is strictly inside one `spawn_inner` call (created `:93-94`, always cleaned `:208`) — [inferred] a
host crash mid-run orphans the worktree with no registry to resume/review it; (c) clean-tree
requirement (`:778-782`) makes worktree isolation unusable on a dirty workspace, exactly the
common case for a scheduled coding task; (d) merge conflicts surface only as a text suffix +
failed status (`:216-219`) — no conflict state in the review UI; (e) no queue/backoff when the
cap is hit.

### Q4. Tauri 2 tray/background: what exists, what's missing

Today: Tauri is pinned `=2.13.0` with default features off (`wry`, `compression`,
`common-controls-v6`) (`D:/code_ca_nhan/Wind_Agent/apps/desktop/src-tauri/Cargo.toml:14`); the only
plugin registered is `tauri_plugin_dialog` (`Cargo.toml:15`, `src/main.rs:141`). Startup spawns
the `windagent-runtime-host.exe` sidecar via `RuntimeProbe` and `RpcV3Host`
(`src/main.rs:151-205`); on `RunEvent::Exit` it stops both hosts with a 3 s budget
(`src/main.rs:221-229`). Tray, `prevent_close`, `on_window_event`, single-instance, autostart:
**not found** — searched all of `apps/desktop/src-tauri/` for
`tray|prevent_close|on_window_event|single_instance|autostart` (no hits); no such plugin exists in
`Cargo.toml`. The window config is a single `main` window with NSIS `currentUser` install
(`tauri.conf.json:10-20`, `:29-33`).

Needed for the owner decision (close-to-tray, schedules keep running, full quit stops them):
(1) a tray icon+menu whose Quit is the *only* path that reaches `RunEvent::Exit` host shutdown;
(2) intercept window close → hide instead of destroy, with an explicit "quit" flag so tray-Quit
isn't intercepted; (3) single-instance enforcement so a second launch focuses the existing
window/host instead of spawning a second runtime-host (Cline's hub daemon shows the failure mode
this prevents: stale PID records can point at recycled PIDs, `cline/sdk/packages/core/src/hub/daemon/index.ts:178-200`);
(4) optional start-with-Windows (per-user install already targets `currentUser`,
`tauri.conf.json:32` — [inferred] a per-user Run-key registration fits, but no code exists today);
(5) a wake/missed-run policy, which belongs in the scheduler (Q1), not the shell: on wake,
materialize at most one overdue run per schedule. Plugin/crate names for (1)–(4) are deliberately
not asserted here: none are used in this repo today.

### Q5. Manager-UI data: what the runtime host exposes, what's missing

Have: `session/list` (per-workspace; `session_id`, title, `updated_ms`, `last_turn_state` —
`D:/code_ca_nhan/Wind_Agent/crates/protocol/src/v3/session.rs:139-179`), implemented by indexing
loaded actors then reading the index (`…/runtime-host/src/rpc/handlers/session.rs:118-189`).
`TurnState` covers queued/running/cancelled/completed/failed/interrupted
(`…/protocol/src/v3/common.rs:271-281`) — but **waiting-for-approval is not a turn state**; it
exists only as the live `PermissionRequested` session update
(`…/protocol/src/v3/notification.rs:159-173`), relying on `permission/respond`
(`…/protocol/src/v3/permission.rs:8`). Live progress streams as `session/update` with turn,
tool-call, `ModelCallFinished`+`TokenUsage`, routing and subagent events (`notification.rs:96-290`),
forwarded to the WebView via the `subscribe_updates` channel (`src-tauri/src/main.rs:96-103`,
`189-193`). In-memory live actors sit in `state.sessions`
(`…/runtime-host/src/state.rs:364`, `:756-773`). Cost visibility: `budgets/status`
(`…/protocol/src/v3/budgets.rs:8,34-49`) and `usage/summary` grouped by Day/Provider/Model only
(`…/protocol/src/v3/usage.rs:16-27`).

Missing for a manager view: (a) **cross-workspace aggregation** — `session/list` requires
`workspace_id` (`session.rs:140`), so the manager must fan out per workspace [inferred];
(b) `last_turn_state` comes from the index, not the live actor (`handlers/session.rs:166-176`),
so "running now" can lag; (c) **no pending-approval inbox RPC** — pending approvals live only in
an internal map (`…/runtime-host/src/tool.rs:42-49`); (d) no per-session/per-run cost field in
`SessionSummary`; (e) no schedule/run entities or RPCs at all in protocol v3 (searched method
constants in `crates/protocol/src/v3/`). The M2 shell design already reserves the surface:
activity bar → side view sessions list (`D:/code_ca_nhan/Wind_Agent/docs/G4/desktop-ui-m2.html:291`;
`…/docs/adr/ADR-G4-007-desktop-shell-m2.html:265`).

### Q6. Budgets and model choice for background runs

Have: `Budget { id, scope, provider_id?, period, limit_usd }`
(`…/protocol/src/v3/settings.rs:39-51`) with scopes **only** `Total|Provider` and periods
`Day|Month` (`…/protocol/src/v3/budgets.rs:12-22`). The gateway reserves per budget before a call
and settles after (`…/gateway/src/scheduler.rs:1543-1561`), applicability is Total-always /
Provider-matching (`…/gateway/src/budget.rs:572-573`), amounts are micro-USD
(`budget.rs:28-29`). The persistent ledger drops dangling reservations on reopen
(`…/store/src/budget.rs:4-5`, `:42`) and lives at `usage/budgets.sqlite` outside the rebuildable
index (`…/store/src/paths.rs:50-52`); the host bridges it to the gateway trait
(`…/runtime-host/src/budget.rs:20-53`, opened at `state.rs:442`, budgets injected `:450`).
Exhausted budgets *downgrade* to a free chain model instead of failing
(`…/gateway/tests/routing.rs:362-389`), `free_first` routing exists (`settings.rs:63-67`,
`scheduler.rs:280-305`), and provider `RateLimited{retry_after}` is handled (`scheduler.rs:2195-2216`).
Per-task model choice already exists: `session/new` takes `model_ref`
(`…/protocol/src/v3/session.rs:114-116`), `session/set_model` (`session.rs:270-277`), and
`spawn_agent` validates an optional child `model_ref` against the catalog (`subagents.rs:81-88`).

Missing: (a) no `Session|Task|Background` budget scope — a "background" Total budget would also
charge interactive calls because applicability is scope-based (`budget.rs:572-573`); a separate
`budget_id` is only meaningful if the scheduler *tags* runs, which no code does today;
(b) free/local models price at zero (`Price::ZERO`, `…/gateway/src/budget.rs:44-47`), so a USD
budget never binds them — [inferred] background runs on free models need a token/call/turn cap,
which does not exist (Cline's per-spec `maxIterations` is the analogue, `schedules.ts:140`);
(c) no per-run hard spend cap that aborts a run mid-flight.

### Q7. Run history and review

Cline writes a per-run Markdown report (summary/final text, usage, tool calls with errors and
durations, error context — data type `cron-report-writer.ts:23-43`, sections at `:238-273`) and
keeps `cron_runs` history in SQLite.
Goose lists a job's sessions and can dump `session_content` with user-only content stripped
(`schedule_tool.rs:418-525`). Codex clients review via `thread/read?includeTurns=true` and
`thread/turns/list` (`codex/codex-rs/app-server/README.md:67`, `:531`). OpenCode stores
`last_outcome`/`last_output`/`run_count` on the automation row (`automation/sql.ts:30-36`).

WindAgent mapping is strong already: `session/load` pages the full item history
(`handlers/session.rs:192-210`); `changeset/list|get|review`
(`…/protocol/src/v3/changeset.rs:8-10`) reviews what a run changed; the checkpoint store
(isolated per-workspace git snapshots, `…/runtime-host/src/checkpoints.rs:126-127`) offers
`capture|list|diff|restore_files` (`checkpoints.rs:240,335,372-398`; RPCs at
`…/protocol/src/v3/checkpoint.rs:8-10`) — this is the M3a F9 rewind mechanism. A background run
review is therefore: final agent message (summary) + changeset diff (review/merge-back) +
checkpoint diff vs a pre-run checkpoint (rewind). Gap: nothing captures a pre-run checkpoint or a
run summary automatically today, because no run entity exists to attach either to (searched
runtime-host for schedule/run triggers — **not found**).

## 3) Patterns worth copying

1. **Cline's queued-run + lease-claim core**: materialize-due → queued row → atomic claim with
   lease/heartbeat → execute → report (`sqlite-cron-store.ts:1635-1728`, `cron-runner.ts:261-279`).
   Survives crashes, prevents double-start, bounds concurrency globally and per-spec.
2. **OpenCode's settle guard**: write run outcome only if `run_count` is unchanged, so a leader
   handoff mid-run can't double-count (`automation.ts:377-395`); plus deterministic child session
   ids so retries adopt instead of leak (`automation.ts:449-457`).
3. **OpenCode's unattended permission semantics**: `ask`→`deny` by default, explicit allow rules
   only (`permission.ts:267-277`) — maps 1:1 onto WindAgent's `Decision`.
4. **Goose's recipe-input validation**: canonicalize, regular-file-only, size cap, and errors that
   never reflect file contents (`schedule_tool_security.rs:210-355`) — copy for any
   user-authored scheduled prompt/template file.
5. **One overdue catch-up, then advance** (Cline `cron-materializer.ts:86-99`; OpenCode slot-skip
   `automation.ts:197-208`) — slept/closed laptops never burst-fire.

## 4) Pitfalls / risks (especially Windows)

- **Non-atomic JSON persistence** (Goose `fs::write` of the whole list, `full.rs:84-85`): a crash
  or power loss mid-write corrupts all schedules. Prefer SQLite/WAL (Cline `cron-schema.ts:120-124`
  sets WAL + busy_timeout) or write-temp-then-rename.
- **Sleep/lock-screen**: lease heartbeats stall; Cline explicitly handles a promise resuming after
  sleep before its timeout callback (`cron-runner.ts:378` [inferred line]); on wake, expired
  leases can be reclaimed while the original run is still alive → double-run in the same workspace.
  Mitigate with run-count settle (pattern 2) and per-workspace execution lock.
- **PID recycling** in single-instance/daemon records (Cline warns at length,
  `daemon/index.ts:178-256`): never kill by recorded PID alone on Windows.
- **Worktree path length & cleanup**: WindAgent worktrees live under the profile dir
  (`subagents.rs:785-787`); deeply nested checkouts risk `MAX_PATH` issues, and a killed host
  leaves `<profile>/worktrees/<uuid>` orphans (`subagents.rs:208` assumes cleanup runs).
- **Tray ≠ immortal**: logoff/shutdown/Windows Update will still kill the host; queued (not
  running) runs must survive as rows, and running ones must be marked interrupted on next start —
  WindAgent already clears stale state in spirit via the budget ledger's reservation drop
  (`store/src/budget.rs:42`) and `TurnState::Interrupted` (`common.rs:279`).
- **Dirty-tree reality**: requiring a clean tree for worktrees (`subagents.rs:778-782`) will make
  most scheduled coding runs fail on first use unless the fallback (shared workspace + changeset
  review per turn) is designed, not accidental.
- Prompt-injection exposure grows unattended: ADR-G3-005 already flags auto-approve + web risks
  (`ADR-G3-005…html:263`); every `Ask`→allow shortcut in a background run widens it.

## 5) Recommendation for WindAgent — [opinion]

Build the scheduler in **runtime-host** (not Tauri): two SQLite tables (`schedules`, `runs`)
beside the existing budget ledger, Cline-style claim/lease execution, and a tick that re-reads due
rows every ≤30 s (OpenCode). One overdue catch-up per schedule; `maxParallel=1` per schedule plus
a small global cap (default 2–3) — reuse `state.sessions` (`state.rs:364`) as the live registry.
Each run = a new session (`session/new` with the schedule's `model_ref`, default from a
"background = free/local first" preset) in the schedule's workspace, with a mandatory pre-run
checkpoint and write tasks defaulting to worktree isolation reusing `create_worktree`/
`merge_worktree`-as-ChangeSet (`subagents.rs:760-875`), extended with a persisted worktree
registry so crashes don't orphan them. Budgets: add a `Background` scope (or run-tagged
`budget_id`) to `BudgetScope` (`budgets.rs:12-15`) **plus** a per-run token/turn cap for
zero-price models. Permissions: `Ask` → run outcome `needs_approval` + approval-inbox entry
(new `approvals/list` RPC over the existing broker map, `tool.rs:42-49`); never auto-approve.
Shell: close→hide-to-tray with tray Quit as the sole exit path, single-instance, opt-in
start-with-Windows — all net-new in `src-tauri` (Q4). Manager view: activity-bar destination
per ADR-G4-007 (`…html:265`) backed by the new runs/approvals RPCs plus fan-out `session/list`,
showing last-turn state promoted to a live status field.
