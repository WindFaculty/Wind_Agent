# RUNTIME_WIRING — WindAgent @ eea879a

Audit: `WP00-AUDIT-M0` · Baseline `eea879a907ae3d9da6d950d2861a6762ac7fcb32` · Generated 2026-09-20.

Classification vocabulary (from plan §2.3):
`statically_wired` (imported/registered on a production path) · `runtime_observed` (proved by a run on this machine) · `fixture_only` (test/fixture contract, no native backend) · `not_found_in_search_scope` (searched and absent; not a global negative proof).

---

## 1. Workspace shape

33 cargo packages (`cargo metadata --no-deps --locked`, exit 0). Executables/entrypoints:

| App | Path | Role |
|---|---|---|
| `wind-cli` | `apps/cli` | Thin CLI over the runtime facade; **only** place that calls `coding_task` (goal → CodingLoop). |
| `wind-host` | `apps/host` | Standalone host: opens runtime once, serves control named pipe. |
| `wind-supervisor` | `apps/supervisor` | Release/promotion/rollback/health bootstrap. |
| `wind-desktop` | `apps/desktop` | Desktop control-plane **contract shell** (no Tauri/renderer found here). |

Composition root: `runtime/wind-runtime` (`runtime_builder`, `core_modules`, `providers`, `tooling`, `adapters`, `recovery`, `session_commands`, `chat_commands`, `control`).

## 2. Production dependency graph vs integration surface (FND-01)

`runtime/wind-runtime/Cargo.toml`:

- `[dependencies]` (normal): `wind-adapters`, `wind-agent`, `wind-context`, `wind-kernel`, `wind-model`, `wind-platform`, `wind-protocol`, `wind-router`, `wind-security`, `wind-session`, `wind-tooling`, `wind-workspace` + serde/toml/tracing/thiserror.
- `[dev-dependencies]` (NOT production): `wind-fixtures`, `tempfile`, `rusqlite`, and **`wind-integration-sdk`, `wind-integration-host`, `wind-integration-browser`, `wind-integration-desktop`, `wind-integration-mcp`, `wind-capture`, `wind-code-intelligence`, `wind-integration-unity`, `wind-integration-unreal`, `wind-integration-research`, `wind-memory`, `wind-skills`, `wind-evolution`, `wind-evaluation`, `wind-supervisor`**.

`cargo tree -p wind-runtime -e normal,build` (515 lines) confirms the normal/build graph does **not** include any integration/capture/memory/skills/evolution/evaluation crate.

**Missing link:** The host/desktop production executable links the runtime, which does not link the integrations. Therefore no production path from `wind-host`/`wind-desktop` can dispatch browser, desktop, capture, MCP, unreal, unity, memory, skills, evolution or evaluation work. Those crates are reachable only from `wind-runtime` **test** targets. (FND-01 confirmed.)

## 3. Goal → artifact journey (coding)

```
goal text
  ├─ CLI:  wind run "<prompt>"  (apps/cli/src/commands/chat.rs:483)
  │        -> runtime.agents.coding_task(...)                        [facade/agents.rs:213]
  │           -> commands.build/execute(TurnSubmit)  => durable turn + user message
  │           -> tooling.coding.run(turn_id, ws, ...)                [facade/agents.rs:250]
  │              -> CodingLoop: model -> tool -> model, verifier, mutation gate
  │           -> CodingReport { patch/tool effects/verification }
  │
  └─ Desktop/Control: MissionDraft.create -> client.create_task(mode, ws, goal, key)
           -> control handler task_create                          [control/handler.rs:117]
              -> sessions.create_for_workspace(...)  => SESSION ONLY
              (the "goal" payload field is READ BY NOBODY here)     <-- MISSING LINK (FND-02)
           -> task_start -> sessions.start -> CREATED->ACTIVE state only
```

- `SessionFacade` (`facade/sessions.rs`) exposes only `create/start/pause/resume/complete/cancel/fork/archive/show/list/history/snapshot/projection/seed_turn_fixture`. **No submit-goal method.**
- `ControlMethod` (`protocol/wind-protocol/src/control.rs:58`) = `Health, TaskCreate, TaskGet, TaskList, TaskStart, TaskPause, TaskResume, TaskCancel, TaskSnapshot, TaskSubscribe, SettingsGet, GrantsGet, EmergencyStop`. **No turn/coding/goal dispatch method.**
- `ChatCommandHandler::handle` (`chat_commands.rs:219`) `TurnSubmit` creates a durable turn/message and explicitly runs the model *after* the transaction — but nothing on the control path invokes `AgentFacade.chat`/`coding_task`.
- `CodingLoop.run` only called from `facade/agents.rs:250,311` (coding_task / resume_coding), whose only non-test callers are CLI (`apps/cli/src/commands/chat.rs`, `tooling.rs`).

