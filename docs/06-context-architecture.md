# Context Architecture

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

## Context Priority

1. Hard runtime policy
2. Security policy
3. Sandbox policy
4. Platform system instructions
5. Wind global instructions
6. Workspace WIND.md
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
