# wind-integration-unreal

WA07 Unreal vertical slice plus the WP11 cinematic/FILM pipeline. A
bridge-selection spike records, per operation, whether Remote Control, Editor
Scripting or the native plugin is used and under which version/runtime limits.
Crash recovery reconciles by external operation id. WP11 turns an approved brief
into a real shot render: engine discovery, Blender/Meshy asset ingest, pinned
Level Sequence revisions, Movie Render Queue frame export with AC21 resume,
per-shot dirty rebuild and an FFmpeg-remuxed master.

## IF YOU NEED TO CHANGE

| Area | Path |
|---|---|
| Bridge-selection spike + version/runtime limits | `src/version.rs` |
| Editor bridge contract and crash/reconnect tracking | `src/bridge.rs` |
| Binary asset checkpoints + semantic diff | `src/resource.rs` |
| SDK adapter over the bridge (`unreal.*`) | `src/adapter.rs` |
| Engine discovery + 5.8 lock + headless runner | `src/discovery.rs` |
| Blend/Meshy manifest ingest into `/Game/Cinematics/Shots` | `src/ingest.rs` |
| Shots, camera cuts, pinned Level Sequence revisions | `src/sequence.rs` |
| MRQ frame export + AC21 missing-frame resume | `src/render.rs` |
| Per-shot dirty rebuild + FFmpeg master export | `src/timeline.rs` |
| `UnrealSceneManifest` + SHA-256 provenance | `src/manifest.rs` |
| SHA-256 helpers for manifest/sequence identity | `src/checksum.rs` |
| Deterministic editor fixture + project oracle | `src/fixture.rs` |
| Acceptance gates WA07-T02/T05 | `tests/system/engine_recovery/gates.rs` |
| Acceptance gates FILM-ACCEPT-01 / AC21 | `tests/system/wp11_unreal_cinematic.rs` |

## Invariants

- each operation has a recorded bridge choice with a reason and a minimum
  engine version; an uncovered operation is a capability gap;
- a crash after a committed effect yields `RECONCILE`, and reopening the project
  is the oracle — the import is never blindly replayed;
- binary assets carry a checkpoint and a semantic diff, never a byte merge;
- the engine is pinned to 5.8.x and read from `Engine/Build/Build.version`;
- a `LevelSequenceRevision` is immutable — an edit creates a child revision;
- a resumed render renders only the missing frame range and recreates zero paid
  upstream assets (AC21);
- only dirty shots re-render; the master is an FFmpeg concat remux verified by
  `ffmpeg -f null -`.

See `compatibility.md` and `manifest.toml`.
