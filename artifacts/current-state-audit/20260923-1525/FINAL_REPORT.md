# WINDAGENT CURRENT STATE TECHNICAL AUDIT

Audit date: 2026-09-23 (Asia/Saigon). Scope: read-only review of HEAD `df83f940be90b21c2802b9df7e49e3885aa353f8`. Terms: **code** means an implementation exists; **wired** means a production entry point reaches it; **proven** means this audit observed the claimed behavior against its real dependency. Absence of live proof is **NOT PROVEN**, not a failure assertion.

## 1. Executive summary

WindAgent is a substantial Rust workspace, with a real CLI, Windows named-pipe host, durable SQLite control state, coding loop, tool pipeline, model gateway, router service, and Tauri desktop UI. It compiles across the workspace. The host's explicit `task_execute` path durably accepts a goal and spawns a worker that invokes the coding loop; `task_create` with a bare goal only creates a task. The default checked-in provider is scripted and fallback is disabled, so a successful default run would not prove live model service. No live provider call was made in this audit.

The desktop mission button has a concrete production wiring defect: with no verification command it sends a bare goal to `task_create`, which returns a `CREATED` task and no operation. Its fake client always returns an operation, masking that case in tests. Browser and desktop control integrations expose adapters and deterministic fixtures, but the only `BrowserBackend` and `DesktopBridge` implementations found in their source are fixtures. NativeRecorder can produce a decodable MP4 via FFmpeg, but its input is generated test video and tone, not screen or system audio. AppContainer code exists; isolation on this machine remains unproven. These gaps keep the product below general usability for the requested coding/browser/desktop/recording scenarios.

**Verdict: INTEGRATION_STAGE.** This indicates significant implemented infrastructure and a partial connected coding path, with material production wiring and live integration gaps. The Windows sandbox acceptance target also fails on this machine. It is not a completion percentage.

## 2. Baseline and method

| Field | Observation |
|---|---|
| Repository | `D:\code_ca_nhan\WindAgent` |
| Branch | `integration/p00-baseline` |
| HEAD | `df83f940be90b21c2802b9df7e49e3885aa353f8` — `feat: Add credential handling and diagnostics scripts` |
| Working tree before audit | clean (`git status --short` empty; Git printed an inaccessible global-ignore warning) |
| Rust / Cargo / Node | 1.97.1 / 1.97.1 / v22.23.1 |
| OS | Windows NT 10.0.26200, 64-bit; `Get-ComputerInfo` labels it Windows 10 Home Single Language (product label may be unreliable) |
| CPU | Intel Core i7-14650HX; 24 logical processors (registry/.NET observation) |
| RAM | 33,943,162,880 bytes (31.61 GiB), .NET `ComputerInfo` |
| GPU | NVIDIA GeForce RTX 5060 Laptop GPU, 8151 MiB (`nvidia-smi`) |

The source, not older audit directories or architecture plans, is authoritative. `cargo check --workspace --locked` PASS (15 crates recompiled, 26.70 s). `cargo test --workspace --locked` FAIL at `windows_sandbox` and stopped before all workspace targets. A complete `--no-fail-fast` sweep returned **1713 PASS, 41 FAIL, 9 IGNORED** across 210 test targets (Cargo exit 101, 506.6 s). `cargo build -p wind-desktop-app --locked` PASS. See `test-summary.md` and raw log for reproducibility. No credential value was printed. This audit did not start external browser/desktop apps manually or mutate source.

The initial CIM hardware query was denied (`0x80041003`); CPU, RAM and GPU above were obtained by separate read-only sources. No inference about sandbox root cause was drawn from the CIM denial.

The built `wind.exe --help` runs and lists CLI commands. `wind.exe --json doctor` returned exit 0 and status `ok`, with 15 checks marked pass. Its details say the default is `scripted-main`/`scripted/main`, credential check passes because that instance needs no credential, and local storage is schema v5 with **4 pending migrations**. Thus doctor PASS proves local diagnostics and basic configuration, not live provider readiness or fully migrated storage. Command output is summarized in `commands.log`.

