# P04R acceptance — candidate db6c0e8

Candidate: `db6c0e88c4a332e29314403d4062c0088add0159`, an isolated clean local clone of the P04 working tree with the P04R module refactor. The original working tree remains uncommitted. The clean candidate, binary hashes and acceptance verdicts are recorded in `candidate-manifest.json`.

## Verified progress

- Locked release build of `wind-desktop-app`, `wind-host` and `wind-router`: exit 0. A01 PASS.
- `cargo check --locked --workspace --all-targets`: exit 0. The dependency-direction, file-size and module-boundary architecture suites pass on this SHA. Desktop core and runtime control handler were split into responsibility-named modules; no architecture debt was added.
- `cargo test --locked --workspace --all-targets --no-fail-fast`: exit 1, 173 completed test binaries, 1,708 passed, 45 failed, 8 ignored. A02 FAIL. See `workspace-tests.log` and `workspace-summary.json` for every failed suite and test.

## Remaining failures and limits

- The Windows AppContainer suite still fails before the child can launch. `CreateAppContainerProfile` returns `0x80070002` under this sandbox account. The exact missing Windows resource remains unknown. No registry, ACL, profile or protection changes were made.
- A focused `g04_e2e` rerun shows the coding verifier receives `hard.deny.sandbox_unavailable`, with reason `sandbox profile workspace-write is unavailable for this operation`; the repair budget then exhausts. See `verifier-rerun.log`. This is a concrete causal link for that test and likely explains several similar verification failures, but the other failures still need their own confirmation.
- The workspace run also has failures in credential persistence (`CredWriteW` code 1312), CLI/desktop coding, process lifecycle and plugin dispatch. The full run lacked the debug `wind-blender-plugin.exe`; after building it, the P03 dispatch suite improved to 5 pass, 1 fail. Its remaining `p03_a04_hung_child_tree_is_cleaned_up_without_success` failure says the plugin process is still running. See `p03-plugin-rerun.log`. These are test failures, not accepted as environment passes.
- `cargo-tauri` and `makensis` are unavailable here. No NSIS bundle, shortcut launch or observed Tauri onboarding exists. A03 and A05 BLOCKED.
- The historical live attempt only recorded `User not found.` as its final failure; no provider HTTP status, request ID or redacted response was retained. This run made no live provider call. Provider DNS is unavailable from this environment, and the live test has no approved enforceable cost/request/token ceiling. Provider/account/model/endpoint root cause remains unknown. A04 BLOCKED.

P04R gate FAIL. Do not attach `DESKTOP_CODING_ALPHA` until A01–A05 all pass on a reviewed candidate.
