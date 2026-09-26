# Workspace Authority

Owner: `wind-workspace` — `runtime/workspace/wind-workspace/src/authority.rs`
(`ResolvedWorkspaceContext`, `FilesystemScope`),
`runtime/workspace/wind-workspace/src/path.rs` (`PathResolver`, canonicalize +
reparse check), `runtime/workspace/wind-workspace/src/resources/` (identity,
admission, lease). Module `src/worktrees/` **không** thuộc danh sách owner này:
nó chỉ chứa hàm quyết định `integrate()` chưa có production consumer (xem danh
sách mục bên dưới).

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

Rust Workspace Runtime owns — nhưng **không phải 8 mục nằm chung một chỗ**, và
3/8 chưa có hiện thực worktree:

- `create` / `assign` — `wind-runtime`: `course::runner::materialize` tạo thư
  mục cô lập (chặn `..` và absolute path), `CoursePipeline::prepare` cấp một
  thư mục cho mỗi chapter. Đây là cô lập bằng **thư mục**, không phải
  `git worktree`.
- `diff` — `wind-adapters`: tool `git_diff` (read-only, cần capability
  `git.read`), chạy trong `canonical_root` đã resolve.
- `merge` — **chưa có** ở dạng worktree. `wind-workspace::worktrees::integrate`
  (`src/worktrees/mod.rs:74`) là hàm quyết định thuần tuý, chỉ có call site
  trong test của chính file; `PresentationWorktree::sync` của
  `wind-integration-vscode` là copy một chiều có kiểm soát, không phải merge.
- `lock` — khoá theo resource/path, không phải khoá worktree:
  `wind-workspace::resources::ResourceArbiter` (fencing token, invariant 75) và
  `wind_platform::isolation::channel::ChannelLayout::attempt_write`.
- `checkpoint` / `rollback` / `cleanup` — **chưa implement** cho worktree.
  `git worktree` mặc định cho parallel mutating agents vẫn ở trạng thái
  `planned` (invariant 57, xem `docs/architecture/invariant-traceability.md`).

Isolation cấp thật: `FilesystemScope::workspace_root(root, writable)` +
`protect(paths)`; resource lease qua
`runtime/workspace/wind-workspace/src/resources/lease.rs` với fencing token
(invariant 75). Test: `runtime/workspace/wind-workspace/tests/path_authority.rs`,
`infrastructure/platform/wind-platform/tests/handle_relative.rs`.