The full sweep clusters all 41 failures: 31 coding/desktop/host/runtime acceptance cases with sandbox-denied process verification/effects, 5 direct AppContainer provisioning failures, 1 network baseline inconclusive, 3 Credential Manager failures at `CredWriteW` code 1312, and 1 plugin cleanup assertion of unknown root cause. Several coding tests modify a fixture file but end at `verification failed and repair budget exhausted`. See `failures.md` and `test-summary.md`. Doctor marks credential PASS only for the scripted default and does not cover OS-store writes.

Host process tests supply stronger verifier evidence: the required `cmd /C check.cmd` criterion reports `exited None state=""`. The runtime E2E trace explicitly records policy `hard.deny.sandbox_unavailable` with reason `sandbox profile workspace-write is unavailable for this operation` (`runtime/wind-runtime/tests/g04_e2e.rs:241` full-sweep output). Verification needs a sandboxed process runner (`adapters/wind-adapters/src/tools/concrete/verify.rs:90-106`), and this host cannot register the AppContainer profile. An additional source-proven error-propagation defect hides the policy/tool error: the failed result carries an error and policy evidence, but verifier evaluation reads only exit/status/output and marks the check executed (`adapters/wind-adapters/src/tools/pipeline/execution.rs:267-282`; `capabilities/agent/wind-agent/src/verification/runner.rs:127-141`; `verification/plan.rs:89-113`). This explains why the user-facing report says `exited None` instead of exposing the denial. The underlying OS reason for `0x80070002` remains unknown.

## 3. Repository architecture

```text
WindAgent (Cargo workspace; Cargo.toml:1-40)
├── apps: cli, host, supervisor, desktop library, desktop-app (Tauri)
├── runtime/wind-runtime: composition, control, facades, recovery, course
├── capabilities: agent/session, execution, security, workspace,
│   intelligence/context, memory, skills, evolution
├── services/router: wind-model gateway + wind-router HTTP service
├── adapters/wind-adapters: physical file/process/git tools and storage
├── platform/wind-platform: Windows process, named pipe, sandbox
├── integrations: SDK/host; browser, desktop, capture, VS Code,
│   Blender, Unreal, Unity, research, Meshy, MCP
└── kernel, protocol, evaluation, fixtures, architecture tests
```

The production control path is not identical to a simple `UI → Agent` design. CLI chat can open `WindRuntime` in process (`apps/cli/src/commands/chat.rs:515`), whereas control commands use a named pipe (`apps/cli/src/commands/control.rs:81-143`). The host opens `WindRuntime`, binds the named pipe and serves requests (`apps/host/src/lib.rs:89-166`). The Tauri UI uses `invoke`, its Rust core uses a control client, and its host helper starts/connects to the host (`apps/desktop-app/ui/app.js:9,419-446`, `apps/desktop-app/src/main.rs:129-155,247-270`, `apps/desktop-app/src/core.rs:539-568`, `apps/desktop-app/src/core/host.rs:78-100`). The router also has a separate HTTP service (`services/router/wind-router/src/main.rs`, `services/router/wind-router/src/http.rs`). No standalone web application was found among workspace members or `apps` web files; the Tauri bundle has `ui/index.html` and `ui/app.js`.

```mermaid
flowchart TD
  CLI[wind CLI] -->|in process chat| RT[WindRuntime]
  CLI -->|control named pipe| HOST[wind-host]
  UI[Tauri UI] --> CORE[desktop core] -->|control named pipe| HOST
  HOST --> RT
  RT --> CONTROL[RuntimeControl]
  CONTROL -->|explicit execute| QUEUE[durable coding execution]
  QUEUE --> WORKER[background worker]
  WORKER --> LOOP[agent coding loop]
  LOOP --> MODEL[model gateway/router]
  LOOP --> TOOLS[tool pipeline]
  LOOP --> VER[verifier]
  RT --> SQLITE[SQLite state/events]
  MODEL --> PROV[provider adapter]
```

## 4. Production request trace

