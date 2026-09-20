# SUMMARY_FOR_CHATGPT — WindAgent WP00 Baseline Audit

**Audit ID:** `WP00-AUDIT-M0` · **Baseline:** `eea879a907ae3d9da6d950d2861a6762ac7fcb32` · **Repo:** `D:/code_ca_nhan/WindAgent` · **Branch:** `main` · **Date:** 2026-09-20 (+07).
**Method:** independent source/runtime audit per Product Plan §2 and Appendix A. No production code modified. No git reset/clean/stash/checkout. No paid live model request. No secret key or cookie logged.

---

## 0. Executive summary (read / run / verified / hypothesized / missing)

**Read (full):** `runtime/wind-runtime/Cargo.toml`, `composition/{mod,tooling,chat_commands}.rs`, `control/handler.rs`, `facade/{sessions,agents}.rs`, `apps/host/src/lib.rs`, `apps/host/tests/control_e2e.rs`, `apps/desktop/src/{shell,mission}.rs`, `protocol/wind-protocol/src/control.rs` (method enum), `integrations/capture/src/segments/container.rs`, `integrations/capture/src/encoding/mod.rs`, `integrations/wind-integration-host/src/plugin.rs`, `integrations/wind-integration-browser/src/backend.rs`, plus campaign `manifest.json`, `suite_summary.json`, `test_results.json`, `results_f18.json`. **Read (partial):** `services/router/wind-router/src/production.rs`, `apps/cli/src/commands/{chat,tooling}.rs`, `feature_inventory.csv`, capture `worker/mod.rs`. **Not read:** `apps/supervisor`, `apps/desktop/src/plane.rs`, provider adapter wire internals, `FINAL_REPORT.md`, most `results_f*.json`, `requirements_traceability.csv`.

**Run (all exit 0):** `wind-runtime control_plane` 9 pass; `wind-host control_e2e` 2 pass; `integration_gate` 5 pass; `integration_gate_browser` 2 pass; `integration_gate_desktop` 2 pass; `recording_gates` 5 pass; `wind-capture --lib` 34 pass. Also `cargo metadata` and `cargo tree -p wind-runtime -e normal,build`. Plus offline machine/tool probes and a real local FFmpeg encode/decode.

**Verified:** production dependency graph excludes all integrations (FND-01); control plane has no goal→CodingLoop path (FND-02); host serves one client at a time (FND-03); idempotency key has no payload digest and is in-memory (FND-04); recording is a WSEG byte container with no codec (FND-05); plugin `ensure_running` only flips an enum (FND-06); browser `interact` cannot carry text (FND-07); router rejects duplicate provider instances (FND-08); Meshy/Blender/VS Code are absent (FND-09).

**Hypothesized (not proved):** deeper durable idempotency exists in `wind-session`/`wind-adapters`; supervisor wiring is sound.

**Missing data:** Google RPM/TPM/RPD/billing; xKiro endpoint/catalog/pricing/quota; Meshy credits; Unreal/Unity installs; per-monitor physical capture surface.

**Original tree unchanged:** HEAD still `eea879a`; the same pre-existing user changes remain; no production code touched (`BASELINE.json`).

---

## 1. Baseline and provenance

`git rev-parse HEAD` = `eea879a…` = declared baseline (same commit both directions of ancestry). Working tree has 12 porcelain entries: 8 deleted tracked docs (pre-existing user changes, untouched) and 4 untracked files (plan doc + `.tasks/`, untouched).

**Provenance gap:** the 168-case campaign carries `commit_sha = 219a36595d87756de6fb1951ce852e93ea990dcf`. `git merge-base --is-ancestor 219a365 eea879a` → 0; reverse → 1. So `219a365` is the **parent** of the baseline: the campaign was generated one commit *before* `eea879a`. Its PASS results cannot serve as baseline acceptance and must be re-bound to a fresh SHA.

Workspace = 33 cargo packages. Entrypoints: `wind-cli`, `wind-host`, `wind-supervisor`, `wind-desktop` (a control-plane contract shell only; no Tauri/renderer). Composition root = `runtime/wind-runtime`.

---

## 2. FND-01 — integrations are dev-dependencies only (most important structural fact)

