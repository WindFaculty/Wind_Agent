# R7 · ACP client: using external coding agents over the Agent Client Protocol

Scope: static reading of `goose/`, `cline/`, `gemini-cli/`, `opencode/`, `codex/` in the working
directory, plus WindAgent at `D:/code_ca_nhan/Wind_Agent/` (cited by absolute path). Owner decisions
taken as given: add OpenCode (`opencode acp`) and Antigravity (`agy acp`) besides existing Claude
Code/Codex; agents selectable from the ACP Registry; agent manager is a view in the main window.

Licenses: goose is Apache-2.0 (`goose/LICENSE:2-3`), cline Apache-2.0 (`cline/LICENSE:2-3`),
gemini-cli Apache-2.0 (`gemini-cli/LICENSE:2-3`), codex Apache-2.0 (`codex/LICENSE:2-3`), opencode
MIT (`opencode/LICENSE:1`). Relevant ACP code is Rust in goose, TypeScript in cline/gemini-cli/
opencode.

## 1) Summary table of findings per project

| Project | ACP role found | SDK / version | Client that spawns external agents? |
|---|---|---|---|
| WindAgent | Client (generic ACP) + direct-CLI adapters for Codex/Claude | Hand-written JSON-RPC over stdio, no ACP SDK found in `external/` | Yes: `D:/code_ca_nhan/Wind_Agent/crates/agent/src/external/acp.rs:1-4` |
| goose | Both server and client | Rust `agent-client-protocol 2.2.0`, schema `=1.9.1` (`goose/Cargo.toml:22-24`); TS peer `@agentclientprotocol/sdk ^2.6.0`, dev `2.9.1` (`goose/ui/goose-acp-client/package.json:43-46`) | Yes, Rust `AcpProvider` (`goose/crates/goose/src/acp/provider.rs:1479-1510`) |
| cline | Server only (`cline --acp`) | TS `@agentclientprotocol/sdk ^0.16.1` (`cline/apps/cli/package.json:71`) | Not found — clients launch it (`cline/docs/usage/acp.mdx:16-25`) |
| gemini-cli | Server only (`gemini --acp`) | TS `@agentclientprotocol/sdk 0.16.1` (`gemini-cli/packages/cli/package.json:33`) | Not found in its `packages/cli/src/acp/` (agent-side dispatcher) |
| opencode | Server only (`opencode acp`) | TS `@agentclientprotocol/sdk 1.6.0` (`opencode/packages/cli/package.json:29`) | Not found as a product feature; only test fixtures spawn it (`opencode/packages/cli/test/acp/subprocess.ts:1-40`) |
| codex | No ACP found; separate app-server protocol | Not applicable | Not found — `codex/codex-rs/app-server/README.md` describes its own JSON-RPC app-server |

## 2) Answers to each numbered question

### Q1. What WindAgent already implements; gaps vs the ACP implementations observed

WindAgent has three adapters behind one trait
(`D:/code_ca_nhan/Wind_Agent/crates/agent/src/external/mod.rs:304-312`): `codex`, `claude_code`, and
any name starting `acp:` (`mod.rs:394-405`). Config for ACP is only `name/command/args`
(`D:/code_ca_nhan/Wind_Agent/crates/protocol/src/v3/settings.rs:31-35`) — no env, install method, or
mode fields.

**ACP path** (`acp.rs`): spawn in a Windows Job Object (`kill_on_close`, 64 processes, 4 GiB,
UI restrictions, `acp.rs:458-465`) with a scrubbed environment (`mod.rs:1275-1282`).
Handshake is `initialize` with `protocolVersion: 1`, `fs.readTextFile/writeTextFile: true`,
`terminal: false`, then a strict equality check on the returned version (`acp.rs:543-568`;
constant at `mod.rs:31`). Then `session/new` with only `cwd` and `mcpServers: []`
(`acp.rs:569-578`), then one `session/prompt` carrying a single text block (`acp.rs:588-600`);
the returned `stopReason` is read and discarded (`acp.rs:601-613`).

Handled incoming methods: `session/update` (only `agent_message_chunk`,
`agent_thought_chunk`, `tool_call`, `tool_call_update`, `acp.rs:206-274`), `session/request_permission`
(`acp.rs:145-175`), `fs/read_text_file` (`acp.rs:176-186,322-352`), `fs/write_text_file`
(`acp.rs:187-195,354-399`). Everything else with an id gets JSON-RPC error `-32000`
(`acp.rs:196-200`). Content extraction only understands text blocks (`acp.rs:427-450`); images,
diffs, terminal blocks and non-text prompt content are dropped **[inferred from `content_text`] when reading the code**] compared with the content model in Q2.

