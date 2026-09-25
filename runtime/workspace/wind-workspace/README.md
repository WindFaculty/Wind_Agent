# wind-workspace

Workspace capability (Core V2, `runtime/workspace`, P09): principal/workspace
identity registry, canonical root authority, protected paths and workspace
path resolution. The crate owns **which** files may be touched; `wind-platform`
owns **how** bytes move.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| Canonical resource identity / leases / capacity admission (WA04) | `src/resources/` |
| Isolated worktrees + integration/verify gate (WA04) | `src/worktrees/` |
| Local principal derivation (`prn_<host user>`) | `src/lib.rs` (`local_principal_id`) |
| Workspace registration / resolve / list | `src/lib.rs` (`WorkspaceService`) |
| Canonical root authority (`ResolvedWorkspaceContext`) | `src/authority.rs` |
| Read/write roots, protected paths (`.wind`, `.git`) | `src/authority.rs` (`FilesystemScope`, `resolve_context`) |
| Path validation: traversal, UNC/device, ADS, junctions | `src/path.rs` (`PathResolver`) |
| TOCTOU revalidation (identity/hash) | `src/path.rs` (`revalidate`, `FileIdentity`) |
| Content hashing used as a mutation precondition | `src/path.rs` (`hash_file`, `sha256_hex`) |
| Workspace/principal persistence port (implementation ở `wind-adapters`) | `src/ports/store.rs` |
| Workspace/principal rows mapped by `WorkspaceStore` | `src/rows.rs` |
| Error taxonomy của crate | `src/error.rs` |
| Path authority / protected paths / junction escape regression | `tests/path_authority.rs` |
| Handle-relative reads/writes (the actual bytes) | `infrastructure/platform/wind-platform/src/filesystem/` |
| Protected-path enforcement in the pipeline | `infrastructure/adapters/wind-adapters/src/tools/pipeline/execution.rs` |

## Ownership

- A workspace is registered under its *canonical* root; junctions and `..`
  cannot forge identity. A `workspace_id` from a client/model is a lookup key,
  never authority.
- One execution scope has exactly one immutable `ResolvedWorkspaceContext`;
  after construction the registry is not consulted again for that scope.
- `resolve_context` re-canonicalizes the registered root and refuses when it
  changed on disk; runtime/tool mutations never adopt a moved root silently.
- Protected paths are denied for writes before any filesystem operation
  happens; a read-only scope rejects every `resolve_write`.
- `revalidate` re-resolves immediately before a mutation and detects a path
  swapped, or a file replaced, after the first validation.

## Not owned here

- Handle-relative file access and atomic replacement (`wind-platform`, P09).
- Policy/approval/sandbox decisions (`runtime/security/wind-security`).
- Workspace/principal persistence: the `WorkspaceStore` port lives here
  (`src/ports/store.rs`, rows in `src/rows.rs`); `SqliteWorkspaceStore` is in
  `infrastructure/adapters/wind-adapters`.
- Artifact persistence (`infrastructure/adapters/wind-adapters/src/filesystem`).

## Compatibility

`wind-workspace` moved from `crates/` to `runtime/workspace/` at P09 with the
same package name, so `use wind_workspace::...` callers are unchanged. The
handle-relative functions (`read_relative`, `write_atomic_relative`,
`verify_directories`) and `write_atomic` moved to
`wind_platform::filesystem` and are called by the tool pipeline. P13 moved the
principal/workspace rows behind `ports::WorkspaceStore`; P04 (WA04) added
`src/resources/` (identity, lease, admission) and `src/worktrees/`.

## Chạy test

```text
cargo test -p wind-workspace --locked        # path authority / junctions / protected paths
cargo test -p wind-adapters               # workspace registry persistence (real SQLite)
cargo test -p wind-platform --test handle_relative   # TOCTOU race on real handles
cargo test --workspace --all-features     # full behavior (G04 invariants)
```