| Step | Input → output; durability and failure | Source | State |
|---|---|---|---|
| Desktop submit | UI goal → Tauri command → core; synchronous IPC; UI handles response | `apps/desktop-app/ui/app.js:419-446`; `apps/desktop-app/src/main.rs:129-155` | Wired |
| Task create | `mode`, goal, optional verify → session/task; persisted; malformed goal rejected | `runtime/wind-runtime/src/control/handler.rs:240-285` | Wired; bare goal stops here |
| Explicit execute | `task_execute`, or create with verify/execute flag → durable execution and worker spawn; spawn error returned after acceptance | `runtime/wind-runtime/src/control/handler.rs:284-365` | Wired |
| Worker | claimed execution → `run_accepted_coding`, heartbeat, terminal delivery; crash window and reconciliation logic exist | `runtime/wind-runtime/src/control/execution.rs:179-278` | Wired; process restart acceptance requires scenario proof |
| Agent | turn/context → model/tool/model loop; tools subject to policy and budgets | `runtime/wind-runtime/src/facade/agents.rs:396-426`; `capabilities/agent/wind-agent/src/execution/execution_loop.rs` | Wired at explicit execute |
| Model | request → gateway/provider; fallback, retry, health in gateway, configured off by default | `runtime/wind-runtime/src/composition/providers.rs:170-210,252-280`; `services/router/wind-model/src/application/dispatch.rs` | Code/wired; live call NOT PROVEN |
| Tools | model call → builtin registry → policy/approval/sandbox/process → result | `runtime/wind-runtime/src/composition/tooling.rs:273-345`; `adapters/wind-adapters/src/tools/registry.rs:207-211` | Wired; host isolation NOT PROVEN |
| Verification and delivery | optional command verification, outcome → persisted terminal status/patch | `runtime/wind-runtime/src/facade/agents.rs:407-426`; `runtime/wind-runtime/src/control/execution.rs:219-255` | Wired for explicit path; no real task accepted during audit |

`TaskStart` is a session lifecycle transition, not a coding dispatch (`runtime/wind-runtime/src/control/handler.rs:508`). A submitted goal does not imply an executed goal. Retry ownership for model calls is the model gateway's dispatch layer (`services/router/wind-model/src/application/dispatch.rs`); worker retry/reconciliation is separate and must not replay a committed external effect.

```mermaid
sequenceDiagram
  participant U as User
  participant D as Desktop/CLI control
  participant H as Host
  participant S as SQLite
  participant W as Worker
  participant A as Agent loop
  U->>D: Goal
  D->>H: task_create(goal, optional verify)
  H->>S: Create session
  alt explicit execute supplied
    H->>S: Accept coding execution
    H-->>D: operation_id
    H->>W: Spawn
    W->>A: Model/tools/verification
    W->>S: Terminal delivery
  else bare goal
    H-->>D: CREATED task only
  end
```

## 5. Subsystem assessment and feature matrix

Status describes current evidence, not design ambition. `PARTIAL` means a useful subset is implemented or connected. `TEST_ONLY` means the claimed external effect has only fixture evidence. `BLOCKED` means an external prerequisite was unavailable to this audit. `NOT_IMPLEMENTED` requires positive source evidence or no implementation found after scoped search.

