# wind-integration-unreal compatibility

`CONTRACT` means the behaviour is proven against the deterministic fixture; a
real editor/GPU run is still required before advertising it.

| Operation | Bridge | State | Evidence |
|---|---|---|---|
| `unreal.inspect_world` | Remote Control (>= 4.27) | CONTRACT | `src/version.rs`, `src/fixture.rs` |
| `unreal.list_assets` | Editor Scripting (>= 4.26) | CONTRACT | `src/version.rs` |
| `unreal.set_property` | Editor Scripting (>= 4.26) | CONTRACT | `src/resource.rs` |
| `unreal.import_asset` | Editor Scripting (>= 4.26) | CONTRACT | `src/fixture.rs` |
| `unreal.validate` | Native Plugin (>= 5.0) | CONTRACT | `src/version.rs` |
| `unreal.capture_viewport` | Remote Control (>= 4.27) | CONTRACT | `src/fixture.rs` |
| Real Unreal editor (5.3.2) + rendering RHI | target engine | NOT_RUN | target-hardware evidence pending |

## WP11 cinematic/FILM pipeline

`ENGINE` means the real 5.8.2 install on the reference machine is probed and
locked; `CONTRACT` means the behaviour is proven against the deterministic
fixture; a real MRQ render is still required for pixel evidence.

| Capability | State | Evidence |
|---|---|---|
| Engine discovery + `Build.version` probe + 5.8.x lock | ENGINE | `src/discovery.rs`, `tests/system/wp11_unreal_cinematic.rs` |
| Headless `UnrealEditor-Cmd.exe` command + fallback runner | CONTRACT | `src/discovery.rs`, `src/render.rs` |
| Blender WP10 / Meshy WP09 manifest ingest + integrity | CONTRACT | `src/ingest.rs` |
| Pinned, immutable `LevelSequenceRevision` | CONTRACT | `src/sequence.rs` |
| AC21 missing-frame render resume (zero asset recreation) | CONTRACT | `src/render.rs` |
| Per-shot dirty rebuild + FFmpeg master + decode oracle | ENGINE (FFmpeg) | `src/timeline.rs` |

Runtime limits are recorded per operation in `BridgeDecision.runtime_limit`
(e.g. editor-only APIs do not run in a packaged game; viewport capture needs a
rendering RHI). Headless MRQ requires `-nullrhi` on a machine with no GPU, which
disables some screen-space/post-process effects; the pilot records the preset it
used rather than silently changing it.
