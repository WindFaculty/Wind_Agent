# Rust / Python Authority Boundary

```text
                         RUST CORE
                            │
                            │ owns
                            ▼
              ┌─────────────────────────┐
              │ Session authority       │
              │ Task authority          │
              │ Workspace authority     │
              │ Agent lifecycle         │
              │ Tool execution          │
              │ Provider credentials    │
              │ Model requests          │
              │ Policy                  │
              │ Approval                │
              │ Sandbox                 │
              │ Storage                 │
              │ Events                  │
              │ Recovery                │
              │ External side effects   │
              └────────────┬────────────┘
                           │
                           │ typed IPC request
                           ▼
              ┌─────────────────────────┐
              │ Python Intelligence     │
              │                         │
              │ advisory decisions only │
              └────────────┬────────────┘
                           │
                           │ PlanDecision
                           │ RankingResult
                           │ ReviewResult
                           │ SummaryResult
                           │ RetrievalResult
                           ▼
                         RUST
                           │
                           ▼
                  validates decision
                           │
                           ▼
                     executes action
```

## Python Must Not

- ✕ directly execute shell commands
- ✕ directly edit workspace files
- ✕ directly use provider API keys
- ✕ directly mutate SQLite authority state
- ✕ directly approve tool calls
- ✕ directly bypass sandbox
- ✕ directly create authoritative agent state
- ✕ directly change workspace authority
- ✕ directly commit external side effects

## Python Intelligence IPC

```text
Rust Agent Runtime
       │
       ▼
 Intelligence Client
       │
       ├── health()
       ├── classify_task()
       ├── choose_strategy()
       ├── create_plan()
       ├── replan()
       ├── rank_context()
       ├── summarize_context()
       ├── review_result()
       ├── semantic_verify()
       └── consolidate_memory()
       │
       ▼
 IPC transport
       │
       ├── stdio JSON-RPC (protocol fixture worker)
       └── Windows Named Pipe (control channel)
       │
       ▼
Python Worker Process
```

Transport hiện có trong repo:

- `infrastructure/platform/wind-platform/src/ipc/` — named-pipe framing, peer
  attribution, `PeerPolicy`; đây là **mechanics**, control vocabulary nằm ở
  `core/protocol/wind-protocol/src/`.
- `python/protocol_fixture/worker.py` — worker giả cho contract test, methods
  `handshake`, `health`, `create_plan`, `shutdown`; stdout chỉ có
  newline-delimited JSON-RPC 2.0, log đi stderr.

Chưa có production Python intelligence worker trong repo; contract ở trên là
hợp đồng ranh giới, không phải mô tả một binary đang chạy.

## IPC Process Model

```text
wind.exe  (apps/cli, bin `wind`)
 │
 ├── Rust Main Runtime
 ├── Rust SQLite
 ├── Rust Model Gateway
 ├── Rust Tool Runtime
 ├── Rust Browser Runtime
 ├── Rust Recording Runtime
 │
 └── Worker process manager
       │
       ├── spawn worker
       ├── handshake
       ├── protocol version check
       ├── health check
       ├── heartbeat
       ├── request timeout
       ├── kill hung process
       ├── restart crashed process
       └── graceful shutdown
              │
              ▼
       Python Intelligence
```

Tiến trình Rust khác trong repo: `wind-host.exe` (`apps/host`, host độc lập giữ
durable runtime và phục vụ control channel), `wind-router.exe`
(`services/router/wind-router`, ADR-017), `wind-supervisor.exe`,
`wind-tree-helper.exe` và `wind-crash-helper.exe` (binary test, không cài lên
PATH).

