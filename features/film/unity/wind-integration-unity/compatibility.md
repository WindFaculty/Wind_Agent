# wind-integration-unity compatibility

`CONTRACT` means the behaviour is proven against the deterministic fixture; a
real editor/GPU/license run is still required before advertising it.

| Area | Backend | State | Evidence |
|---|---|---|---|
| Engine version probe / support matrix | fixture engine | CONTRACT | `src/version.rs` |
| C# bridge command queue + external operation id | in-process fixture | CONTRACT | `src/bridge.rs`, `src/fixture.rs` |
| Domain reload resolve/reconcile | fixture generation counter | CONTRACT | `src/adapter.rs`, `src/fixture.rs` |
| Scene inspect / asset enumeration | fixture scene/asset store | CONTRACT | `src/fixture.rs` |
| Serialized property change from a checkpoint | fixture scene store | CONTRACT | `src/resource.rs`, `src/fixture.rs` |
| Run tests / build / screenshot | fixture pipeline | CONTRACT | `src/fixture.rs` |
| Hub/editor discovery + version lock + batchmode | host probe / mock editor | CONTRACT | `src/discovery.rs` |
| Blender/Meshy asset ingest + deterministic `.meta` GUID | real files on disk | CONTRACT | `src/ingest.rs` |
| Scene hierarchy mutation + checkpoint/rollback | in-process hierarchy | CONTRACT | `src/scene.rs` |
| `UnityProjectManifest` inventory (no duplicate GUID) | in-process inventory | CONTRACT | `src/manifest.rs` |
| C# compile error / Test Runner failure parsing | parser over batchmode output (chưa chạy editor thật) | CONTRACT | `src/diagnostics.rs` |
| Real Unity editor, real license/GPU | Unity 2021.3.42f1 | NOT_RUN | target-hardware evidence pending |

`2021.3.42f1` là version fixture trong crate; chưa có bằng chứng một lần chạy
editor Unity thật trên repo này, nên dòng trên là `NOT_RUN`.

Supported-operation probe rules: `unity.run_tests` needs Unity >= 2021.3 and
`unity.build` needs >= 2020.1; older engines report a capability gap (`src/version.rs`).
WP13 requires an editor >= 2021.3 (`src/discovery.rs`, `MINIMUM_VERSION_LABEL`);
a machine with only Unity Hub is reported as `UnityDiscovery::HubOnly` and the
headless contract runs on the deterministic fixture, printing `[WP13][BLOCKED_EXTERNAL]`.
