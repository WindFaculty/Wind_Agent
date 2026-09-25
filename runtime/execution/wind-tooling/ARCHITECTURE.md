# wind-tooling — architecture

## Authority

Capability owner: `execution` → `wind-tooling`
(`runtime/execution/CAPABILITY.toml`).

| Decision | Owner |
|---|---|
| Is a proposed tool call valid (canonical form, schema)? | `registry/validate.rs` |
| What states/transitions exist for an operation? | `lifecycle/` |
| May a terminal event be published? | `lifecycle::TransitionResult::changed` |
| How many attempts may one operation consume? | `execution::AttemptBudget` |
| What is the bounded inline result shape? | `execution::normalize_result` |
| Is the operation allowed to run (policy, approval, sandbox)? | `infrastructure/adapters/wind-adapters/src/tools/pipeline` + `runtime/security/wind-security` |
| Does the side effect happen? | `infrastructure/adapters/wind-adapters/src/tools/concrete/` executing through `wind-platform` |
| Is the ledger row updated atomically? | `wind-adapters` CAS via the pipeline |

Core decides validity; the repository/adapter guarantees atomicity. The
transition graph in `lifecycle/transition.rs` is the core-owned authority; the
CAS row (in `wind-adapters::persistence`) is the enforcement point.

## Invariants

1. **Stale transition emits no terminal event** — every terminal append is
   gated on `TransitionResult { changed: true }`; a loser transitions to an
   error before any event is written.
2. **`DISPATCHING` precedes the side effect** — the pipeline persists the
   dispatch marker before calling the executor; a crash resolves to
   `OUTCOME_UNKNOWN`, never a blind replay.
3. **Arguments are canonical once** — `ToolDefinition` validation and hashing
   share one canonicalization; adapters map the core error, they do not
   re-implement it.
4. **Attempts are bounded** — `AttemptBudget` refuses the attempt after the
   configured maximum; surfaces as a conflict, not a storage error.
5. **No infrastructure** — no `windows_sys`, `rusqlite`, `reqwest`, `tokio` or
   policy/sandbox/workspace types cross this crate boundary. Enforced by the
   workspace dependency policy and
   `tests/architecture/forbidden_imports.rs`.

## Dependency position

```text
runtime/execution/wind-tooling
        │ depends on
        ▼
core/kernel/wind-kernel

adapters:  wind-adapters::tools ──implements──► uses wind-tooling + wind-platform
platform:  wind-platform ──► wind-kernel only (never capability business)
```

P13 removed the `wind-tool-runtime` / `wind-contracts` / `wind-domain` bridges;
there is no reverse edge into this crate. P11 moved the execution-facing
`ToolExecutionReceipt`/`ToolExecutionContext` contracts here as well.
