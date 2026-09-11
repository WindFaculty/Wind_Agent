# Dependency Model

## Dependency Direction

```text
wind-domain
     ▲
     │
wind-contracts
     ▲
     │
 ┌───┼───────────────────────────────┐
 │   │                               │
 │   ├── wind-session-runtime        │
 │   ├── wind-agent-runtime          │
 │   ├── wind-task-runtime           │
 │   ├── wind-workspace              │
 │   ├── wind-policy                 │
 │   ├── wind-approval               │
 │   └── wind-storage                │
 │                                   │
 └─────────────┬─────────────────────┘
               │
               ▼
       wind-orchestrator
               │
               ▼
           wind-app
               │
       ┌───────┼────────┐
       ▼       ▼        ▼
      CLI     TUI     Desktop/API


wind-providers
       │
       ▼
wind-model-gateway contracts


Python
       │
       ▼
IPC contracts only
```

Python MUST NOT import Rust internal architecture semantics except through generated protocol schemas.

## Forbidden Dependencies

```text
wind-domain
    ✕ SQLite
    ✕ filesystem implementation
    ✕ HTTP
    ✕ provider SDK
    ✕ Python
    ✕ desktop
    ✕ browser

wind-agent-runtime
    ✕ direct provider API
    ✕ direct SQLite queries
    ✕ Python implementation modules

wind-model-gateway
    ✕ tool execution
    ✕ workspace mutations

wind-policy
    ✕ executor implementation

wind-storage
    ✕ agent strategy

wind-providers
    ✕ agent runtime internals

Python intelligence
    ✕ SQLite direct writes
    ✕ Rust internal storage
    ✕ provider credentials
    ✕ sandbox bypass
    ✕ shell authority
```
