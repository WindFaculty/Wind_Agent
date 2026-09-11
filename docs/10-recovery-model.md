# Recovery Model

```text
Process crash
     │
     ▼
Rust Bootstrap
     │
     ▼
Open SQLite
     │
     ▼
Integrity check
     │
     ▼
Load unfinished sessions
     │
     ▼
Load unfinished agents
     │
     ▼
Load unfinished tasks
     │
     ▼
Inspect leases
     │
     ▼
Recover tool state
     │
     ▼
Recover workspace state
     │
     ▼
Recover Python worker
     │
     ▼
Resume eligible tasks
```

Recovery never depends on Python memory.

## Python Failure Model

```text
Python Worker
    │
    X crash
    │
    ▼
Rust detects EOF/process exit
    │
    ▼
mark intelligence unavailable
    │
    ▼
persist event
    │
    ▼
restart worker
    │
    ├── success
    │      │
    │      ▼
    │   retry advisory call
    │
    └── failure
           │
           ▼
    deterministic Rust fallback
```

- Agent runtime remains alive.
- Session remains durable.
- Tools remain operational.
