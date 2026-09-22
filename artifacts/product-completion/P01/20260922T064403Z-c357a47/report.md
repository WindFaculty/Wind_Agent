# P01 handover — durable execution, cancellation, and crash recovery

- **Run ID:** `20260922T064403Z-c357a47`
- **Candidate:** `WORKTREE@c357a473ebf0e28d2b56b9fb7d2862cca3433aef`
- **Branch:** `integration/p00-baseline`
- **Verdict:** **PASS**

## Outcome

All mandatory P01 acceptance scenarios A01–A10 pass through the production
`wind-host` process, Windows named pipe, durable SQLite state, real child-process
tool execution, and verifier execution. The deterministic scripted provider is
used only at the controlled external model boundary, as permitted for P01.

The final acceptance target reports **11 passed, 0 failed, 0 ignored** in
29.77 seconds. There is no lost accepted task, no duplicate external effect,
exactly one terminal outcome in cancellation races, stale lease generations are
rejected, and the control plane remains responsive during a long operation.

## Production changes covered

- SQLite migration `0008_control_execution_lifecycle.sql` adds durable lifecycle,
  lease/generation, effect receipt, verification, cancellation, and terminal data.
- Control protocol, repository, runtime execution service, composition, and
  facades expose and persist execution lifecycle state.
- Idempotency payload conflicts preserve their typed rejection instead of being
  converted to a generic internal error.
- Crash recovery reconciles committed acceptance, external effects, verifier
  results, leases, and terminal persistence across host process restarts.

## Verification

| Scope | Result |
|---|---:|
| P01 process acceptance | 11 passed, 0 failed |
| `wind-adapters` unit regression | 71 passed |
| `wind-runtime` unit regression | 35 passed |
| `wind-protocol` unit regression | 9 passed |
| `wind-host` locked build | PASS |

The global formatting check remains red on pre-existing repository-wide drift;
it is recorded as non-gating debt, not hidden or counted as a pass.

## Reproduce

```powershell
cargo build -p wind-host --locked
cargo test -p wind-host --test p01_execution_lifecycle --locked -- --test-threads=1
cargo test -p wind-adapters --lib --locked
cargo test -p wind-runtime --lib --locked
cargo test -p wind-protocol --lib --locked
```

## Decision

**P01 PASS. P02 is unlocked.** The worktree has intentionally not been committed;
the candidate identity and executable hash are preserved in `manifest.json`.