| Feature | Code | Wired | Real test | Status | Evidence / main issue |
|---|---:|---:|---:|---|---|
| CLI chat and control | Yes | Yes | No live provider | PARTIAL | `apps/cli/src/lib.rs:425-620`; `commands/chat.rs:515`; `commands/control.rs:81` |
| Host / named pipe | Yes | Yes | Source/process tests, not run live here | PARTIAL | `apps/host/src/lib.rs:89-166` |
| Session/task lifecycle | Yes | Yes | Regression pending | PARTIAL | `control/handler.rs:240-296,508` |
| Coding execution | Yes | Explicit path | No live coding task here | PARTIAL | `control/handler.rs:299-365`; `control/execution.rs:214` |
| Desktop mission without verify | Yes | Yes, wrong request | Fake client | BROKEN | `desktop-app/src/core.rs:568`; `desktop/src/plane.rs:120-147`; `control/handler/request_support.rs:46-55` |
| Model gateway/retry/fallback | Yes | Yes | Live not run | PARTIAL | `wind-model/src/application/dispatch.rs`; default `config/providers.toml:18-19` disables fallback |
| OpenRouter-compatible provider | Yes | Config dependent | Live not run | BLOCKED | `runtime/wind-runtime/src/composition/providers.rs:187-203`; no credentials used |
| Google native provider | Declared | No | No | NOT_IMPLEMENTED | `runtime/wind-runtime/src/composition/providers.rs:205-210` explicitly errors |
| File/process/git coding tools | Yes | Yes | Workspace tests pending | PARTIAL | `composition/tooling.rs:313-345`; `adapters/wind-adapters/src/tools/concrete/` |
| Browser Edge/CDP | Port + fixture | No real adapter found | Fixture only | TEST_ONLY | `integrations/wind-integration-browser/src/backend.rs:1-4,107`; `fixture.rs:199`; `tests/browser_actions_tests.rs:47-66` |
| Windows desktop UI control | Port + fixture | No real bridge found | Fixture only | TEST_ONLY | `integrations/wind-integration-desktop/src/bridge.rs:149-156`; `fixture.rs:234` |
| AppContainer sandbox | Yes | Process launcher path | Acceptance fails here | BROKEN | Profile creation returns `0x80070002`; `platform/wind-platform/src/os/windows/sandbox.rs:72-136`; `adapters/wind-adapters/tests/windows_sandbox.rs:40-42` |
| Recording MP4 encode | Yes | Course path | No local media run here | PARTIAL | `integrations/capture/src/native/mod.rs:69-106`; source is FFmpeg lavfi test pattern/tone (`media/mod.rs:134-148`) |
| Real screen/system audio capture | Module names/ports | No source path demonstrated | No | NOT_IMPLEMENTED | `integrations/capture/src/media/mod.rs:134-148` generates inputs; no `gdigrab`/WGC/WASAPI path found in native encoder |
| Tauri desktop UI | Yes | Control host client | Build check only | PARTIAL | `desktop-app/src/main.rs:247-270`; default mission bug above |
| Standalone web app | No entry point found | No | No | NOT_IMPLEMENTED | `Cargo.toml:1-40`; `apps` has Tauri HTML/JS only |
| SQLite events/recovery | Yes | Yes | Tests pending | PARTIAL | `runtime/wind-runtime/src/composition/recovery.rs:139-197`; `facade/agents.rs:270-282` |
| Verification | Yes | Explicit coding path | No live task here | PARTIAL | `composition/tooling.rs:340-346`; `control/execution.rs:219-255` |
| Skills/self-created reuse | Generation/staging | Activation not shown | Fixture only | TEST_ONLY | `wind-skills/src/generation/mod.rs:198-215`; `runtime/wind-runtime/src/evolution/skills.rs:296-332` |
| External apps: VS Code/Blender/Unreal/Unity | Crates exist | Production plugin needs enabled process config | No real app run | BLOCKED | `runtime/wind-runtime/src/composition/integrations.rs:218-268`; app crates' `lib.rs` |

**Count across the 20 rows above:** COMPLETE 0, PARTIAL 10, TEST_ONLY 3, BROKEN 2, BLOCKED 2, NOT_IMPLEMENTED 3. This count does not mean no underlying unit works.

## 6. Tests, credibility and false positives

See `test-summary.md` for exact command status. A build PASS proves compile/link checks, not live behavior. Browser tests explicitly construct `SharedBrowser(FixtureBrowser::seed())` (`integrations/wind-integration-browser/tests/browser_actions_tests.rs:47-49,127-129,222-224`); they cannot prove an Edge process, DOM/CDP, cookies, upload/download or real website control. Desktop tests instantiate `FixtureDesktopBridge` (`integrations/wind-integration-desktop/src/adapter.rs:421-435`), so they cannot prove Windows UI Automation, focus, DPI or input injection. Desktop app's fake control client returns `ACTIVE` and `operation_id` on create regardless of verify (`apps/desktop/src/testing.rs:100-122`), unlike the host handler; this is a direct false positive for the default mission flow. Recording's FFmpeg result is a real media artifact from generated inputs, so a decode PASS cannot prove screen/audio capture.

