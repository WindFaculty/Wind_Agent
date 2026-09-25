# Workspace Authority

Owner: `wind-workspace` — `runtime/workspace/wind-workspace/src/authority.rs`
(`ResolvedWorkspaceContext`, `FilesystemScope`),
`runtime/workspace/wind-workspace/src/path.rs` (`PathResolver`, canonicalize +
reparse check), `runtime/workspace/wind-workspace/src/resources/` (identity,
admission, lease), `runtime/workspace/wind-workspace/src/worktrees/`.

```text
Incoming Request
      │
      ▼
Authentication
      │
      ▼
Principal
      │
      ▼
Workspace Resolver
      │
      ▼
ResolvedWorkspaceContext
      │
      ├── principal_id
      ├── workspace_id
      ├── workspace_root (display form)
      ├── canonical_root (re-verified khi resolve)
      ├── allowed_capabilities
      ├── workspace_policy
      ├── filesystem_scope
      ├── resolution_version
      └── resolved_at
              │
              ▼
          immutable
              │
    ┌─────────┼──────────┐
    ▼         ▼          ▼
 Session    Agent       Tool
 Runtime    Runtime     Runtime
```

`ResolvedWorkspaceContext` cung cấp `resolve_read` / `resolve_write` trả
`ResolvedPath`; `allows(capability)` kiểm capability của scope. Mọi thao tác
filesystem đi qua hai hàm này — không đường tắt nào khác.

Forbidden independent authority:

- request body workspace
- query workspace
- header workspace
- agent supplied workspace
- tool supplied workspace
- Python supplied workspace

## Worktree Model

```text
Repository
   │
   ├── Main Workspace
   │
   ├── Agent A Worktree
   │       └── task-a
   │
   ├── Agent B Worktree
   │       └── task-b
   │
   └── Agent C Worktree
           └── task-c
```

Rust Workspace Runtime owns:

- create
- assign
- lock
- checkpoint
- diff
- merge
- rollback
- cleanup

Isolation cấp thật: `FilesystemScope::workspace_root(root, writable)` +
`protect(paths)`; resource lease qua
`runtime/workspace/wind-workspace/src/resources/lease.rs` với fencing token
(invariant 75). Test: `runtime/workspace/wind-workspace/tests/path_authority.rs`,
`infrastructure/platform/wind-platform/tests/handle_relative.rs`.
