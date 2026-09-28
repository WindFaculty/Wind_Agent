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
| Task analyzer + retrieval plan (P18) | `wind-context` — `agent/context/wind-context/src/planner/` (gọi từ `infrastructure/adapters/wind-adapters/src/agent/planner.rs`) |
| Context Pack build/render (P19) | `wind-context` — `agent/context/wind-context/src/pack/` |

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
Context request (task, phase, working set, evidence)
 via ports::ContextPort
 │
 ▼
Rust Context Core — hoàn toàn tất định, KHÔNG có mô hình ở bước này
 │
 ├── analyze_task  → intent + scope S0..S4 + risk + targets   (planner/task.rs)
 ├── build_plan    → RetrievalPlan { primary, supporting,    (planner/plan.rs)
 │                    verification, targets, depth, budget }
 ├── build_pack    → Context Pack sections                   (pack/build.rs)
 ├── score/rank    → minimum sufficient context, budget cap   (pack/candidate.rs,
 │                                                          pack/budget.rs)
 └── render        → BuiltContextView (message list + budget)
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
                 ▼                     │
       deterministic criteria           │
       qua ports::ToolDispatch           │
       (verification/runner.rs)         │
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

## Vì sao sơ đồ không có bước "Python"

Bản cũ của sơ đồ vẽ ba bước Python: *Python Planner → PlanDecision*, *Python
intelligence ranking/summarize*, và *Python semantic review*. **Cả ba đều không
tồn tại trong code.** Repo là Rust thuần; không có crate, module hay process nào
tên Python trong đường chạy production. Đã kiểm:

| Bước cũ | grep | Thực tế |
|---|---|---|
| `PlanDecision` | 0 hit toàn repo | Không có. Bước lập kế hoạch là P18 `analyze_task` + `build_plan`, tất định, trong `agent/context/wind-context/src/planner/`. |
| Python intelligence ranking/summarize | — | Xếp hạng là `agent/context/wind-context/src/pack/candidate.rs` (authority > task relevance > scope > freshness > risk > novelty > token cost), tất định. |
| Python semantic review | 0 hit | Kiểm chứng là `agent/wind-agent/src/verification/runner.rs`: mọi criterion chạy qua `ports::ToolDispatch`, verdict là `PASSED/FAILED/INCONCLUSIVE`. Không có nhánh review bằng mô hình. |

Hai loại sau **không** phải "đã bỏ": chúng **chưa bao giờ được nối**. Kiểm tra bằng
cách tự mở file, đừng tin sơ đồ:

- `PlanProposal` / `ProposedTask` / `CompactionContract` (WA04) **có** được định
  nghĩa và re-export trong `agent/context/wind-context/src/lib.rs:72`, nhưng
  `grep -rn "PlanProposal\|ProposedTask" --include="*.rs"` không ra call site
  production nào. Đây là hợp đồng đã vẽ, chưa chạy.
- `ArchitectureInference` / `InferenceRejection` (P18.5/P18.6 "LLM interpretation
  gate") cũng chỉ được re-export ở `planner/mod.rs:41`, không có nơi gọi.

Python chỉ còn xuất hiện ở hai chỗ khác, đều không phải bước trong sơ đồ này:
`wind-security` cho phép tiến trình con `python.py_compile` / `python.pytest`
(`broker/process.rs:95`), và `doctor` probe `python --version` với nhãn
"optional at G01". Đó là WindAgent *quản lý* tiến trình Python, không phải
logic của agent.
