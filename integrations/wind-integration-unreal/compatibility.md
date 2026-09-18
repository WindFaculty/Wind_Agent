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

Runtime limits are recorded per operation in `BridgeDecision.runtime_limit`
(e.g. editor-only APIs do not run in a packaged game; viewport capture needs a
rendering RHI).