`runtime/wind-runtime/Cargo.toml` places `wind-integration-sdk`, `wind-integration-host`, `wind-integration-browser`, `wind-integration-desktop`, `wind-integration-mcp`, `wind-capture`, `wind-code-intelligence`, `wind-integration-unity`, `wind-integration-unreal`, `wind-integration-research`, `wind-memory`, `wind-skills`, `wind-evolution`, `wind-evaluation`, `wind-supervisor` under **`[dev-dependencies]`**. `cargo tree -p wind-runtime -e normal,build` (515 lines, exit 0) confirms none are in the production graph.

**Consequence:** host and desktop link the runtime, which does not link any integration. No production path can dispatch browser/desktop/capture/MCP/Unreal/Unity/memory/skills/evolution/evaluation work. Those crates are reachable only from `wind-runtime` test targets — explaining why integration gates pass while the desktop app cannot use them. Owner: composition root; WP03.

---

## 3. FND-02 — the desktop/control plane cannot execute a coding goal

- `apps/desktop/src/mission.rs:63` `MissionDraft.create` sends the goal: `client.create_task("new", workspace, Some(goal), key)`.
- `control/handler.rs:117` `task_create` reads only `mode` and `workspace_root`, then calls `sessions.create_for_workspace(...)`. **The `goal` field is read by nobody** (it is only an allowed payload key at `protocol/wind-protocol/src/control.rs:133`).
- `ControlMethod` (`control.rs:58`) = Health, TaskCreate/Get/List/Start/Pause/Resume/Cancel/Snapshot/Subscribe, SettingsGet, GrantsGet, EmergencyStop — **no turn/goal/coding dispatch method**.
- `TaskStart` → `handler.rs:176 task_lifecycle` → `sessions.start` → CREATED→ACTIVE state only.
- The only path running the loop is `facade/agents.rs:213 coding_task` → `tooling.coding.run(...)` (`facade/agents.rs:250`); its non-test callers are CLI-only (`apps/cli/src/commands/chat.rs:483,571`, `tooling.rs:368,393,465`).

**Consequence:** desktop creates/starts a session but can never produce a patch. AC01 fails today. Coding is COURSE's substrate, so M1→M2 is blocked on WP03, not on WP04 UI. Fix: typed goal-submission control method routed to `AgentFacade.coding_task`.

---

## 4. FND-03 — host serializes control clients

`apps/host/src/lib.rs:104` accept loop calls `serve_connection(...)` synchronously; `serve_connection` (line 133) blocks in `recv → respond → send` until the peer disconnects. `control_e2e.rs` tests only sequential connections; there is no two-live-client test.

**Consequence:** while a client holds the pipe open during a long task, a second client's health/cancel cannot be accepted. AC03 is not satisfied. WP03 must add bounded multi-client servicing decoupled from long work — a correctness gap, not tuning.

---

## 5. FND-04 — idempotency lacks payload digest and durability

`control/handler.rs:57`: `cache_key = format!("{}|{}", method, idempotency_key)` — no payload digest. Cache is `Mutex<BTreeMap<String, ControlResponse>>` in-process (`handler.rs:31`), lost on restart. The only coverage (`control_plane.rs::repeated_create_with_same_key_does_not_create_a_second_task`) is same-key/same-payload. `rg -in "digest|conflict" runtime/wind-runtime/src/control` → none.

**Consequence:** same key with a different payload returns the first cached success instead of a conflict (AC02 fails); emergency-stop ordering vs stale cache is untested here. (Deeper durable idempotency in `wind-session` not audited — this finding is scoped to the control layer.) WP03: request digest + conflict + durable store.

---

## 6. FND-05 — recording is a self-defined container, not video

`integrations/capture/src/segments/container.rs`: `MAGIC=b"WSEG"`, 16-byte header (version, codec tag, audio flag, duration_ms, frame_count) + opaque payload; `concat()` concatenates payload bytes; `decode()` validates framing only. `encoding/mod.rs` defines `Codec{H264,H265,Av1}` and `EncoderProbe` (declarative availability/hardware/max dims) but only pure `select_encoder` — no encoder FFI. No WGC/WASAPI/muxer/recorder binary (rg for `wgc|wasapi|ffmpeg|nvenc|MediaFoundation` → none). `worker/mod.rs` drains frames into a `SegmentStore`; tests use `InMemorySegmentStore`. Old `results_f18.json` states fixture data, no GPU/WGC/WASAPI, real soak `NOT_RUN`.

**Consequence:** no real encode/mux; byte-concatenating WSEG payloads does not prove remux correctness, and renaming WSEG to `.mp4` is not a decodable master. M2 COURSE and FILM making-of blocked on WP06.

