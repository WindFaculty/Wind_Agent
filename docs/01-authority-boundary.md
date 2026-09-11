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
wind-ipc
       │
       ├── stdio JSON-RPC
       └── Windows Named Pipe
       │
       ▼
Python Worker Process
       │
       ▼
wind_intelligence
```

## IPC Process Model

```text
wind-agent.exe
│
├── Rust Main Runtime
│
├── Rust SQLite
│
├── Rust Model Gateway
│
├── Rust Tool Runtime
│
├── Rust Browser Runtime
│
├── Rust Recording Runtime
│
│
└── PythonProcessManager
      │
      ├── spawn python worker
      │
      ├── handshake
      │
      ├── protocol version check
      │
      ├── health check
      │
      ├── heartbeat
      │
      ├── request timeout
      │
      ├── kill hung process
      │
      ├── restart crashed process
      │
      └── graceful shutdown
              │
              ▼
       Python Intelligence
```