**Conclusion:** goal → worker → tool → verified artifact is `statically_wired` in the **CLI**, but **absent** on the **desktop/control** path. WP03 must add a typed goal-submission control method and route it to `AgentFacade.coding_task` (or equivalent).

## 4. Control plane / host concurrency (FND-03)

`apps/host/src/lib.rs`:

```
loop {
  listener.accept()?;            // synchronous
  serve_connection(&server, connection);   // blocks: while recv() { respond(); send() }
  served += 1;
}
```

- `serve_connection` runs a blocking `recv → respond → send` loop until the peer disconnects.
- Only one connection is serviced at a time. A client holding the pipe open prevents a second client (health/cancel) from being accepted until the first closes.
- `control_e2e.rs` spawns the host with `max_connections` and tests *sequential* connections (`ui_crash_does_not_end_the_task`, `host_restart_changes_the_generation`); no test keeps two live clients.
- **Classification: statically_wired but single-client-only.** WP03 must add bounded multi-client servicing (enqueue/ack decoupled from long-running work).

## 5. Idempotency (FND-04)

`control/handler.rs`:

```
fn cache_key(req) = format!("{}|{}", req.method, req.idempotency_key)   // line 57
cache: Mutex<BTreeMap<String, ControlResponse>>                          // line 31 (in-memory)
```

- Key = `method | idempotency_key`. **No payload digest.** Same key + different payload returns the cached first response instead of a conflict.
- Cache is process-local memory; lost on host restart. `task_create`/lifecycle also pass `idempotency_key` into `sessions.*` (durable layer) — the deeper durable idempotency was *not* fully traced here (`wind_session`/`wind_adapters` not line-audited). Response replay does not re-run side effects within the process.
- `control_plane.rs::repeated_create_with_same_key_does_not_create_a_second_task` covers same-key/idempotent only. No same-key/different-payload test.
- **Classification: partial.** WP03 requires request digest + conflict semantics + durable/restart-safe storage, and stale cache must not bypass emergency stop.

## 6. Recording / capture (FND-05)

- `integrations/capture/src/segments/container.rs`: `MAGIC=b"WSEG"`, 16-byte header (version, codec tag, audio flag, duration_ms, frame_count) + opaque payload. `concat()` = ordered **byte concatenation** of payloads. `decode()` validates framing only. **No H.264/HEVC/AV1 decode/encode.**
- `encoding/mod.rs`: `Codec { H264, H265, Av1 }` + `EncoderProbe` (declarative `available/hardware/max_w/h`) + `select_encoder()` pure logic. **No encoder FFI (NVENC/QSV/AMF/MediaFoundation).**
- `worker/mod.rs`: `CaptureWorker` selects an encoder from probes and drains frames to a `SegmentStore`. Tests use `InMemorySegmentStore`.
- No WGC, WASAPI, GPU texture, muxer (ffmpeg/libav), or a standalone recorder binary anywhere in `integrations/capture` (rg for `wgc|wasapi|ffmpeg|h264_nvenc|MediaFoundation` → none).
- Old `results_f18.json` states explicitly: fixture data, no GPU/WGC/WASAPI; real capture soak `NOT_RUN`.
- **Classification: fixture_only.** This is contract/framing, not a video output pipeline. WP06 owns the native recorder.

## 7. Plugin lifecycle (FND-06)

`integrations/wind-integration-host/src/plugin.rs::ensure_running` (line 220): only flips `entry.state` (`Stopped|Crashed → Running`). No `std::process::Command`, no spawn, no handshake exchange, no watchdog/PID/start-identity, no binary-hash/TOCTOU check. Registration validates a `handshake` struct value that the caller supplies. **Classification: contract only.** WP03 requires a concrete process launcher.

## 8. Browser (FND-07)

`integrations/wind-integration-browser/src/backend.rs`:

```
enum InteractAction { Click, Focus, Type, Submit }
fn interact(&mut self, selector: &Selector, action: InteractAction) -> Result<Observation, _>  // NO text param
fn download(&mut self, url: &str, dest: &str) -> Result<ArtifactRef, _>
fn submit(&mut self, form_selector, fields, external_operation_id) -> Result<(), _>
fn oracle(&self, external_operation_id) -> OracleState
```

- `Type` carries **no text** — cannot express what to type.
- Only a `FixtureBrowserBackend` exists; no Playwright/CDP/Edge driver (rg for `playwright|chromium|cdp|reqwest` → only a doc comment).
- `download` returns a generated `ArtifactRef` in the fixture; there is no policy/lease/receipt handling of a real file effect.
- `submit` + `OracleState {Unknown|Committed|Absent}` model is present but depends on a server oracle that real sites may not provide.
- **Classification: contract only.** WP05 owns the real backend and the `Type`-content / download-receipt contract fix.

## 9. Desktop bridge (FND-01 / WP05)

`integrations/wind-integration-desktop/src/bridge.rs` defines `DesktopBridge { status, attach, observe, focus, set_text, save_artifact, reopen_and_verify, click_coordinates }`. Only `FixtureDesktopBridge` implements it; **no UI Automation COM backend** (rg for `uiautomation|IUIAutomation|CoCreate|windows::` → none). `set_text` exists on the bridge (unlike browser), but it is unbacked at runtime. **Classification: contract only.**

## 10. Router / provider (FND-08)

`services/router/wind-router/src/production.rs`:

- `validate_config`: rejects `duplicate provider <name>` keyed by `provider.provider` (line 355) — i.e. **one instance set per provider id**. Declaring several xKiro models as separate provider instances with the same `provider` string is rejected.
- Static catalog via `StaticModelCatalog::builtin()` (line 492). `protocol_of` defaults to `openrouter`.
- Corroborates plan §2.2 FND-08: to run multiple models on one provider (xKiro), the provider/instance/model/credential/quota identity must be separated. Google/multimodal wire not verified here.
- **Classification: partial.** WP02 owns provider identity split + capability probes.

## 11. Engine integrations (FND-09)

- `integrations/wind-integration-unreal` and `.../unity` contain `adapter.rs`, `bridge.rs`, `error.rs`, `fixture.rs`, `resource.rs`, `version.rs` — same **contract + fixture** pattern; no editor plugin/script package.
- `rg -il meshy` → only the plan doc. `rg -il blender` → only the plan doc. `rg -il "vscode|vs code"` → plan doc + one unrelated test string in `adapters/.../workspace/mod.rs`. **No Meshy, Blender, or VS Code integration exists at eea879a.** (searched scope: whole repo excluding `target`/`.git`).
- **Classification: not_found_in_search_scope.** WP09/WP10/WP05 create these.

## 12. Summary table

| Capability | Declared | Implemented | Wired to production exe | Native-tested | Classification |
|---|---|---|---|---|---|
| CodingLoop (goal→patch) | yes | yes | CLI only (not control) | no (offline model) | statically_wired (CLI) |
| Control plane (session lifecycle) | yes | yes | host/desktop | yes | runtime_observed |
| Multi-client control | yes | no | no | no | statically_wired (single-client) |
| Durable idempotency+digest | partial | no | no | no | partial |
| Browser backend | yes | fixture | no | no | fixture_only |
| Desktop UIA bridge | yes | fixture | no | no | fixture_only |
| Capture/recording video | yes | framing | no | no | fixture_only |
| Plugin OS process | yes | no | no | no | contract only |
| Router multi-instance/provider | partial | partial | n/a | no | partial |
| Unreal/Unity | yes | fixture | no | no | fixture_only |
| Meshy/Blender/VS Code | plan only | no | no | no | not_found_in_search_scope |

## 13. Uncertainty / not fully traced

- Deeper durable idempotency in `wind-session`/`wind-adapters` not line-audited (only the control-layer cache was proved).
- `apps/supervisor`, `apps/desktop/src/plane.rs`, `apps/cli/src/lib.rs` referenced but not line-traced.
- Provider adapters (OpenRouter/Scripted/Google) wire semantics not fully read; only `production.rs` validation seen.
- All conclusions are scoped to what was read; absence claims are search-scope-limited, not global proofs.
