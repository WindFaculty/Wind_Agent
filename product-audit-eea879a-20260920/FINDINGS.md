# FINDINGS — WindAgent @ eea879a

Audit `WP00-AUDIT-M0`. Each finding records: observed fact (with path:symbol), inference, reproduction, impact on COURSE/FILM, and owner. No PASS from fixtures is promoted to "runs for real".

Severity scale: **Critical** (blocks M1 coding), **High** (blocks a workflow gate), **Medium** (contract correctness), **Low** (hygiene/observability).

---

## FND-01 — Product wiring not proven: integrations are dev-dependencies only
- **Severity:** Critical
- **Observed fact:** `runtime/wind-runtime/Cargo.toml:29-47` lists `wind-integration-sdk`, `wind-integration-host`, `wind-integration-browser`, `wind-integration-desktop`, `wind-integration-mcp`, `wind-capture`, `wind-code-intelligence`, `wind-integration-unity`, `wind-integration-unreal`, `wind-integration-research`, `wind-memory`, `wind-skills`, `wind-evolution`, `wind-evaluation`, `wind-supervisor` under `[dev-dependencies]`, not `[dependencies]`. `cargo tree -p wind-runtime -e normal,build` (exit 0, 515 lines) shows none of these crates in the production graph.
- **Inference:** no production executable (`wind-host`, `wind-desktop`, `wind-supervisor`) can dispatch browser/desktop/capture/MCP/unreal/unity/memory/skills/evolution/evaluation work. Those capabilities are reachable only from `wind-runtime` test targets.
- **Repro:** `cargo metadata --format-version 1 --no-deps --locked`; `cargo tree -p wind-runtime -e normal,build --locked`.
- **Impact:** COURSE (recording/VS Code) and FILM (Blender/Unreal) have **no production dispatch path**. M1/M2/M4 blocked until production registration exists.
- **Owner:** `runtime/wind-runtime` composition root (+ integration host). WP03.

## FND-02 — Task control cannot submit a goal into the coding loop
- **Severity:** Critical
- **Observed fact:**
  - `control/handler.rs:117 task_create` reads only `mode` and `workspace_root`; the `goal` payload (declared valid in `protocol/wind-protocol/src/control.rs:133`) is never read. It calls `sessions.create_for_workspace(...)` → session only.
  - `ControlMethod` (control.rs:58) has no turn/goal/coding dispatch method. `task_lifecycle` (`handler.rs:176`) maps TaskStart → `sessions.start` → CREATED→ACTIVE state only.
  - `facade/agents.rs:213 coding_task` is the only path that runs `tooling.coding.run` (CodingLoop). Non-test callers are CLI-only: `apps/cli/src/commands/chat.rs:483,571`, `apps/cli/src/commands/tooling.rs:368,393,465`.
  - `apps/desktop/src/mission.rs:63-77` sends `goal` to `create_task`, so the desktop goal is silently dropped at the handler.