**De-risking counter-evidence:** FFmpeg 8.1.2 with NVENC is present and a live local test `ffmpeg -f lavfi -i testsrc=size=1920x1080:rate=60 -c:v h264_nvenc` produced a 1080p60 H.264 MP4 (`ffprobe`: 1920x1080, 60/1, nb_frames=180, duration=3.0) that full-file `ffmpeg -f null -` decoded with exit 0. The WP06 encoder path and external decode oracle exist on this machine.

---

## 7. FND-06/07/08/09

- **FND-06 plugin:** `integrations/wind-integration-host/src/plugin.rs:220 ensure_running` only transitions the state enum (`Stopped|Crashed → Running`). No spawn/handshake/watchdog/PID/start-identity/binary-hash. "Running" is bookkeeping. WP03 launcher (AC07).
- **FND-07 browser:** `integrations/wind-integration-browser/src/backend.rs:82 interact(&mut self, selector, action)` has **no content parameter**, so `Type` cannot say what to type. Only `FixtureBrowserBackend` exists (no Playwright/CDP/Edge driver found). `download` synthesizes an `ArtifactRef`; no real receipt/lease. `submit`+`OracleState` exists but assumes a server oracle. WP05.
- **FND-08 router:** `services/router/wind-router/src/production.rs:355` rejects `duplicate provider <provider.provider>` keyed by provider name — one instance set per provider id. Four xKiro models as separate instances are rejected until provider/instance/model/credential/quota identities are separated. `StaticModelCatalog::builtin()` (line 492); `protocol_of` defaults to `openrouter` (line 402). Google/multimodal wire not verified. WP02.
- **FND-09 engines:** `rg -il meshy` and `rg -il blender` (repo-wide, excluding `target`/`.git`) return only the plan doc; `rg -il "vscode|vs code"` returns the plan doc plus one unrelated string in `adapters/.../workspace/mod.rs`. Unreal and Unity exist only as contract+fixture crates (`bridge.rs`/`fixture.rs`), no editor plugin. Meshy/Blender/VS Code are greenfield. WP05/09/10.

---

## 8. Old test-claim audit (168 cases, F01–F26)

From `test_results.json` (168 records, **489 attempts**):

- **Status:** 159 PASS, 9 BLOCKED, **0 FAIL**. `suite_summary.json` claims 100% conclusive pass rate.
- **implementation_status:** 113 IMPLEMENTED, **55 PARTIAL**. Every F18 case (recording, 8) and all of F19/F20/F26 and most of F25 are PARTIAL.
- **execution_environment:** all 168 records tagged `windows-real` — but this reflects the OS the test ran on, not capability maturity. The actual `test_level` distribution is: system-gate 25, integration 84, multiprocess-integration 13, unit 20, contract 6, contract-fixture 6, integration-fixture 6, e2e 8. Many "windows-real" cases are `contract-fixture`.
- **0-test evidence:** **33 of 489 attempts exited 0 with `tests_run=0`** (mis-specified filters), and 9 attempts exited 101 (non-existent targets). Examples: `F03-05 … control_plane -- lifecycle_semantics` (0 tests), `F06-02 … delegation_task_dag -- policy` (0 tests), `F18-08 … recording_gates -- version` (0 tests), `F05-03 … --test task_dag` (exit 101, target is `delegation_task_dag`). Per plan §2.3, exit 0 with 0 tests is not admissible evidence.
- **9 BLOCKED:** F02-05, F03-06, F16-05, F16-06, F17-05, F19-03, F20-03, F26-02, F26-03.
- **Provenance:** all artifacts generated at commit `219a365` (parent of baseline).

**Conclusion:** the campaign is a large *contract/fixture* result set, honestly annotated in places (F18 explicitly says fixture-only), but it cannot be promoted to native/workflow acceptance and is not bound to `eea879a`.

---

## 9. Targeted baseline test evidence (this audit, at `eea879a`)

See `TEST_EVIDENCE.jsonl`. Every command exit 0; counts: 9+2+5+2+2+5+34 = 59 tests, 0 failed, 0 ignored. Classification: control plane + host IPC = `runtime_observed` (but single-client); integration_gate/browser/desktop, recording_gates, capture lib = `fixture_only`. `cargo metadata`/`cargo tree` are static analysis (exit 0, not tests).

Notably, the two control tests and the capture lib tests **confirm the FND gaps by omission**: there is no same-key/different-payload case (FND-04), no two-live-client case (FND-03), and no WGC/WASAPI/encoder case (FND-05).

