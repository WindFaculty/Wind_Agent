# evolution — controlled self-evolution in a beta zone

Candidate bundles, experiments against a baseline, health-checked beta
activation with crash-loop rollback, and capability/integration proposals. A
candidate is a proposal plus evidence, never an authority.

See `ARCHITECTURE.md` for authority and invariants, and
`agent/evolution/CAPABILITY.toml` for the API, data owner and
dependencies.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | GO TO |
|---|---|
| Candidate manifest fields, digest, lifecycle state machine | `src/candidates/mod.rs` |
| Hypothesis, experiment plan, budget reservation, baseline comparison | `src/experiments/mod.rs` |
| Beta activation, health checks, crash-loop detection, rollback | `src/activation/mod.rs` |
| Capability gap / integration candidate / runtime fix proposals | `src/proposals/mod.rs` |
| Candidate hashing | `src/digest.rs` |
| Error taxonomy của crate | `src/error.rs` |
| Acceptance gates WA09-T05 | `tests/system/promotion/gates.rs` |

## Chạy test

```text
cargo test -p wind-evolution --locked
```