Permissions: `session/request_permission` is forwarded to `ask_user("spawn_agent", …, PermissionCategory::ExternalAgent)`
with only location paths as details, then mapped to the agent's `allow_once|allow_always` /
`reject_*` option, else `cancelled` (`acp.rs:276-320,153-171`). `fs/*` goes through the policy
layer properly: `file_action(...)` + `approve_action(...)` before reading, and writes commit a
ChangeSet sourced `ExternalAgent` (`acp.rs:327-397,401-424`).

Cancellation: while awaiting any response, token cancellation sends `session/cancel` and then
terminates the whole Job (`acp.rs:81-90,121-132`); on exit the Job is terminated with code 0
(`acp.rs:510-516`). Stderr is captured on a thread into an 8 KiB tail (`acp.rs:484-498`;
`mod.rs:32`). There is no `authenticate`, `session/load`, `session/set_mode`,
`session/set_config_option`, no elicitation, no MCP servers offered, no usage/mode/plan handling,
and `AcpAgent.detect()` always returns `None` (`mod.rs:365-367`), so ACP agents have no version
probe — unlike Codex/Claude, whose `--help` flags and majors are verified (`mod.rs:486-529`).

**Non-ACP paths are the mature ones.** Codex runs `exec --json --sandbox workspace-write -C <cwd>
--skip-git-repo-check -` with stdin task and optional loopback `-c` provider overrides
(`mod.rs:649-693`); Claude runs `-p --output-format stream-json --permission-mode acceptEdits`
(`mod.rs:922-940`). Both stream line-delimited JSON into child-session items with warning/error
stderr classification (`mod.rs:759-786,1068-1102,1109-1272`). G4 docs state the loopback gateway
serves Codex (Responses) and Claude Code (Messages) with per-run tokens
(`D:/code_ca_nhan/Wind_Agent/docs/G4/model-gateway-m2.html:341-345`), and explicitly record the
known limit that an external agent's own tools do not pass WindAgent's ask-list
(`D:/code_ca_nhan/Wind_Agent/docs/G4/sandbox-m2.html:322`).

### Q2. ACP as implemented in goose/cline/gemini-cli/opencode

**Message flow.** OpenCode's agent registers the fullest surface found: `initialize`,
`authenticate`, `session/new|load|list|delete|resume|close|fork`, `session/set_config_option`,
`session/set_mode`, `session/prompt`, notification `session/cancel`, plus a non-standard
`_session/steering` interim extension (`opencode/packages/cli/src/acp/agent.ts:69-130`).
Gemini implements `initialize/authenticate/newSession/loadSession/cancel/prompt/setSessionMode/
unstable_setSessionModel` (`gemini-cli/packages/cli/src/acp/acpRpcDispatcher.ts:40-237`), with
capabilities `loadSession: true`, prompt `image/audio/embeddedContext`, MCP `http+sse`
(`acpRpcDispatcher.ts:92-104`). Cline implements initialize with `loadSession: true` and prompt
`image: true, audio: false, embeddedContext: false` (`cline/apps/cli/src/acp/acpAgent.ts:128-149`),
modes `plan|act` (`acpAgent.ts:165-183`), and `setSessionMode`/`unstable_setSessionModel`
(`acpAgent.ts:421-438`). Goose-as-server advertises `load_session(true)` and prompt capabilities
(`goose/crates/goose/src/acp/server.rs:1811-1818`) and handles `session/cancel` by cancelling a
per-run token (`server.rs:2404-2417`).

**Capabilities negotiation.** Client capabilities are whatever the client declares: WindAgent
declares fs read/write and no terminal (`acp.rs:548-551`); goose-as-client declares an empty
`ClientCapabilities::new()` (`goose/crates/goose/src/acp/provider.rs:1535`) — so external agents
get none of goose's fs/terminal proxy. OpenCode parses optional client caps for elicitation form,
session compaction, and a `_meta` child-session-updates flag into its turn engine
(`opencode/packages/cli/src/acp/capabilities.ts:7-15`). Gemini stores client capabilities at
initialize (`acpRpcDispatcher.ts:43-45`).

