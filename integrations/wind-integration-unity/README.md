# wind-integration-unity

WA07 Unity vertical slice. A Rust connector talks to a C# editor extension over
the `bridge` contract; the crate owns the engine probe, resource identity/lease,
domain-reload recovery and the SDK adapter.

## IF YOU NEED TO CHANGE

| Area | Path |
|---|---|
| Engine version probe / supported-operation matrix | `src/version.rs` |
| C# bridge command/queue contract and domain reload | `src/bridge.rs` |
| Writer lease, binary asset lock, checkpoint/revision | `src/resource.rs` |
| SDK adapter over the bridge (`unity.*`) | `src/adapter.rs` |
| Deterministic editor fixture + oracle | `src/fixture.rs` |
| Acceptance gates WA07-T01/T03/T05 | `tests/system/engine_recovery/gates.rs` |

## Invariants

- an operation that is not probed for the pinned version is a capability gap,
  never a guessed API call or a fake success;
- the external operation id is recorded before the effect; a domain reload
  yields `RECONCILE`, never a blind replay;
- one writer lease owns a project/editor, a binary asset is locked while
  mutated and never text-merged, and a stale revision is refused.

See `compatibility.md` and `manifest.toml`. The oracle is the serialized
scene/asset state, not a screenshot.
