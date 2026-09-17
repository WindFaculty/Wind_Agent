# Shim registry

Every compatibility shim must have a consumer list and a removal phase. A shim
forwards to exactly one implementation; it never becomes a second
source-of-truth. This file is updated in the same change that adds or removes a
shim.

## Active shims

None. WA02 moved crates with `git mv` and kept the existing package names, so
no forwarding shim was required and every consumer imports the owner directly.
There is no `wind-*` re-export crate with a second implementation.

## Legacy exceptions (not shims)

| Item | State | Consumer | Removal phase | Notes |
|---|---|---|---|---|
| `adapters/wind-adapters` | centralized adapter crate, still active | `runtime/wind-runtime`, `services/router/wind-router`, integration tests | **WA03** (per-capability split) | God-package (948 graph nodes / 28 test targets). It implements the durable side of every capability but owns no business state machine or write authority. It must not gain a second write owner before the split. See `adapters/CAPABILITY.toml` (`legacy = true`, `split_deadline = "WA03"`). |
| `tests/system/` | not present | — | n/a | Only `tests/architecture/*.rs`, registered through `crates/wind-architecture-tests`, exists. |

## How to add a shim

1. Add the shim with a single forward target and no independent logic.
2. List it here with its consumers and a concrete removal phase.
3. Prove old and new paths have identical semantics with a contract test.
4. Remove it once `rg` shows zero active consumers and the contract tests pass.
