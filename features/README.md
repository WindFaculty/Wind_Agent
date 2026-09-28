# features — user-facing vertical features

Capability `features`, root `features/` (`features/CAPABILITY.toml`): the nine
integration crates that turn a user-facing capability (an editor, a browser, the
desktop, the screen, a research question, a 3D pipeline) into explicit, gated
actions. Each crate owns the **contract** of that action: it declares a
bridge/backend port for the real effect, ships a deterministic fixture behind
that port, and is reached only through the integration SDK. No feature crate
owns application business logic, persistence rows or the agent loop — they
return a receipt or a structured negative outcome and let `runtime` decide what
happens next.

```text
integrations/{sdk,host,mcp}    the generic framework: SDK, plugin lifecycle, MCP
features/<vertical>/…          the concrete verticals that plug into it
```

`features/coding/` is **not** part of this capability. It is a second capability
(`intelligence`, `features/coding/CAPABILITY.toml`) whose root sits inside this
tree; the split and the reason for it are documented in
[`ARCHITECTURE.md`](ARCHITECTURE.md) and, for the domain side, in
[`coding/ARCHITECTURE.md`](coding/ARCHITECTURE.md).

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| Capability manifest (crates, entrypoints, declared ownership) | `features/CAPABILITY.toml` |
| VS Code bridge: command allowlist, buffer revision conflict | `features/coding/wind-integration-vscode/src/bridge.rs` |
| VS Code presentation worktree / step rehearsal | `features/coding/wind-integration-vscode/src/presentation.rs` |
| VS Code `vscode.*` tools and dispatch | `features/coding/wind-integration-vscode/src/adapter.rs` |
| VS Code deterministic fixture editor | `features/coding/wind-integration-vscode/src/fixture.rs` |
| Browser backend port, selectors, submit oracle | `features/browser/wind-integration-browser/src/backend.rs` |
| Browser edge profile ownership / session survival | `features/browser/wind-integration-browser/src/profile.rs` |
| Browser lost-submit reconciliation | `features/browser/wind-integration-browser/src/reconcile.rs` |
| Download path scope, policy and receipt | `features/browser/wind-integration-browser/src/download.rs` |
| Untrusted page text, secret redaction, trust | `features/browser/wind-integration-browser/src/security.rs` |
| Browser `browser.*` tools and dispatch | `features/browser/wind-integration-browser/src/adapter.rs` |
| Desktop bridge port, window identity, freshness | `features/desktop-control/wind-integration-desktop/src/bridge.rs` |
| Single interaction lease and takeover | `features/desktop-control/wind-integration-desktop/src/lease.rs` |
| Guarded coordinate fallback | `features/desktop-control/wind-integration-desktop/src/fallback.rs` |
| Desktop `desktop.*` tools and dispatch | `features/desktop-control/wind-integration-desktop/src/adapter.rs` |
| Recording state machine, targets, control receipts | `features/recording/wind-capture/src/control/recording.rs` |
| Encoder probe and bounded encoder selection | `features/recording/wind-capture/src/encoding/mod.rs` |
| Segment ledger, staging, atomic publish | `features/recording/wind-capture/src/segments/mod.rs` |
| Crash recovery reconciliation for segments | `features/recording/wind-capture/src/segments/recovery.rs` |
| Native media path (real H.264/MP4 via pinned FFmpeg — codec and container are real, the source is not) | `features/recording/wind-capture/src/native/mod.rs` |
| Research source records, provenance and snapshot hash | `features/research/wind-integration-research/src/source.rs` |
| Normalization lineage and unit conversion | `features/research/wind-integration-research/src/normalize.rs` |
| Claim model (fact/estimate/inference/unknown) | `features/research/wind-integration-research/src/claim.rs` |
| Report verifier, severity, action permission | `features/research/wind-integration-research/src/report.rs` |
| Unity engine version probe / operation matrix | `features/film/unity/wind-integration-unity/src/version.rs` |
| Unity C# bridge contract and domain reload | `features/film/unity/wind-integration-unity/src/bridge.rs` |
| Unity writer lease, asset lock, checkpoint/revision | `features/film/unity/wind-integration-unity/src/resource.rs` |
| Unreal bridge-selection spike and version limits | `features/film/unreal/wind-integration-unreal/src/version.rs` |
| Unreal shot/cut sequence, pinned Level Sequence revisions | `features/film/unreal/wind-integration-unreal/src/sequence.rs` |
| Unreal MRQ frame export and missing-frame resume | `features/film/unreal/wind-integration-unreal/src/render.rs` |
| Blender discovery, 4.5.x version lock, headless run | `features/film/blender/wind-integration-blender/src/discovery.rs` |
| Blender headless `bpy` scripting and result parsing | `features/film/blender/wind-integration-blender/src/scripting.rs` |
| Blender effect support matrix | `features/film/blender/wind-integration-blender/src/effects.rs` |
| Blender per-`.blend` lock, checkpoint, rollback | `features/film/blender/wind-integration-blender/src/operations.rs` |
| Meshy task lifecycle and external-id persistence | `features/film/meshy/wind-integration-meshy/src/task.rs` |
| Meshy HTTP transport behind the port | `features/film/meshy/wind-integration-meshy/src/transport.rs` |
| Meshy credit ledger (separate from token budget) | `features/film/meshy/wind-integration-meshy/src/budget.rs` |
| Meshy asset manifest, sha256, rights/revision history | `features/film/meshy/wind-integration-meshy/src/manifest.rs` |
| Code-intelligence domain (separate capability `intelligence`) | `features/coding/README.md` |
| Code-intelligence authority and invariants | `features/coding/ARCHITECTURE.md` |
| Integration SDK / host / MCP the crates plug into | `integrations/` |
| Composition root that wires the features into a runtime | `runtime/wind-runtime/` |
| Integration acceptance gates (WA05 browser/desktop) | `tests/system/integration_gate/` |
| Recording acceptance gates (WA06) | `tests/system/recording/gates.rs` |
| Research + engine recovery gates (WA07) | `tests/system/engine_recovery/gates.rs` |
| Film pipeline gates (WP09/WP10/WP11/WP13) | `tests/system/wp09_meshy_asset.rs` |