Test tiers encountered: unit/component in crate modules, fixture integration across adapters, process/control tests in `apps`/`runtime`, and live external tests **NOT PROVEN** in this audit. A full regression count alone cannot upgrade the external tiers.

### Provider and tool detail

| Provider path | Exists/builds | Configured/live here | Retry/fallback/key behavior | Assessment |
|---|---|---|---|---|
| Scripted | Yes | Default `scripted/main`; no live network | Deterministic fixture | Working for deterministic tests only (`config/providers.toml:22-32`) |
| OpenRouter-compatible | Adapter exists | No live call or credential acceptance | Gateway has retry/fallback/circuit code; default fallback=false | Code, NOT PROVEN live (`composition/providers.rs:187-203,265-280`) |
| Google native | Catalog/protocol identity | Explicit start error | N/A | NOT_IMPLEMENTED (`composition/providers.rs:205-210`) |
| KiraAI/OpenAI/Anthropic/local | Catalog or protocol-level identities may appear | No independent live provider proof here | Do not infer distinct wire adapters from model names | NOT PROVEN as independent integrations (`wind-model/src/catalog/`; `composition/providers.rs:170-210`) |

The in-process gateway has bounded retry/backoff and fallback logic (`services/router/wind-model/src/application/dispatch.rs`), while the standalone router intentionally owns selection/fallback above its embedded gateway and disables gateway fallback (`services/router/wind-router/src/production.rs:336-352,812-819`). These are two deployment modes. The checked-in default has `retry_max_attempts=2`, `fallback_enabled=false` (`config/providers.toml:13-19`). Multi-key rotation, real quota handling, replay safety after a live stream, and real 429/timeout behavior were not proven by live tests.

The builtin production registry contains 28 concrete tools (`adapters/wind-adapters/src/tools/concrete/mod.rs:29-59`): file read/search/batch; write/edit/patch/preview; process exec/stdin/status; git status/diff; tree/grep; 8 code-symbol/navigation tools; and diagnostics/format/compile/lint/targeted-test/diff verification. These are registered into the runtime pipeline (`composition/tooling.rs:313-345`). Their real file/process effects are subject to policy and sandbox, so the AppContainer failure blocks process-backed tools on this host under the default isolation requirement (`config/sandbox.toml:10-16`). Browser, arbitrary desktop input, video capture and external apps are not builtin tools in this registry; they use separate integration paths.

## 7. Broken, missing, disconnected and architecture concerns

**Broken:** default desktop mission submission can end at `CREATED` with no execution because `create_task_raw` does not set `execute` when `verify=None` (`apps/desktop-app/src/core.rs:539-585`; `apps/desktop/src/plane.rs:120-147`; `runtime/wind-runtime/src/control/handler.rs:277-290`). This is a source-proven request/handler mismatch, not an environment error. The implementation of `TaskExecute` is present and connected through other callers; the desktop default call needs to use it or set the explicit flag.

**Missing:** native Google wire path is explicitly rejected; real browser backend and Windows desktop bridge were not found (the only trait implementations in those crates are fixture implementations); real screen/system audio capture is absent from the FFmpeg input command; no standalone web UI/API for tasks was found. These are scoped source findings, not claims that no future plugin could supply them.

**Implemented but disconnected/limited:** browser and desktop adapters are tested with fixtures yet are not registered as real production backends. Skill generation stages a candidate but `active_on_host()` remains separate (`runtime/wind-runtime/src/evolution/skills.rs:296-332`); create-and-reuse across tasks is not proven. The integration host can launch configured process plugins (`runtime/wind-runtime/src/composition/integrations.rs:218-268`), but a crate's presence does not register a real external app. `NativeRecorder` is wired into course recording (`runtime/wind-runtime/src/course/pipeline.rs:358-365`) and encodes generated media, not desktop capture.

The checked-in workspace has **no** `config/integrations.toml`; the composition root then enables only its default Blender plugin, resolving `wind-blender-plugin.exe` beside the current executable (`runtime/wind-runtime/src/composition/integrations.rs:83-119`). A local `target/debug/wind-blender-plugin.exe` exists, but that does not prove the packaged app finds it or that Blender itself is installed and controlled. Browser, desktop, VS Code, Unreal and Unity manifests/crates are not auto-registered by this default. This is a concrete production wiring gap for those capabilities, beyond the absence of live app evidence.

