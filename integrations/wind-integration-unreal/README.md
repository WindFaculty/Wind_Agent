# wind-integration-unreal

WA07 Unreal vertical slice. A bridge-selection spike records, per operation,
whether Remote Control, Editor Scripting or the native plugin is used and under
which version/runtime limits. Crash recovery reconciles by external operation id.

## IF YOU NEED TO CHANGE

| Area | Path |
|---|---|
| Bridge-selection spike + version/runtime limits | `src/version.rs` |
| Editor bridge contract and crash/reconnect tracking | `src/bridge.rs` |
| Binary asset checkpoints + semantic diff | `src/resource.rs` |
| SDK adapter over the bridge (`unreal.*`) | `src/adapter.rs` |
| Deterministic editor fixture + project oracle | `src/fixture.rs` |
| Acceptance gates WA07-T02/T05 | `tests/system/engine_recovery/gates.rs` |

## Invariants

- each operation has a recorded bridge choice with a reason and a minimum
  engine version; an uncovered operation is a capability gap;
- a crash after a committed effect yields `RECONCILE`, and reopening the project
  is the oracle — the import is never blindly replayed;
- binary assets carry a checkpoint and a semantic diff, never a byte merge.

See `compatibility.md` and `manifest.toml`.
