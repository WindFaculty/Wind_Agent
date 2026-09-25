# Architecture — wind-integration-blender

## Authority

This crate owns the Blender *domain*: version discovery and lock, generated
`bpy` programs, the scene inspection report and its AC20 validation, the effect
support matrix, the `.blend` operation lifecycle (lock/checkpoint/rollback) and
the asset interchange manifest.

It does **not** own:

* the machine's Blender installation — discovery only probes and locks it;
* GUI interaction — WP10 data operations are `--background`; visual adjustment
  is a separate concern;
* Unreal import authority — exports and manifests are handed to the caller;
* credentials — no secret is read, stored or logged anywhere in this crate.

## Invariants

1. **Version lock.** Every operation requires a 4.5.x install
   (`BlenderInstall::require_lock`); a different series is
   `BlenderError::VersionLocked`, never silently used.
2. **AC20 — no false completion.** A missing texture, empty mesh, degenerate
   bounds, wrong orientation or unsupported effect is an error finding.
   `BlenderAssetManifest::is_complete()` re-checks that no defect is open, so
   the flag cannot be flipped by hand.
3. **Save then reopen independently.** A saved `.blend` is verified by a fresh
   process reopening it and producing a matching
   `SceneInspectionReport::fingerprint`.
4. **One writer per `.blend`.** `BlendLock` refuses a second concurrent
   operation on the same path with the current owner; a failed edit restores its
   pre-edit checkpoint.
5. **Effects are conservative.** Anything not proven to survive interchange is
   `BakeRequired`, `RecreateInUnreal` or `Unsupported`; only `Supported` is
   claimed to carry through.
6. **Processes are bounded.** Every run has a timeout and a cancellation handle
   that terminates the process tree; a leaked or timed-out process is impossible.

## Dependencies

`wind-integration-sdk` (tool/handshake/receipt contracts) only — plus
`serde`/`serde_json`/`thiserror`/`sha2`. No HTTP client, no tokio, no SQLite.
Process mechanics use `std::process` and a deterministic `FixtureBlender` drives
CI without a local Blender.
