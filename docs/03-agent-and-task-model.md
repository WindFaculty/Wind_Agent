# Agent and Task Model

## Multi-Agent Model

```text
                          Root Agent
                              │
                    Rust Supervisor
                              │
             ┌────────────────┼────────────────┐
             │                │                │
             ▼                ▼                ▼
      Explorer Agent     Coder Agent      Tester Agent
             │                │                │
             │                │                │
             ▼                ▼                ▼
      Own AgentState     Own AgentState    Own AgentState
      Own Budget         Own Budget        Own Budget
      Own Context        Own Context       Own Context
      Own Task           Own Task          Own Task
             │                │                │
             └────────────────┼────────────────┘
                              │
                        Rust Event Bus
                              │
                              ▼
                      Rust Supervisor
                              │
                              ▼
                        Root Agent
```

```text
Agent A
  │
  └── spawn Agent A1
          │
          └── spawn Agent A2

Maximum depth:
Rust Agent Orchestrator enforcement

Python cannot create authoritative child agents directly.
```

## Agent State Machine

```text
CREATED
   │
   ▼
READY
   │
   ▼
RUNNING
   │
   ├──────► WAITING_MODEL
   │             │
   │             ▼
   │          RUNNING
   │
   ├──────► WAITING_TOOL
   │             │
   │             ▼
   │          RUNNING
   │
   ├──────► WAITING_APPROVAL
   │             │
   │             ▼
   │          RUNNING
   │
   ├──────► WAITING_CHILD
   │             │
   │             ▼
   │          RUNNING
   │
   ├──────► WAITING_INTELLIGENCE
   │             │
   │             ├── response
   │             │      ↓
   │             │   RUNNING
   │             │
   │             └── Python failure
   │                    ↓
   │                RECOVERING
   │
   ├──────► PAUSED
   │
   ├──────► RECOVERING
   │             │
   │        ┌────┴─────┐
   │        │          │
   │      RUNNING    FAILED
   │
   ├──────► COMPLETED
   ├──────► CANCELLED
   └──────► FAILED
```

## Task State Machine

```text
PENDING
   │
   ▼
QUEUED
   │
   ▼
CLAIMED
   │
   ▼
RUNNING
   │
   ├──► BLOCKED
   │      │
   │      ▼
   │    READY
   │      │
   │      ▼
   │   RUNNING
   │
   ├──► WAITING_APPROVAL
   │      │
   │      ▼
   │   RUNNING
   │
   ├──► WAITING_CHILDREN
   │      │
   │      ▼
   │   RUNNING
   │
   ├──► VERIFYING
   │      │
   │   ┌──┴───────┐
   │   │          │
   │ PASS       REPAIR
   │   │          │
   │   ▼          ▼
   │ COMPLETED  RUNNING
   │
   ├──► RETRY_PENDING
   │        │
   │        ▼
   │      QUEUED
   │
   ├──► FAILED
   └──► CANCELLED
```
