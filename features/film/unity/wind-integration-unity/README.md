# wind-integration-unity

WA07 Unity vertical slice + WP13 Unity native slice. A Rust connector talks to a
C# editor extension over the `bridge` contract; the crate owns the engine probe,
resource identity/lease, domain-reload recovery, the SDK adapter, Hub/editor
discovery, asset ingest with deterministic `.meta` GUIDs, scene mutation and
structured negative outcomes.

## IF YOU NEED TO CHANGE

| Area | Path |
|---|---|
| Engine version probe / supported-operation matrix | `src/version.rs` |
| C# bridge command/queue contract and domain reload | `src/bridge.rs` |
| Writer lease, binary asset lock, checkpoint/revision | `src/resource.rs` |
| SDK adapter over the bridge (`unity.*`) | `src/adapter.rs` |
| Deterministic editor fixture + oracle | `src/fixture.rs` |
| Hub/editor discovery, version lock, batchmode + runner | `src/discovery.rs` |
| Blender/Meshy ingest and deterministic `.meta` GUIDs | `src/ingest.rs` |
| Scene hierarchy, property mutation, checkpoint/rollback | `src/scene.rs` |
| `UnityProjectManifest` asset/scene inventory | `src/manifest.rs` |
| C# compile errors and Test Runner failures | `src/diagnostics.rs` |
| Acceptance gates WA07-T01/T03/T05 | `tests/system/engine_recovery/gates.rs` |
| Acceptance gates WP13-T01..T05 | `tests/system/wp13_unity_slice.rs` |

## Invariants

- an operation that is not probed for the pinned version is a capability gap,
  never a guessed API call or a fake success;
- the external operation id is recorded before the effect; a domain reload
  yields `RECONCILE`, never a blind replay;
- one writer lease owns a project/editor, a binary asset is locked while
  mutated and never text-merged, and a stale revision is refused;
- a `.meta` GUID is derived from the asset's SHA-256 content hash and is
  preserved verbatim on re-import, so a reload never duplicates an asset;
- a machine with only Unity Hub prints `[WP13][BLOCKED_EXTERNAL]` and falls
  back to the deterministic runner — never a fake pass.

See `compatibility.md` and `manifest.toml`. The oracle is the serialized
scene/asset state, not a screenshot.