- **Inference:** AC01 ("app enters a real coding goal → patch + independent test") fails today: desktop control can only create/start a session, never execute a coding turn.
- **Repro:** open `handler.rs:117-142`; `rg -n "coding_task" -g "*.rs"` shows CLI-only callers; `rg -n "ControlMethod::" protocol/wind-protocol/src/control.rs`.
- **Impact:** blocks M1 (coding desktop) and therefore COURSE (coding is COURSE's substrate) and FILM orchestration. WP03 must add a typed goal-submission control method routed to `AgentFacade.coding_task`.
- **Owner:** `runtime/wind-runtime/src/control` + `protocol/wind-protocol`. WP03.

## FND-03 — Host serves one control client at a time (blocking accept)
- **Severity:** High
- **Observed fact:** `apps/host/src/lib.rs:104-129` accept loop calls `serve_connection(&server, connection)` synchronously; `serve_connection` (line 133-149) blocks in `recv → respond → send` until the peer disconnects. `control_e2e.rs` only exercises sequential connections; no two-live-client test.
- **Inference:** a client holding the pipe open prevents a second client (health/cancel) from being accepted. AC03 violates its SLO under a long-running task.
- **Repro:** read host lib; run `cargo test -p wind-host --test control_e2e` (2 pass, both sequential).
- **Impact:** pause/cancel/health responsiveness (COURSE recording control, FILM render control) unreliable while a task runs. WP03: bounded multi-client servicing, decouple ack from long work.
- **Owner:** `apps/host`. WP03.

## FND-04 — Control idempotency lacks payload digest and durability
- **Severity:** High
- **Observed fact:** `control/handler.rs:57` `cache_key = method|idempotency_key` (no payload digest). Cache is `Mutex<BTreeMap<String, ControlResponse>>` in-process (line 31), lost on restart. `control_plane.rs::repeated_create_with_same_key_does_not_create_a_second_task` covers only same-key/same-payload. No same-key/different-payload test.
- **Inference:** same key with a different payload returns the first cached response instead of a conflict — AC02 fails. Restart drops the cache; emergency-stop ordering vs stale cache is untested at the control layer. (A deeper durable idempotency in `wind-session` was not line-audited; this finding is scoped to the control layer.)
- **Repro:** read `handler.rs:57-78,349-385`; `rg -in "digest|conflict" runtime/wind-runtime/src/control` → none.
- **Impact:** risk of wrong cached success for a different request; media/asset side-effects must not replay. WP03: request digest + conflict + durable store.
- **Owner:** `runtime/wind-runtime/src/control`. WP03.

## FND-05 — Recording is a self-defined framing container, not a video output
- **Severity:** High
- **Observed fact:** `integrations/capture/src/segments/container.rs` uses `MAGIC=b"WSEG"`; `encode/decode` handle a 16-byte header + opaque payload; `concat()` concatenates payload bytes. `encoding/mod.rs` has `Codec{H264,H265,Av1}` and `EncoderProbe` but only pure selection logic; no encoder FFI. No WGC/WASAPI/muxer/recorder binary (rg over `integrations/capture` for `wgc|wasapi|ffmpeg|nvenc|MediaFoundation` → none). Old `results_f18.json` states fixture/InMemorySegmentStore and real soak `NOT_RUN`.
- **Inference:** there is no real H.264/HEVC/AV1 encode/mux; `concat` byte-joining does not prove remux correctness. Renaming WSEG to `.mp4` would not be a decodable master.
- **Repro:** read container.rs and encoding/mod.rs; `cargo test -p wind-capture --lib --locked` (34 pass, all framing/model).
- **Impact:** blocks M2 (COURSE 1080p60) and the recorder used by FILM making-of. WP06 owns WGC→encoder→muxer→persistent store + FFmpeg decode verification.
- **Owner:** `integrations/capture`. WP06.

## FND-06 — Plugin lifecycle has no OS process spawn
- **Severity:** High
- **Observed fact:** `integrations/wind-integration-host/src/plugin.rs:220 ensure_running` only transitions the state enum (`Stopped|Crashed → Running`). No `std::process::Command`, spawn, handshake exchange, watchdog, PID/start-identity, binary-hash/TOCTOU verification. Registration checks a caller-supplied handshake value.
- **Inference:** "plugin running" is a bookkeeping flag; no external bridge process is actually launched, so AC07 (version/hash mismatch/crash) cannot be satisfied for real.
- **Repro:** read plugin.rs:200-259; `rg -in "spawn|Command::new|watchdog" integrations/wind-integration-host/src/plugin.rs` → none.
- **Impact:** blocks M2/M4 app bridges (VS Code, Edge, Blender, Unreal). WP03 concrete launcher.
- **Owner:** `integrations/wind-integration-host`. WP03.

## FND-07 — Browser interact cannot carry text; download has no receipt semantics
- **Severity:** High
- **Observed fact:** `integrations/wind-integration-browser/src/backend.rs:82` `interact(&mut self, selector, action)` has no content parameter; `InteractAction::Type` therefore cannot express what to type. Only `FixtureBrowserBackend` exists (no Playwright/CDP; rg finds only a doc comment). `download` returns a synthesized `ArtifactRef` in the fixture; no policy/lease/receipt for a real file write. `submit` + `OracleState` exist but assume a server oracle real sites may not offer.
- **Inference:** AC08/AC10/AC11 and any type/download workflow cannot run against Edge for real.
- **Repro:** read backend.rs; `rg -in "playwright|chromium|cdp" integrations/wind-integration-browser` → doc comment only.
- **Impact:** blocks M2 COURSE browser steps; affects FILM research. WP05.
- **Owner:** `integrations/wind-integration-browser`. WP05.

## FND-08 — Router rejects multiple instances of one provider (xKiro multi-model)
- **Severity:** Medium
- **Observed fact:** `services/router/wind-router/src/production.rs:355` rejects `duplicate provider <provider.provider>` keyed by the provider name — one instance set per provider id. Static catalog via `StaticModelCatalog::builtin()` (line 492); `protocol_of` defaults to `openrouter` (line 402).
- **Inference:** declaring several models on the same provider (e.g. 4 xKiro models) as separate instances is rejected; provider/instance/model/credential/quota identities must be separated first. Google/multimodal wire semantics not verified here.
- **Repro:** read production.rs:330-409; `rg -n "duplicate provider" services/router/wind-router/src/production.rs`.
- **Impact:** blocks M1/M2 role-model routing (deepseek/glm/qwen). WP02.
- **Owner:** `services/router/wind-router`. WP02.

## FND-09 — Meshy / Blender / VS Code bridges do not exist yet
- **Severity:** Medium
- **Observed fact:** `rg -il meshy` and `rg -il blender` (repo-wide, excluding `target`/`.git`) return only the plan document. `rg -il "vscode|vs code"` returns the plan document plus one unrelated string in `adapters/wind-adapters/src/intelligence/workspace/mod.rs`. No `wind-integration-meshy`, no `wind-integration-blender`, no `wind-integration-vscode` crate. Unreal/Unity exist as contract+fixture crates only (`bridge.rs`/`fixture.rs`), with no editor plugin package.
- **Inference:** Meshy/Blender/VS Code are genuinely new integrations (PROPOSED), not extensions of existing ones. (Search-scope-limited: a global negative is not claimed.)
- **Repro:** the three `rg -il` commands above.
- **Impact:** blocks M4 FILM (Meshy/Blender) and M2 COURSE VS Code bridge. WP05 (VS Code), WP09 (Meshy), WP10 (Blender).
- **Owner:** new integration crates under `integrations/`. WP05/09/10.

---

## Cross-cutting notes

- **Provenance gap:** the 168-case campaign (`suite_summary.json`, `manifest.json`) was generated at commit `219a365`, the **parent** of the frozen baseline `eea879a` (`git merge-base --is-ancestor 219a365 eea879a` → 0; reverse → 1). Old evidence is not bound to the baseline SHA.
- **Fixture promotion risk:** all 168 records are tagged `execution_environment: windows-real` even when the *test* is `contract-fixture`/`integration-fixture`; the environment name reflects the OS the test ran on, not the maturity of the capability under test. 55/168 cases are `implementation_status: PARTIAL`.
- **0-test evidence:** 33/489 attempts exited 0 with `tests_run: 0` (mis-specified filters), and 9 attempts exited 101 (non-existent test targets). Exit 0 with 0 tests is not admissible evidence (plan §2.3).