**Content and tool calls.** ContentBlock is Text/Image/Audio/ResourceLink/EmbeddedResource
(`goose/ui/goose-acp-client/src/generated/types.gen.ts:413-429`). Tool-call content adds a
`{type:"diff", path, oldText, newText}` variant (OpenCode builds it at
`opencode/packages/cli/src/acp/permission.ts:166`; goose converts `ToolCallContent::Diff` to text
(`provider.rs:2076-2085`) and drops `ToolCallContent::Terminal(_)` (`provider.rs:2086`).
Status model in use: `pending` (Cline builds permission tool calls as pending,
`cline/apps/cli/src/acp/permissions.ts:38-49`), `in_progress`, and terminal `completed|failed`
(goose only emits completion on `Completed|Failed`, `provider.rs:1284-1286,1337-1340`).
Update kinds emitted across these codebases: `agent_message_chunk`, `agent_thought_chunk`,
`user_message_chunk`, `tool_call`, `tool_call_update`, `available_commands_update`,
`session_info_update`, `current_mode_update`, `config_option_update`, `usage_update`
(evidence: opencode `sessionUpdate:` literals in `opencode/packages/cli/src/acp/*.ts`; Cline
`cline/apps/cli/src/acp/session-updates.ts:53-192`; goose server variants
`goose/crates/goose/src/acp/server.rs` via `SessionUpdate::` uses). No `plan` session-update was
found emitted by opencode/cline/gemini ACP code (grep of their acp dirs) — plans surface as
message text or mode names there **[inferred from absence in searched files]**.

**MCP, modes, config options.** MCP servers are passed at `session/new`/`session/load`, not
initialize **[inferred — Gemini's doc says initialize (gemini-cli/docs/cli/acp-mode.md:61-65) but
its code receives them in `newSessionConfig(..., mcpServers)` (`acpSessionManager.ts:361`) and
OpenCode/Gemini both call `supportedMcpServers(params.mcpServers)` at session creation
(opencode `service.ts:164-166`)]: goose passes its extensions as MCP servers, filtered by the
agent's advertised MCP capabilities (SSE always skipped) (`provider.rs:1566-1569,1902-1927`).
Modes/config options: goose maps its own modes onto each agent's mode ids and forwards a model
config option (`goose/crates/goose/src/providers/claude_acp.rs:74-99`,
`codex_acp.rs:73-91`); OpenCode returns `configOptions` from `session/new` and supports
`session/set_config_option` (`service.ts:164-174`, `agent.ts:105-112`).

### Q3. How goose and cline act as ACP clients (not servers)

**Goose (Rust) is the only real external-agent client found.** `spawn_acp_process` does
`Command::new(command).args(...).stdin/stdout/stderr(piped).kill_on_drop(true)`, prepends the
command's own directory to `PATH` (npm adapters use `/usr/bin/env node` while desktop PATH may
omit it), applies `env_remove`/`env`, then `configure_subprocess`
(`goose/crates/goose/src/acp/provider.rs:1479-1510`), and runs the stdio transport via
`ByteStreams` (`provider.rs:1177-1180`). It is one long-lived child per provider, driven from a
dedicated OS thread because tokio I/O handles cannot move runtimes (`provider.rs:107-108,318-343`);
no respawn/reconnect was found in that loop **[inferred from `AcpClientLoop::spawn` reading]**.
Per-agent configs are hardcoded provider modules, not registry-driven: Claude resolves
`claude-agent-acp` via `SearchPaths::with_npm()`, removes `CLAUDECODE` from env, maps
Auto→`bypassPermissions`, Approve→`default`, SmartApprove→`acceptEdits`
(`claude_acp.rs:67-102`); Codex resolves `codex-acp`, maps Auto→`agent-full-access`,
SmartApprove→`agent`, Approve→`read-only`, model via config option `"model"`
(`codex_acp.rs:67-94`); Copilot is the same shape with args `["--acp"]`
(`goose/crates/goose/src/providers/copilot_acp.rs:61-86`). The docs list Amp/Claude/Codex/Pi
providers and note a growing registry exists (`goose/documentation/docs/guides/acp-providers.md:10,23-60`),
but no code consuming registry JSON (ids, npx/uvx/binary install methods) was found in goose,
cline, opencode, or gemini-cli ACP code — searched for `registry` in all their ACP dirs; hits were
docs or unrelated registries.

