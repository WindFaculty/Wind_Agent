# Turn Execution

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
              PASS        REPAIR       FAIL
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
