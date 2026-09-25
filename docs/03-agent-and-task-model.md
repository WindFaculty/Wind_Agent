# Agent and Task Model

Vocabulary nguồn: `agent/wind-agent/src/domain/state.rs` (string enum, parse
tổng, serde) và `agent/wind-agent/src/domain/turn_state.rs` (transition
authority). Persistence chỉ đảm bảo atomic CAS; nó không tự sinh transition.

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

13 state, khớp `AgentState`:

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

Terminal: `COMPLETED`, `CANCELLED`, `FAILED`.

## Turn State Machine

5 state (`TurnState`) + execution phase (`TurnPhase`), tách hai chiều:

```text
TurnState:   CREATED | RUNNING | COMPLETED | CANCELLED | FAILED
TurnPhase:   WAITING_MODEL | WAITING_TOOL | WAITING_APPROVAL
           | VERIFYING | PAUSED | RECOVERY_HOLD
```

```text
CREATED ──StartRunning(phase)──► RUNNING ──Finish(terminal)──► COMPLETED
                                     │                        CANCELLED
                                     │                        FAILED
                                     ├── PhaseIfRunning(phase) ──► RUNNING
                                     └── ClearHold (chỉ khi phase = RECOVERY_HOLD)
                                                     └──► giữ state, gỡ hold
```

Intent bị từ chối ⇒ `changed = false` và persistence **không** ghi gì. Turn
terminal không bao giờ hồi sinh. `terminal_event_kind` map
`COMPLETED → turn.completed`, `CANCELLED → turn.cancelled`, còn lại
`→ turn.failed`.

## Task State Machine

14 state, khớp `TaskState`:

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
   ├──► PAUSED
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

Terminal: `COMPLETED`, `FAILED`, `CANCELLED`. Task không được sang `COMPLETED`
trước khi verification pass (invariant 58).
