# evaluation — independent evaluator and grader

Development/regression/holdout separation, a fixed-condition runner,
multi-dimensional grading with hard safety/correctness gates and a regression
policy. The evaluator owns the verdict; a candidate can write none of it.

See `ARCHITECTURE.md` for authority and invariants, and
`evaluation/CAPABILITY.toml` for the API, data owner and dependencies.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | GO TO |
|---|---|
| Task splits, holdout guard, permitted feedback | `wind-evaluation/src/tasks/mod.rs` |
| Fixed comparison conditions and the runner port | `wind-evaluation/src/runner/mod.rs` |
| Hard gates, priority order, grade verdict | `wind-evaluation/src/grading/mod.rs` |
| Regression thresholds | `wind-evaluation/src/regression/mod.rs` |
| Evaluation fixtures and oracle | `tasks/evolution/` |
| Acceptance gates WA09-T06 | `tests/system/beta_isolation/gates.rs` |