Goose's TypeScript ACP client (`goose/ui/desktop/src/acp/acpConnection.ts`) is a client of
**goose serve over WebSocket**, not of external agents: `createWebSocketStream(backend.acpUrl)`
with 10 s initialize timeout and exponential-backoff reconnect (`acpConnection.ts:31-33,136-209`).

**Cline has no ACP client implementation found.** It is purely an agent: the client launches
`cline --acp` and talks over stdio (`cline/docs/usage/acp.mdx:16-25`), configured manually as
`{command:"cline", args:["--acp"], env:{}}` (`acp.mdx:36-47`). All files under
`cline/apps/cli/src/acp/` are agent-side.

### Q4. Mapping permission requests onto WindAgent's policy layer

What others do: Cline-as-agent never auto-approves by default; edits/commands go through the
client's permission UI, with per-session or launch-flag (`--auto-approve true`) opt-in
(`cline/docs/usage/acp.mdx:96,101-119`); it offers `allow_once|allow_always|reject_once`
(`cline/apps/cli/src/acp/permissions.ts:16-31`). Goose-as-client: in `GooseMode::Auto` it answers
`AllowOnce` immediately without asking; otherwise it raises a `PermissionConfirmation` and maps
the answer back to ACP option ids (`provider.rs:1007-1042,2371-2375`;
`goose/crates/goose/src/acp/common.rs:70-90`). OpenCode-as-agent offers once/always/reject, and
`allow_always` only when its internal permission carries a `save` list
(`opencode/packages/cli/src/acp/permission.ts:39-43,70-73`), attaching diff previews to the
request (`permission.ts:54-71`).

Mapping for WindAgent: the ACP `request_permission` payload (toolCall title/kind/rawInput/
locations/content) is not a WindAgent `Action`, so a safe mapping is: (1) classify from
`kind`+`rawInput`+`locations` into existing categories, refusing (reject/cancel) anything
unclassifiable; (2) always route through `ask_user`/`approve_action` as WindAgent already does for
`spawn_agent`/`ExternalAgent` (`acp.rs:301-319,407-424`), never auto-mapping `allow_always`;
(3) keep `fs/*` proxied through the Workspace Engine so reads/writes are policy-checked and
changeset-recorded (`acp.rs:322-399`). **[inferred]** The hard limit: permission prompts are
advisory if the agent ignores the fs/terminal proxy and uses its own tools — WindAgent's own docs
record exactly this bypass for external agents (`docs/G4/sandbox-m2.html:322`, absolute path
above). Goose has the same property: it offers no fs capability, so agents run their own tools
and goose only sees the permission callbacks the agent chooses to send
(`provider.rs:1535`). Sandboxing the child (Job Object today) bounds damage but is not the
restricted-token exec sandbox **[inferred]**.

### Q5. Authentication and billing

