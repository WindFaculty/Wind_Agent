# wind-capture

WA06 capture, encode and mux contract kit. Capture is an independent process:
it owns the recording/segment state and the bounded media pipeline, and
it never depends on the UI or the model loop.

## IF YOU NEED TO CHANGE

| Area | Path |
|---|---|
| Typed capture errors | `src/error.rs` |
| Quality profiles, buffer limits, acceptance thresholds | `src/profile.rs` |
| Recording state machine, targets, control receipts | `src/control/recording.rs` |
| Idempotency ledger and command vocabulary | `src/control/mod.rs` |
| Bounded frame queue and drop policy | `src/video/mod.rs` |
| Audio routes, grants, drift and device loss | `src/audio/mod.rs` |
| Encoder probe and bounded fallback | `src/encoding/mod.rs` |
| Segment ledger, staging and atomic publish | `src/segments/mod.rs` |
| Segment container format and decode | `src/segments/container.rs` |
| Crash recovery reconciliation | `src/segments/recovery.rs` |
| Export finalized segments | `src/segments/export.rs` |
| Worker lifecycle, recording and event handlers | `src/worker/` |
| Disk reserve admission | `src/disk.rs` |
| Retention classes, references and TTL | `src/retention.rs` |
| Integration adapter over the recording commands | `src/adapter.rs` |
| Deterministic fixtures | `src/fixture.rs` |

## Test entrypoint

```powershell
cargo test -p wind-capture --locked
cargo test -p wind-runtime --test recording_gates --locked
```

## Backends

The Windows Graphics Capture, WASAPI and hardware encoder backends are behind
the worker's ports and store port. This crate ships the contract, the worker,
the segment/recovery logic and deterministic fixtures; see `compatibility.md`
for what is advertised as supported today.
