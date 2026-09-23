# CUA-02 before/after regression

| State | Command and prerequisites | Result |
| --- | --- | --- |
| Baseline `df83f940` | Build `wind-integration-blender` binary, then `cargo test --workspace --locked` with Windows profile and Git metadata access. | 1,754 passed, 9 ignored, 210 suites. |
| CUA-02 isolation router patch | Same build and full test command in the integration worktree. | 1,759 passed, 9 ignored, 210 suites; exit 0, 341.61 s. |

The five extra passing tests are router unit cases: first compatible selection, unavailable/preparation fallback, policy denial without fallback, unmet network isolation, and disposable desktop refusal. No baseline test was deleted, ignored or weakened. `cargo check --workspace --locked` also passed. The real AppContainer integration suite separately passed with 6 tests and one ignored child helper. Fixture/router tests are not evidence of a real Cua Sandbox, Driver, Desktop or Edge runtime.