Unity and Unreal have more than empty interfaces: their crates include editor discovery and headless command runners (`integrations/wind-integration-unity/src/discovery.rs:338-395,570-622`; `integrations/wind-integration-unreal/src/discovery.rs:463-485`), while their bridge adapter tests use fixtures (`unity/src/adapter.rs:295-349`; `unreal/src/adapter.rs:278-319`). These local subprocess helpers do not establish a production plugin route or live editor control. The evolution subsystem has candidate, beta activation and rollback domain code (`capabilities/evolution/wind-evolution/src/lib.rs:1-18`; `activation/mod.rs:141-215`); this audit did not find or run a production end-to-end self-modification and promotion scenario, so the feature remains partial/test-backed. Generated skills are staged pending verification, not automatically activated on host (`runtime/wind-runtime/src/evolution/skills.rs:296-332`).

**Architecture:** the code contains two task entry contracts (`TaskCreate` as lifecycle plus optional execution, `TaskExecute` as execution) with a hidden semantic flag. This split directly caused the desktop bug. CLI can use in-process runtime while desktop uses a host pipe, increasing the number of paths a change must validate. Router state and provider configuration also exist in both in-process composition and separate router service (`runtime/wind-runtime/src/composition/providers.rs`; `services/router/wind-router/src/production.rs`); source review did not prove they share one authoritative deployment configuration. Responsibility locality is generally visible in crate names, but control/desktop semantics span `desktop-app`, `desktop`, and `runtime/control` and require cross-directory context.

Recovery has two notable source-level risks. `RuntimeControl::new_with_router_progress` starts queued work only inside `if let Ok(queued)`, silently discarding a recovery error (`runtime/wind-runtime/src/control/handler.rs:94-103`). A corrupted or unavailable execution store could therefore leave work stranded while the host starts. Also, `TaskExecute` obtains a task's workspace from an in-memory `workspaces` map that falls back to the host's root (`handler.rs:183-189,299-317`); this map is populated on task creation but not rebuilt in the constructor (`handler.rs:71-104,268-275`). Executing an existing task after restart may target the wrong workspace when its root differs from the host root. This is a source-proven path mismatch; no destructive runtime repro was attempted. Separately, the worker ignores the result of terminal `finish_coding_execution` (`runtime/wind-runtime/src/control/execution.rs:249-255,269-276`), so a failed terminal commit may not surface to its caller; durable reconciliation behavior needs process-level proof.

| Target idea in repository docs | Observed source reality | Gap |
|---|---|---|
| User goal reaches agent (`ARCHITECTURE.md`; `WIND_AGENT_RUNTIME.md`) | Only explicit execute enters the coding worker; bare create remains `CREATED` (`control/handler.rs:277-317`) | Default desktop call omits intent |
| Safe Windows process sandbox | AppContainer profile creation fails in this host's acceptance tests (`sandbox.rs:72-136`) | Enforceability unproven here; process tools fail closed |
| Browser/desktop integration | SDK adapters wrap fixture backends/bridges (`browser/fixture.rs:199`; `desktop/fixture.rs:234`) | Real Edge/UIA backend absent from reviewed crates |
| Capture pipeline | FFmpeg encodes testsrc2 + sine (`capture/src/media/mod.rs:134-148`) | No screen/system-audio source |

Security observations: default sandbox settings require OS process and network isolation and disallow automatic full access (`config/sandbox.toml:7-16`). The process test `sandbox_plan_never_falls_back_to_unrestricted` passed as one of the sandbox target's tests (`adapters/wind-adapters/tests/windows_sandbox.rs:152-177`); this supports fail-closed behavior during provisioning failure, not isolation effectiveness. The host limits named-pipe peers to current user (`apps/host/src/lib.rs:156`). The model composition uses OS/env secret stores (`composition/providers.rs:215-225`); this audit did not attempt secret exfiltration or prove logging redaction at runtime. Ignore broad `unwrap`/`panic` counts without call context; the concrete failures above are higher-value findings.

## 8. Root causes and blocker matrix

