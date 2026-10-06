# CUA-00: WindAgent baseline

## Identity and preservation

- Requested and verified starting SHA: `df83f940be90b21c2802b9df7e49e3885aa353f8` (`feat: Add credential handling and diagnostics scripts`).
- Original checkout: `D:\code_ca_nhan\WindAgent`, branch `integration/p00-baseline`, clean before work and verified clean during baseline testing.
- Isolated worktree: `D:\code_ca_nhan\WindAgent\target\cua-integration-worktree`, branch `integration/cua-runtime-baseline`, created from exactly the requested SHA. It is under Git-ignored `target` and contains test output and these artifacts. No production code was edited for CUA-00.
- Host: Microsoft Windows `10.0.26200.9457` (`cmd /c ver`; Windows 11 build numbering). Toolchain: `rustc 1.97.1`, `cargo 1.97.1`, Node `v22.23.1`, Python `3.12.10`.

## Required build and test commands

| Run | Result | Evidence |
| --- | --- | --- |
| `cargo check --workspace --locked` | PASS; 363 crates compiled; 53.28 s | Terminal result captured during CUA-00. |
| `cargo test --workspace --locked` in restricted tool sandbox | FAIL at `p21_acceptance`: 4 tests could not create `.git/worktrees/cua-integration-worktree/info` due OS access denied. This is an execution-environment permission failure, not an AppContainer result. | Terminal failure recorded during CUA-00. |
| Same test command with Git metadata access | FAIL at `wind-host --test p03_integration_dispatch`: 733 passed, 5 failed, 4 ignored across 86 completed test binaries. The five failed at a common precondition: `wind-blender-plugin.exe` was absent; Cargo suggested `cargo build -p wind-integration-blender --bins`. Duration about 6 min 38 s. | `artifacts/cua-integration/baseline-test-escalated.log` (raw PowerShell log). |
| `cargo build -p wind-integration-blender --bins --locked` | PASS; 15 crates compiled; 8.48 s. | Terminal result captured during CUA-00. |
| `cargo test --workspace --locked` after plugin build, with Git metadata access | All 173 test binaries and 37 doc-test groups reported PASS: 1,754 passed, 0 failed, 9 ignored. Duration about 7 min 22 s. PowerShell redirection reported status 1 despite no test failures in the complete log; the direct run below resolved the ambiguity. | `artifacts/cua-integration/baseline-test-with-plugin.log` (raw PowerShell log). |
| Direct `cargo test --workspace --locked` after plugin build | **PASS, exit 0**: 1,754 passed, 9 ignored across 210 suites in 418.17 s. | `rtk cargo test` terminal summary. |

The counts above are **reproduced on `df83f940`**. Older P04R and other historical numbers were not used.

## Failure inventory and first failing operation

1. **Restricted run, four `p21_acceptance` tests:** `a_wrong_architecture_doc_never_overrides_source_truth`, `every_acceptance_task_plans_with_authoritative_evidence`, `cross_capability_tasks_match_more_than_one_area`, and `acceptance_planning_is_deterministic` in `adapters/wind-adapters/tests/p21_acceptance.rs`. First failing operation: refresh workspace index, which attempted to create Git worktree metadata and received Windows error 5. **CONFIRMED** immediate cause: test runner filesystem permission. With Git metadata access, all five tests in the binary passed. These failures are environmental.
2. **Privileged run, five P03 tests:** `p03_a01_host_dispatches_blender_import_and_export`, `p03_a02_effect_without_receipt_is_reconciled_not_replayed`, `p03_a03_bad_plugin_is_rejected_and_host_stays_healthy`, `p03_a04_hung_child_tree_is_cleaned_up_without_success`, `p03_a05_single_writer_and_stale_owner_fence` in `tests/system/p03_integration_dispatch.rs`, binary `p03_integration_dispatch`. First failing operation: helper at source line 36 checked for `target/debug/wind-blender-plugin.exe` and panicked because it did not exist. **CONFIRMED** prerequisite failure; the binary was then built and the rerun passed this suite. These failures predate Cua integration.

## AppContainer and relevant test inventory

The completed rerun reports PASS for `appcontainer_confines_writes_to_the_workspace`, `appcontainer_denies_network_egress`, `appcontainer_profile_reuse_survives_concurrent_processes`, `appcontainer_token_has_no_network_capability_sids`, `sandbox_plan_never_falls_back_to_unrestricted`, `sandbox_unavailable_fails_closed`, and related unit tests. `appcontainer_child_launch` is intentionally ignored as a helper invoked by the profile reuse test. Therefore an AppContainer failure on this particular host is **not reproduced** at this SHA.

Targeted suites identified: `wind-security --test sandbox_preflight`; `wind-adapters --test windows_sandbox`, `verification`, and `tool_pipeline`; desktop `lease_tests`; browser `browser_actions_tests`; `wind-host --test control_e2e`; `wind-runtime --test control_plane`, `g04_e2e`, and `p20_verification_auto`. These were included in the full workspace run; separate focused test runs may be used when an implementation phase changes them.

## Baseline limitations

- The nine ignored tests include live network/provider smoke tests, one AppContainer child helper, and one doc test. They are not counted as passing acceptance.
- The workspace test command has an undeclared production plugin binary prerequisite for five P03 tests; a plain `cargo test --workspace --locked` on a fresh build tree does not complete successfully until that binary is built.
- Running tests changes generated Tauri schema files in the isolated worktree. These are test-generated changes; the original checkout remains clean.
- The direct command resolved the PowerShell redirection ambiguity: the baseline suite passes when its plugin prerequisite and Git metadata access are present.
