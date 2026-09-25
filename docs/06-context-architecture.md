# Context Architecture

Owner: `wind-context` tại `agent/context/wind-context/src/` — `instruction/`
(trusted instructions + scope precedence), `history/` (units, compaction),
`budget/` (token limits), `agent/context/wind-context/src/context_builder.rs`
(canonical prompt builder), `pack/` (Context Pack + compaction), `evidence/`
(authority + provenance), `planner/` (task analysis, risk, retrieval plan),
`working_set/`.

Agent không bao giờ tự gom context: nó gửi `ContextPort` request và nhận lại
`ModelContext`. Xem [ai-navigation.md](architecture/ai-navigation.md) §2.

```text
                  Rust Context Core
                         │
             ┌───────────┼────────────┐
             │           │            │
             ▼           ▼            ▼
       Instructions    Session     Workspace
             │           │            │
             │           │            │
             └───────────┼────────────┘
                         │
                         ▼
                  Context Candidates
                         │
                         ▼
                Python Intelligence
                         │
                 rank / rerank /
                 summarize / compress
                         │
                         ▼
                    Suggestions
                         │
                         ▼
                  Rust Context Core
                         │
                    validate scope
                         │
                  enforce token budget
                         │
                    provenance
                         │
                         ▼
                    Final Context
```

## Instruction scope precedence

`InstructionScope` (`agent/context/wind-context/src/instruction/scope.rs`) định
nghĩa 4 bậc, từ rộng nhất tới hẹp nhất; `rank()` là thứ tự áp dụng:

| rank | Scope | Nguồn |
|---:|---|---|
| 0 | `product` | product default / platform system instructions |
| 1 | `workspace` | instruction file trong workspace |
| 2 | `session` | instruction theo session |
| 3 | `task_turn` | instruction gắn với task/turn |

`InstructionSet::system_prompt()` ghép các nguồn đã sắp xếp; `push()` giữ thứ tự
và từ chối nguồn rỗng. Instruction là **trusted**: chúng nằm trong system
message, không bao giờ tới từ model output.

## Context Priority

Thứ tự ưu tiên đầy đủ (thứ tự này là hợp đồng, không phải trạng thái code):

1. Hard runtime policy
2. Security policy
3. Sandbox policy
4. Platform system instructions
5. Wind global instructions
6. Workspace instruction file
7. AGENTS.md compatibility instructions
8. CLAUDE.md compatibility instructions
9. Directory-scoped instructions
10. Agent definition
11. Skill instructions
12. Current task
13. Current turn
14. Session history
15. Retrieved source code
16. Tool outputs
17. Memory
18. Python ranking/summarization suggestions

Bốn scope của code là **cơ chế áp dụng** cho 1–13; 14–18 đi qua Context Pack và
budget. Agent definition (10) và skill instructions (11) nằm ở
`agent/wind-agent/src/` và `agent/skills/wind-skills/src/`, không phải
`wind-context`.

## Budget và truncation

`ContextBuildRequest` mang `limits: ContextLimits` và
`strategy: TruncationStrategy`:

- `Reject` (mặc định) — vượt budget thì **từ chối**, không đoán.
- `DropOldestHistory` — cắt history cũ nhất, deterministic, theo **unit** (một
  tool call và result của nó là một đơn vị nguyên tử, không bao giờ bị cắt đôi).

Context Pack được render vào **một** system message ngay sau trusted instructions;
token của pack là phần context cố định, nên history truncation không thể loại
hoặc dời nó đi.
