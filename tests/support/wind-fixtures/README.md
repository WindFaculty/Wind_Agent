# wind-fixtures

Deterministic, offline test doubles for the WindAgent suites (P11, moved out
of `wind-contracts`). The contract bridge disappeared at P13; production
crates never link fixture code through a feature flag. This crate is the
official fixture exception of the P13 architecture-debt rules.

Contents: `FakeClock`, `DeterministicIds`, `ScriptedModelGateway`,
`FakeToolExecutor`, `WorkerFixture`, `TempWorkspace`, and the legacy
fixture-only request/result vocabulary + ports in `src/legacy.rs`.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| Fake clock behaviour | `src/clock.rs` |
| Deterministic ID sequence | `src/ids.rs` |
| Scripted provider steps / scenario files | `src/provider.rs` |
| Fake tool behaviours (success/failure/timeout/large/cancel) | `src/tool.rs` |
| Worker IPC behaviours (valid/schema/hang/crash/stale) | `src/worker.rs` |
| Isolated temporary workspaces (repo-mini copy) | `src/workspace.rs` |
| Legacy fixture-only request/result shapes and ports | `src/legacy.rs` |
| Re-export surface of the crate | `src/lib.rs` |
| Determinism / isolation / offline matrix | `tests/fixtures.rs` |

## Rules

- Never required by production code: every dependency on this crate is a
  `dev-dependency` (the official fixture exception). No credentials, no network,
  no database server, no Python.
- `repo_root()`/`fixtures_root()` resolve the repository `fixtures/` directory;
  tests must never mutate the developer repository.
- `src/legacy.rs` exists only for the scripted doubles; the canonical model
  vocabulary lives in `wind-model::domain`.

## Test

```text
cargo test -p wind-fixtures --locked   # determinism, isolation, offline matrix
```