| Priority | ID / cause | Impact | Evidence | Fix direction |
|---|---|---|---|---|
| P0 | P0-01: Desktop default call omits execution intent; fake client contradicts handler contract | A normal mission may never enter the agent loop | `desktop/src/plane.rs:120-147`; `control/handler/request_support.rs:46-55`; `desktop/src/testing.rs:100-122` | Make desktop request explicit execution; add host-backed no-verify acceptance test |
| P0 | P0-02: Default provider is scripted; OS credential writes fail here (`CredWriteW` 1312); no live provider acceptance | Real model onboarding and goals cannot be claimed product-ready on this host | `config/providers.toml:22-32`; `apps/cli/tests/p25_first_run_and_auth.rs:110-177` test output | Diagnose credential-store session, then configure supported live provider and run an opt-in real coding task |
| P1 | P1-01: Browser and desktop backend contracts have fixture implementations only | Browser/computer-use goals unavailable | browser `backend.rs:1-4`, `fixture.rs:199`; desktop `bridge.rs:149-156`, `fixture.rs:234` | Implement and register real backends; validate on actual host/apps |
| P1 | P1-02: Recorder encodes synthetic sources | No real screen/system audio recording | `capture/src/media/mod.rs:134-148` | Wire WGC/DXGI/WASAPI or tested capture source into encoder; verify actual recording |
| P1 | P1-03: Google provider protocol returns error | Google configuration cannot start | `composition/providers.rs:205-210` | Implement native adapter or remove unusable route from catalog/config |
| P2 | P2-01: External app plugin crates lack demonstrated configured live processes | VS Code/Blender/Unreal/Unity readiness unknown | `composition/integrations.rs:218-268` | One host-backed smoke per app, with receipts and effects |
| P0 | P0-03: AppContainer profile creation fails `0x80070002` here | Default `workspace-write` process tools cannot start on this host while isolation is required | `config/sandbox.toml:4-16`; `platform/.../sandbox.rs:72-136`; `adapters/wind-adapters/tests/windows_sandbox.rs:40-42` | Diagnose OS registration dependency/host restrictions; preserve fail-closed behavior |
| P1 | P1-05: Existing-task workspace mapping is process memory with root fallback | Post-restart execute may run in wrong workspace | `control/handler.rs:71-104,183-189,299-317` | Resolve workspace from durable session/task record, reject mismatch |
| P1 | P1-06: Verifier discards tool error and labels failed launch executed | Coding tests fail with unhelpful `exited None state=""`; masks sandbox blocker | `tools/pipeline/execution.rs:267-282`; `verification/runner.rs:127-141`; `verification/plan.rs:89-113` | Preserve `error` in criterion and set executed=false on failed tool outcome |
| P2 | P2-02: Recovery and terminal-commit errors are discarded | Accepted work may remain stranded without clear host error | `control/handler.rs:94-103`; `control/execution.rs:249-276` | Surface errors and add crash/restart process tests |
| P2 | P2-03: Multiple runtime entry paths complicate contract consistency | Regression risk | `apps/cli/src/commands/chat.rs:515`; `apps/host/src/lib.rs:89-166` | Align shared entry contract and process tests |

P0-01 is a proven implementation/contract root cause. P0-02 includes a proven Credential Manager API failure on this host plus an untested live provider path; it is not a claim that live OpenRouter's wire adapter is broken. For AppContainer, the immediate failure is profile registration. `DeriveAppContainerSidFromAppContainerName` returned success; `GetAppContainerFolderPath` found no registration, then `CreateAppContainerProfile` returned `0x80070002` (`platform/wind-platform/src/os/windows/sandbox.rs:72-136`). The underlying reason for that OS result is **ROOT CAUSE NOT YET PROVEN**. The network test failed earlier on its unsandboxed baseline (`adapters/wind-adapters/tests/windows_sandbox.rs:103-125`), so it is inconclusive about egress control. Do not label either failure an implementation bug without further host evidence.

Execution order: **P0-01 → P0-03 → P0-02 → P1-01/P1-02 → P1-03/P2**. First make a normal goal reach the existing coding loop; then restore enforceable process tools on the target host and prove one real provider with a tool-backed task. External automation needs real adapters before end-to-end acceptance has meaning.

