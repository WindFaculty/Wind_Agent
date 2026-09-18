# evolution — controlled self-evolution in a beta zone

Candidate bundles, experiments against a baseline, health-checked beta
activation with crash-loop rollback, and capability/integration proposals. A
candidate is a proposal plus evidence, never an authority.

See `ARCHITECTURE.md` for authority and invariants, and
`capabilities/evolution/CAPABILITY.toml` for the API, data owner and
dependencies.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | GO TO |
|---|---|
| Candidate manifest fields, digest, lifecycle state machine | `wind-evolution/src/candidates/mod.rs` |
| Hypothesis, experiment plan, budget reservation, baseline comparison | `wind-evolution/src/experiments/mod.rs` |
| Beta activation, health checks, crash-loop detection, rollback | `wind-evolution/src/activation/mod.rs` |
| Capability gap / integration candidate / runtime fix proposals | `wind-evolution/src/proposals/mod.rs` |
| Candidate hashing | `wind-evolution/src/digest.rs` |
| Acceptance gates WA09-T05 | `tests/system/promotion/gates.rs` |