---

## 10. Machine / provider probe highlights

- Windows 11 build 26200; i7-14650HX (16C/24T); 31.6 GB RAM; ROG Strix G16.
- GPUs: NVIDIA RTX 5060 Laptop (driver 610.74, 8151 MiB) + Intel UHD.
- Display: panel native 2560×1600 (16:10), current effective 2048×1280, DPI 96.
- Disk: C: 36.7 GB free / 337.9 GB; D: 39.1 GB free / 585.9 GB.
- rustc/cargo 1.97.1; git 2.55.0; Python 3.12.10; Node 22.23.1.
- Installed: FFmpeg/ffprobe 8.1.2 (full, NVENC/QSV/AMF + mediafoundation), VS Code 1.137.0, Edge 153.0.4234.32, Blender 4.5. **Not installed:** Unreal Engine, Unity.
- Providers (xKiro/Google/Meshy): all **UNKNOWN** (no account/secret access); no paid live request made; `:free` treated as non-evidence of zero cost.
- `config/` and `.wind/` contain provider/state files; **only names recorded, contents never read**, to avoid secrets.

---

## 11. Native vs fixture matrix (condensed)

| Capability | Implementation | Wired to prod exe | Native-tested | Class |
|---|---|---|---|---|
| CodingLoop goal→patch | yes | CLI only | no | statically_wired(CLI) |
| Control session lifecycle | yes | host/desktop | yes | runtime_observed |
| Multi-client control | no | no | no | statically_wired(single-client) |
| Durable idempotency+digest | partial | no | no | partial |
| Browser backend | fixture | no | no | fixture_only |
| Desktop UIA bridge | fixture | no | no | fixture_only |
| Capture/recording video | framing | no | no | fixture_only |
| Plugin OS process | no | no | no | contract_only |
| Router multi-instance | partial | partial | no | partial |
| Unreal/Unity | fixture | no | no | fixture_only |
| Meshy/Blender/VS Code | absent | no | no | not_found_in_search_scope |

---

## 12. Missing links (path:symbol)

- Goal→execution: `apps/desktop/src/mission.rs:63` (sends goal) ✗ `runtime/wind-runtime/src/control/handler.rs:117` (drops it) ✗ `facade/agents.rs:213` (CLI only).
- Production registration: `runtime/wind-runtime/Cargo.toml:29-47` (dev-deps) ✗ any production use.
- Concurrency: `apps/host/src/lib.rs:104-149` (blocking accept).
- Idempotency: `control/handler.rs:57` (no digest) / `:31` (memory).
- Media: `capture/src/segments/container.rs` (WSEG) ✗ no encoder/muxer.
- Plugin: `wind-integration-host/src/plugin.rs:220` (enum only).
- Browser: `wind-integration-browser/src/backend.rs:82` (no text param).
- Router: `wind-router/src/production.rs:355` (duplicate provider).
- Absent: Meshy/Blender/VS Code crates.

---

## 13. Remaining questions for Khoa / next inputs

1. Google project/model tier, RPM/TPM/RPD, billing policy (needed for WP02 Google role).
2. xKiro endpoint/protocol/catalog/pricing/quota (needed for all paid model roles).
3. Meshy credit and credential reference (unblocks WP09 live).
4. Install/pin Unreal (WP11) and Unity (WP13), or defer those milestones.
5. Confirm capture surface preference (native 2560×1600 vs downscale) before WP06 soak.

---

## 14. Recommended next tasks

1. **WP03-T01 (proposed): typed goal submission on the control plane** → route to `AgentFacade.coding_task`; acceptance AC01 (patch + independent test), negative malformed goal, recovery: kill host after tool effect → resume must not replay. (FND-02; unblocks M1.)
2. **WP03-T02: bounded multi-client host servicing.** (FND-03; AC03.)
3. **WP03-T03: durable idempotency with request digest + conflict.** (FND-04; AC02.)
4. **WP03-T04: production registration of integration host + concrete plugin launcher.** (FND-01/06; AC07.)
5. Then **WP01** foundation (release/trust) and **WP02** provider identity split + capability probes, before any UI (WP04).

No stable promotion; Khoa decides on the exact tested artifact. The audit stops here and hands over the first grounded implementation task. The 168-case campaign must not be reused as any new gate's evidence; re-run baseline gates at `eea879a` (evidence already in `TEST_EVIDENCE.jsonl`).
