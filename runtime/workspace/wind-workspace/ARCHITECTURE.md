# wind-workspace — architecture

## Authority

Capability owner: `workspace` → `wind-workspace`
(`runtime/workspace/CAPABILITY.toml`).

| Decision | Owner |
|---|---|
| Who is the local principal? | `lib.rs::local_principal_id` (host-derived, never request-supplied) |
| Which workspace exists for a canonical root? | `lib.rs::WorkspaceService::ensure_workspace` |
| Is this root still the registered one? | `authority.rs::resolve_context` (re-canonicalize + compare) |
| May a path be read / written? | `path.rs::PathResolver` (`resolve_read`/`resolve_write`) |
| Is a path protected? | `authority.rs::FilesystemScope::protected_paths` + `path.rs::protected_hit` |
| Did the target change after validation? | `path.rs::PathResolver::revalidate` (+ `FileIdentity`) |
| How are the bytes actually read/written? | `wind-platform::filesystem` (handle-relative) |

## Invariants

1. **Canonical identity** — a workspace is keyed by its canonical root; a
   conflicting principal is a hard error, never a silent rebind.
2. **Immutable scope** — `ResolvedWorkspaceContext` is fully resolved at
   construction; tool execution never re-consults the registry.
3. **Fail closed on path shapes** — absolute/UNC/device paths, alternate data
   streams and parent traversal are rejected before any filesystem call.
4. **Protected paths are never writable** — `.wind` and `.git` (when present)
   are protected by default; a write to them returns `PathError::Protected`
   before the executor runs.
5. **No stale authority** — `revalidate` detects a junction swap or content
   replacement between validation and mutation.
6. **No OS mechanics** — no `windows_sys` in this crate (P09); the debt entry
   was removed and `tests/architecture/forbidden_imports.rs` enforces it.
7. **Resources are canonical (WA04)** — a lease/admission decision in
   `resources/` is keyed by the same canonical resource identity as the
   workspace; an unadmitted resource is refused before any path resolution.

## Dependency position

```text
wind-kernel + wind-platform (database mechanics for the WorkspaceStore port)
        ▲
        │
runtime/workspace/wind-workspace ──► (no other core edge)
        ▲
        │  root + relative path
infrastructure/adapters/wind-adapters/src/tools ──► wind-platform::filesystem (bytes)
        ▲
        │  composition
runtime/wind-runtime (P12)
```

Path authority (which root is valid) lives here; the filesystem implementation
(handle-relative opens, atomic replace) lives in `wind-platform`. Neither side
duplicates the other. P13 moved the principal/workspace rows behind
`ports::WorkspaceStore` (implementation in `wind-adapters`).

## Tests

| Evidence | File |
|---|---|
| Traversal/absolute/UNC/ADS rejection, protected paths, missing files | `tests/path_authority.rs` |
| Junction escape + revalidate race | `tests/path_authority.rs` |
| Handle-relative TOCTOU race, round trip, atomic replace | `infrastructure/platform/wind-platform/tests/handle_relative.rs` |
| Protected-file pipeline behavior | `infrastructure/adapters/wind-adapters/tests/tool_pipeline.rs` |
| Registry persistence round-trip | `infrastructure/adapters/wind-adapters/tests/workspace_registry.rs` |
