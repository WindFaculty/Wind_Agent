# Workspace Authority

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
      ├── workspace_id
      ├── canonical_root
      ├── repository_id
      ├── principal
      ├── permissions
      ├── allowed_paths
      ├── network_policy
      └── sandbox_profile
              │
              ▼
          immutable
              │
    ┌─────────┼──────────┐
    ▼         ▼          ▼
 Session    Agent       Tool
 Runtime    Runtime     Runtime
```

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
