# Tool Execution

```text
Model ToolCall
     │
     ▼
Canonical ToolCall
     │
     ▼
Tool Registry
     │
     ▼
Schema Validator
     │
     ▼
Workspace Authority Check
     │
     ▼
Policy Engine
     │
 ┌───┼────────────┐
 │   │            │
 ▼   ▼            ▼
ALLOW ASK         DENY
 │    │
 │    ▼
 │ Approval
 │    │
 └────┘
     │
     ▼
Sandbox Resolver
     │
     ▼
Tool Executor
     │
     ▼
Result Normalizer
     │
     ▼
Artifact handling
     │
     ▼
Audit Event
     │
     ▼
Agent Runtime
```