The recording row owns the encode, staging, atomic-publish and export path only.
It does not record your screen: `FFmpegTool::encode_motion_clip`
(`features/recording/wind-capture/src/media/mod.rs`) builds its source from
FFmpeg's own `testsrc2` pattern plus a `sine` tone, and `NativeRecorder::record_segment`
passes no frame to it, so the bytes are genuine H.264/MP4 but the *content* is a
test card. No screen or microphone device is opened anywhere in the crate — see
its `compatibility.md`, which marks WGC and WASAPI `CONTRACT`.

## Ownership

- A feature crate owns **the contract**, not the effect. The real backend (a
  browser, UI Automation, the Windows Graphics Capture API, an editor, the
  Meshy HTTP API) is reached through a port; CI drives the deterministic
  fixture behind the same port.
- A missing backend is a **capability gap**, never a guessed API call and never
  a fake success. `wind-integration-browser` and `wind-integration-desktop` say
  so explicitly in their compatibility matrices.
- No feature crate owns a database table (`owned_tables` is empty). Artifact
  *metadata* and workspace authority belong to `wind-workspace` /
  `wind-adapters`; a feature crate hands back a path, a hash and a receipt, and
  keeps only its own scratch state local (`wind-capture` writes its own
  segments, but still owns no table).
- Failures are typed, not free-form: `ResearchError`, `BlenderError`,
  `MeshyError`, `CaptureError`, `VscodeError`, `BridgeError` — each crate has
  its own error type, so the verifier can reason about a negative outcome
  without parsing prose.
- External effects are recorded **before** they happen (operation id, request
  id, lease), so a crash or a lost response reconciles instead of replaying.

## Test

```text
cargo test -p wind-integration-vscode -p wind-integration-browser -p wind-integration-desktop -p wind-capture --locked
cargo test -p wind-integration-research -p wind-integration-unity -p wind-integration-unreal -p wind-integration-blender -p wind-integration-meshy --locked
cargo test -p wind-runtime --features system-gates --test integration_gate_browser --test integration_gate_desktop --test integration_gate_mcp --locked
cargo test -p wind-runtime --features system-gates --test recording_gates --locked
cargo test -p wind-runtime --features system-gates --test engine_recovery --locked
```

The `--features system-gates` targets live in `tests/system/` and are wired as
`[[test]]` targets of `wind-runtime`; without the feature cargo silently skips
them, so a green run of the first two lines is not evidence that the acceptance
gates ran. See [`CAPABILITY.toml`](CAPABILITY.toml) for the authoritative list.