**OpenCode:** `initialize` advertises one auth method whose description is "Run `opencode auth
login` in the terminal", optionally as a terminal-type method if the client declares
`auth.terminal` capability (`opencode/packages/cli/src/acp/service.ts:130-156`).
`authenticate` only checks the method id (`service.ts:157-161`). `opencode acp --login` runs the
normal login flow instead of the server (`opencode/packages/cli/src/commands/handlers/acp.ts:16-23`).
So the client needs to provide nothing except, optionally, a terminal for login; credentials are
OpenCode's own.

**Gemini:** auth methods are Google login, Gemini API key (key passed in `authenticate` `_meta`),
Vertex AI, and gateway (`acpRpcDispatcher.ts:47-78,109-130`); the doc lists `authenticate` as a
core method (`gemini-cli/docs/cli/acp-mode.md:88-94`).

**Goose's external agents** rely on the underlying CLI already being logged in: "Ensure your
Claude CLI is authenticated", "Authenticate with OpenAI: run `codex`" (`claude_acp.rs:34-35`,
`codex_acp.rs:36`, `acp-providers.md:37-51`), specifically so the subscription is reused with "no
per-token API costs" (`acp-providers.md:14-15`). Cline similarly reuses `cline auth`, or
`CLINE_API_KEY` env (`acp.mdx:11-12,131`; methods at `cline/apps/cli/src/acp/auth.ts:12-16`).

Billing through ACP: none of these clients meters the agent — the agent bills its own
subscription/API key **[inferred from the auth flows above]**. WindAgent's loopback gateway is the
exception, but it is wired only into the direct Codex/Claude CLI paths via env injection
(`mod.rs:454-478`), not into `acp_spawn`, which uses the scrubbed environment only
(`mod.rs:1275-1282`). So ACP agents in WindAgent today always use their own login.

**`agy acp` (Antigravity): not found.** Searched all five repos for `agy acp`/`antigravity`
(.rs/.ts/.md/.mdx/.json, excluding test-fixture JSON): the only hits are Gemini CLI treating
`agy`/`agy.cmd` as an IDE/editor alias to install/open (`gemini-cli/packages/core/src/ide/ide-installer.ts:260-269`,
`gemini-cli/packages/core/src/utils/editor.ts:150-151`) and Antigravity install help text
(`gemini-cli/packages/cli/src/ui/commands/helpCommand.ts:28-33`). No `acp` subcommand, auth flow,
capabilities, or version information for Antigravity exists in these sources.

### Q6. Windows specifics

- **`.cmd`/`npx` shims:** WindAgent is the most careful found: `find_command` searches
  `""|.exe|.cmd|.bat` on PATH, marks `.cmd/.bat` as `via_cmd`, and launches through
  `cmd /d /s /c "<prog>" "arg"…` with a raw arg string (`mod.rs:122-181`). Its known limit is
  documented in code: embedded quotes are stripped (`mod.rs:158-161`), and the task is sent via
  stdin, never argv, specifically so `.cmd` shims cannot `%VAR%`-expand or newline-cut it
  (`mod.rs:1132-1144`).
- Goose instead resolves the binary first (including `%APPDATA%\npm` on Windows,
  `goose/crates/goose/src/config/search_path.rs:42-46`) and spawns it directly
  (`provider.rs:1480`); no `.cmd` special-casing was found in its ACP spawn **[inferred risk:
  an `npx`-style `.cmd` shim resolved by `which` still needs cmd.exe handling on Windows]**.
- **Process-tree kill:** WindAgent puts the child in a Job Object with `kill_on_close`
  (`acp.rs:458-463`) and terminates the job on cancel/timeout/exit (`acp.rs:86,510`) — the whole
  tree dies. Goose uses `kill_on_drop(true)` (`provider.rs:1485`), which kills only the direct
  child **[inferred: grandchildren such as node servers can be orphaned on Windows]**.
- **No console window:** goose sets `CREATE_NO_WINDOW (0x08000000)` via `configure_subprocess`
  (`goose/crates/oi-kit-agent/src/subprocess.rs:9,77-81`).
- **Lifecycle/encoding:** all four use newline-delimited JSON-RPC over stdio pipes (WindAgent
  writes `line + '\n'` and reads via `BufReader::lines` on threads, `acp.rs:32-40,476-483`;
  OpenCode `ndJsonStream(Writable.toWeb(stdout), Bun.stdin.stream())`,
  `handlers/acp.ts:35`). Stderr is always a separate pipe/thread (WindAgent `acp.rs:484-498`;
  goose forwards child stderr, `provider.rs:1175-1176`) — merging it into stdout would corrupt
  framing. Cline's doc warns desktop clients may not inherit shell `PATH`; use absolute paths
  (`acp.mdx:24-26`), which is why both WindAgent and goose resolve commands themselves.

### Q7. Delegated sessions in a manager UI

Available live signals (from Q2's update kinds): message text and thought chunks (thinking
state), `tool_call`/`tool_call_update` with title/kind/status/rawInput and content incl. diffs
(current tool + progress), `usage_update` (context size; goose stores it,
`provider.rs:1257-1260`), `current_mode_update`/`config_option_update` (mode/model —
Cline emits both, `session-updates.ts:162-178`), `session_info_update` (title,
`session-updates.ts:190-192`), and pending `session/request_permission`. Final-state signals:
prompt `stopReason`, terminal tool status, and accumulated diff content — OpenCode even rebuilds
completed diffs server-side and appends them to the update (`permission.ts:83-120`), and goose
renders `Diff` blocks as `--- path / +++ path` text (`provider.rs:2076-2085`).

So a live activity card can be derived as **[inferred]**: running = prompt in flight; thinking =
latest chunk is `agent_thought_chunk`; current tool = last non-terminal `tool_call`; blocked =
unanswered permission request; done = `stopReason` received. A final diff summary =
aggregate all `diff` content blocks by path, falling back to files changed via `fs/write_text_file`
(WindAgent already records those as a ChangeSet, `acp.rs:389-397`) or `rawInput` paths for tools
without diff blocks. No searched implementation emits elapsed time, token cost, or a structured
plan update — those fields would be `null` unless the agent volunteers them in `_meta`.

## 3) Patterns worth copying

1. **Goose's per-agent mode/mode-mapping table** — small, explicit translation from host mode to
   agent mode ids plus a model config-option id (`claude_acp.rs:74-99`, `codex_acp.rs:73-91`).
2. **Capability-filtered MCP passing** — drop server types the agent didn't advertise instead of
   failing `session/new` (`provider.rs:1902-1927`).
3. **OpenCode's permission previews** — attach unified diffs and locations to the permission
   request so the approver sees the actual change (`permission.ts:50-71,166`).
4. **WindAgent's own fs proxy → policy Action → ChangeSet** (`acp.rs:322-399`) and its
   `.cmd`-via-stdin spawn discipline (`mod.rs:1132-1144,163-181`).
5. **Goose's npm-aware command resolution** (`search_path.rs:42-46`) and command-dir `PATH`
   prepend (`provider.rs:1487-1499`) — desktop apps don't inherit shell `PATH`.

## 4) Pitfalls / risks (especially Windows)

- **SDK/protocol drift is real:** goose pins Rust schema `=1.9.1` + client `2.2.0`
  (`goose/Cargo.toml:22-24`), OpenCode TS `1.6.0` (`opencode/packages/cli/package.json:29`),
  Cline/Gemini TS `0.16.1` (`cline/apps/cli/package.json:71`,
  `gemini-cli/packages/cli/package.json:33`). WindAgent's strict `protocolVersion == 1` check
  (`acp.rs:564-568`) will hard-fail against agents negotiating newer versions.
- **`.cmd` shims:** `Command::new("npx")`-style spawning breaks on Windows; quoting through
  `cmd /d /s /c` mangles embedded quotes (WindAgent strips them, `mod.rs:158-161`). Registry
  entries expressed as shell strings must never be executed as-is.
- **Orphaned grandchildren:** `kill_on_drop` ≠ process-tree kill (Q6). Long-lived agents that
  spawn node/python servers leak processes without a Job Object.
- **Permission is advisory** unless fs/terminal are proxied **and** honored (Q4). A delegated
  agent in an "acceptEdits"/"bypassPermissions" mode it chose itself is outside WindAgent policy.
- **Auth needs a terminal:** OpenCode/Gemini login flows assume interactive terminal or browser;
  a headless stdio child can only redirect the user to run login separately
  (`service.ts:133-140`, `cline auth.ts:27-31`).
- **`agy acp` is unverified** (Q5): command/args/auth/capabilities are all unknown from sources.
- Stderr/stdout mixing, oversized single-line messages (OpenCode has a `MessageTooLargeError`
  guard, `handlers/acp.ts:39-42`), and lossy UTF-8 line reading all corrupt NDJSON framing
  silently.
- The ACP Registry JSON format (ids, `npx`/`uvx`/binary install methods) is **not consumed by any
  client found** (Q3) — WindAgent would be implementing that consumption for the first time.

## 5) Recommendation for WindAgent — opinion

Extend the existing Rust ACP client in `external/acp.rs` rather than adopting a TS SDK; it already
has the hardest Windows pieces right (Job Object, `.cmd` handling, stdin tasks, fs→policy→ChangeSet).
Concretely, as opinion: (1) make `AcpAgentConfig` registry-backed — resolve an install method to an
absolute executable path plus argv at configure time, store `env` too, and ship presets
`opencode` → command `opencode`, args `["acp"]` (verified above) and a **probed** `agy` preset
that is only enabled after a live `initialize` handshake succeeds, since no source evidence exists;
(2) close the session gaps in order — `authenticate` (method-id only, like OpenCode), `session/load`,
`set_mode`/`set_config_option` with a goose-style per-agent mapping table, and stop discarding
`stopReason`/usage; (3) keep `terminal: false` initially but document it as advisory, keep the
host sandbox as the enforcement layer, and never auto-select `allow_always`; (4) normalize
`session/update` through the existing `ItemSink` plus a small aggregator (thought/tool state,
diff-by-path, usage) to feed the manager view in the main window; (5) relax the protocol-version
equality check to capability-based negotiation. First milestone should be one end-to-end
`opencode acp` run on Windows under the Job Object with a permission prompt and a diff summary —
that single path validates spawn, auth, fs proxy, cancel, and UI state before generalizing to the
registry.
