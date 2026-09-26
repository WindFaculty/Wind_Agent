# Turn Execution

Owner map:

| Bước trong sơ đồ | Crate / module |
|---|---|
| Rust Session Runtime | `wind-session` — `agent/session/wind-session/src/lifecycle/` |
| Rust Agent Runtime | `wind-agent` — `agent/wind-agent/src/execution/` |
| Rust Context Core | `wind-context` — `agent/context/wind-context/src/` |
| Rust Model Gateway | `wind-model` + `wind-router` — `services/router/wind-model/src/`, `services/router/wind-router/src/` |
| Rust Tool Runtime | `wind-tooling` + `wind-adapters` — `runtime/execution/wind-tooling/src/`, `infrastructure/adapters/wind-adapters/src/tools/pipeline/` |
| Schema Validate | `wind-tooling` — `runtime/execution/wind-tooling/src/registry/validate.rs` |
| Policy Engine | `wind-security` — `runtime/security/wind-security/src/policy/engine.rs` |
| Approval | `wind-security` — `runtime/security/wind-security/src/approval/` |
| Sandbox | `wind-security` — `runtime/security/wind-security/src/sandbox/preflight.rs` |
| Rust Verification Core | `wind-agent` — `agent/wind-agent/src/verification/` |

```text
User
 │
 ▼
Rust Session Runtime
 │
 ├── resolve session
 ├── resolve workspace
 ├── create turn
 └── persist turn
 │
 ▼
Rust Agent Runtime
 │
 ├── load agent definition
 ├── load state
 ├── load budget
 └── select strategy
 │
 ▼
Need planning?
 │
 ├── NO ─────────────────────────────┐
 │                                   │
 └── YES                             │
      │                              │
      ▼                              │
Python Planner                       │
      │                              │
      ▼                              │
PlanDecision                         │
      │                              │
      ▼                              │
Rust validates plan                  │
      │                              │
      └──────────────────────────────┘
                      │
                      ▼
              Rust Context Core
                      │
             ┌────────┴────────┐
             │                 │
             ▼                 ▼
       deterministic       Python intelligence
       context             ranking/summarize
             │                 │
             └────────┬────────┘
                      ▼
              Final ModelContext
                      │
                      ▼
              Rust Model Gateway
                      │
                      ▼
                   Model
                      │
             ┌────────┴─────────┐
             │                  │
             ▼                  ▼
          Text               Tool Call
             │                  │
             │                  ▼
             │           Rust Tool Runtime
             │                  │
             │                  ▼
             │            Schema Validate
             │                  │
             │                  ▼
             │             Policy Engine
             │                  │
             │         ┌────────┼─────────┐
             │         │        │         │
             │       ALLOW     ASK       DENY
             │         │        │         │
             │         │        ▼         │
             │         │    Approval      │
             │         │        │         │
             │         └────────┼─────────┘
             │                  │
             │                  ▼
             │               Sandbox
             │                  │
             │                  ▼
             │               Execute
             │                  │
             │                  ▼
             │              Tool Result
             │                  │
             └──────────────┬───┘
                            ▼
                    Continue agent loop
                            │
                            ▼
                    Candidate Complete
                            │
                            ▼
                Rust Verification Core
                            │
                 ┌──────────┴──────────┐
                 │                     │
                 ▼                     ▼
       deterministic checks     Python semantic review
                 │                     │
                 └──────────┬──────────┘
                            ▼
                     Final Verdict
                ┌───────────┼───────────┐
                │           │           │
           PASSED        FAILED   INCONCLUSIVE
                │           │           │
                │           ▼           ▼
                │       Recovery      Replan
                │
                ▼
          Commit Turn
                │
                ▼
          Persist Events
                │
                ▼
            Response
```

Turn state và transition authority: [agent-and-task-model.md](03-agent-and-task-model.md).
Event phát ra ở bước commit: [event-model.md](05-event-model.md).
