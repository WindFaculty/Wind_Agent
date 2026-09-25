# wind-integration-blender

WP10 Blender native & asset interchange. It owns the *domain* of editing a real
3D asset with Blender and exporting exactly what Unreal needs, never reporting a
false completion:

* version-locked discovery of a Blender 4.5.x install (`BLENDER_PATH`, `PATH`,
  the Windows install root) with a deterministic mock fallback;
* headless `bpy` scripting (`blender --background --factory-startup --python`)
  with a single machine-readable `WIND_RESULT=` line;
* `SceneInspectionReport` — objects, vertex/polygon counts, materials, resolved
  texture paths, bounding box and normalization;
* **AC20** validation: a missing texture, an empty mesh, a degenerate bounding
  box, a wrong orientation or an unsupported effect is an explicit finding, and
  an asset with any error finding can never be marked complete;
* the effect matrix `EffectSupportClass`
  (`Supported`/`BakeRequired`/`RecreateInUnreal`/`Unsupported`);
* `.blend` save/reopen/export with a `BlenderAssetManifest` (sha256 per file);
* operation lifecycle: per-`.blend` exclusive locking, checkpoints + rollback,
  timeout and cancellation.

## IF YOU NEED TO CHANGE

| Need | File |
|---|---|
| Blender executable discovery, version lock, probe parsing | `src/discovery.rs` |
| Headless process mechanics, timeout, cancellation, result parsing | `src/scripting.rs` |
| Generated `bpy` programs for import/inspect/export/render | `src/pipeline.rs` |
| Scene report shape, normalization, AC20 validation | `src/scene.rs` |
| Effect compatibility matrix | `src/effects.rs` |
| Operation lock, checkpoints, rollback | `src/operations.rs` |
| Manifest fields, sha256, completion invariant | `src/manifest.rs` |
| SHA-256 helpers for artifact integrity | `src/hash.rs` |
| SDK tool definitions / handshake gate | `src/tool.rs` |
| Plugin process binary (framed RPC over stdio) | `src/bin/wind-blender-plugin.rs` |
| Deterministic test double | `src/fixture.rs` |
| Typed failures and codes | `src/error.rs` |

See `ARCHITECTURE.md` for authority and invariants.