## 9. Product readiness by use case

| Use case | Assessment | Basis |
|---|---|---|
| Coding from CLI explicit path | PARTIAL | Real loop/tools wired; default scripted model; no live coding acceptance in this audit |
| Coding from desktop default submission | NOT_READY | Source-proven `CREATED` outcome when no verify command |
| Edge/browser agent | NOT_READY | Fixture backend only |
| Windows desktop agent | NOT_READY | Fixture bridge only |
| Actual 1080p screen/audio recording | NOT_READY | Real MP4 encoding of synthetic test input only |
| VS Code | NOT_READY | Manifest/crate present; no default process registration or live editor control (`composition/integrations.rs:83-119`) |
| Blender | BLOCKED | Default plugin registration and local plugin binary exist; Blender execution and packaged discovery NOT PROVEN |
| Unreal | NOT_READY | Crate present; no default process registration or live engine control |
| Unity | NOT_READY | Crate present; no default process registration or live editor control |

## 10. Final verdict and limits

**INTEGRATION_STAGE.** Core coding infrastructure is substantial and explicitly executable, but the default desktop flow, real provider acceptance, browser/desktop automation, and actual capture do not meet usable-product evidence. Windows sandbox acceptance is currently failing. Full regression and live app tests must be read as separate evidence tiers. Successful AppContainer enforcement, provider reliability with real credentials, installed FFmpeg/media encode, packaging/install, and external app behavior remain **NOT PROVEN** by this audit.

### Engineer handoff answers

1. **What works?** Workspace and desktop dev build pass; CLI help/doctor run; host/control/coding/tools/storage code is connected for explicit execution. Fixture file edits were observed in regression, but their verification failed here.
2. **Paper/fixture only?** Browser and desktop automation; most external app bridges; generated skill activation and self-evolution acceptance.
3. **Broken?** Default desktop mission wiring; AppContainer provisioning on this host; verification completion on this host; OS credential writes on this host. The native Google wire path is explicitly absent.
4. **Implemented but disconnected?** Browser/desktop adapters and nondefault app integration crates lack production registration; skill candidate staging lacks proven later reuse.
5. **Production entry points?** `wind` CLI, `wind-host` named pipe, Tauri desktop; separate `wind-router` HTTP service. No standalone web UI.
6. **Goal path?** Desktop/CLI → host control or in-process runtime → explicit accepted execution → worker → coding loop → model gateway/tools → verifier → durable terminal delivery. Bare create stops after session creation.
7. **Does an agent really execute?** Yes on explicit path: tests show model calls and file tool effects; successful verified completion is blocked here.
8. **Router reliability?** Retry/fallback/health code exists; default fallback off; standalone router owns fallback in its deployment. Live provider/key rotation not proven.
9. **Browser/desktop control real?** No real backend/bridge found in reviewed crates; fixture tests do not prove host automation.
10. **Sandbox isolation?** Fail-closed behavior appears; actual confinement cannot be proven because profile registration fails before a child launches.
11. **Recording?** Decodable synthetic FFmpeg MP4 path exists; actual desktop recording not implemented in reviewed source.
12. **Desktop UI controls runtime?** Tauri commands reach host client, but default mission lacks execution intent.
13. **VS Code/Blender/Unreal/Unity?** Crates exist; default plugin config only tries Blender; no live app operation proven.
14. **Full regression?** 1713 PASS, 41 FAIL, 9 IGNORED, 210 targets, exit 101; see `test-summary.md`.
15. **Shared failure cause?** Most coding/desktop verification failures share `hard.deny.sandbox_unavailable`; credential-store and plugin cleanup failures are separate clusters.
16. **Top P0?** P0-01 desktop explicit execution; P0-03 AppContainer profile creation; P0-02 credential/live provider acceptance.
17. **Fix order?** P0-01 → P0-03 → P0-02 → real browser/desktop and screen/audio backends → remaining integration/reliability items.

Evidence files: `commands.log`, `test-summary.md`, `failures.md`, `architecture.md`, `feature-matrix.md` in this directory.
