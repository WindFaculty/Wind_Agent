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
| Real Unity editor, real license/GPU | Unity 2021.3.42f1 | NOT_RUN | target-hardware evidence pending |

Supported-operation probe rules: `unity.run_tests` needs Unity >= 2021.3 and
`unity.build` needs >= 2020.1; older engines report a capability gap.
