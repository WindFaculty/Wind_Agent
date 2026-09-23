# CUA-02 isolation routing evidence

The router unit tests use controlled backends solely to verify selection logic. They cover first compatible selection, unavailable probe then next candidate, eligible preparation failure then next candidate, policy denial with no fallback, unmet network isolation with no downgrade, and refusal to claim a disposable desktop from AppContainer. These tests do not claim Cua VM acceptance.

Commands in the CUA worktree:

| Command | Result |
| --- | --- |
| `rtk cargo test -p wind-security --locked` | 29 passed across 5 suites after the extra disposable-desktop test. |
| `rtk cargo test -p wind-adapters --test tool_pipeline --locked` | 16 passed. |
| `rtk cargo check --workspace --locked` | Passed in the CUA worktree after the patch. |
| `rtk cargo test -p wind-adapters --test windows_sandbox --locked` with Windows profile access | 6 passed, 1 ignored; real AppContainer suite. |
| `rtk cargo build -p wind-integration-blender --bins --locked` | Passed; existing P03 prerequisite. |
| `rtk cargo test --workspace --locked` with Windows profile and Git metadata access | **1,759 passed, 9 ignored, 210 suites.** Baseline was 1,754 passed and 9 ignored; the five added passing tests are the new router cases. |

Fallback eligibility is typed (`BackendUnavailable` and `PreparationFailed`). `PolicyDenied` stops selection. An unmet required capability is never routed to a weaker backend. `FullAccess` remains an explicit sandbox profile and is not a router fallback. There is no Cua VM candidate in production, so AppContainer unavailability fails closed.
