# P01 defects

## D1 — the fake control client invented an operation for a lifecycle create (fixed in the candidate)

- **Symptom**: `FakePlane::create_task_raw` returned `ACTIVE` plus
  `execution.operation_id = cex_fake_1` for any goal, while the host's `task_create` returned
  `CREATED` with no operation. The audit (F-01) named this a direct false positive for the default
  mission flow.
- **Root cause**: the test double encoded the intended behavior instead of the host contract, so
  the desktop tests could not observe the create-only defect.
- **Fix**: the P01 contract replaces the hidden execution trigger. `FakePlane::mission_submit`
  returns an acceptance and `FakePlane::create_task` returns `CREATED` with no execution, matching
  the host.
- **Verification**: `cargo test -p wind-desktop --locked` (45 library tests) and the real
  `p01_desktop_mission` acceptance, which no longer depends on the double.

## D2 — the onboarding dependency probe launched Edge and VS Code (fixed in the candidate)

- **Symptom**: running the real dependency probe (`AppCore::onboarding`) opened Edge windows and
  could surface VS Code; observed during P01 test runs.
- **Root cause**: `read_version` spawned every detected tool with `--version`, discarded stdout and
  always returned `None` — it could never report a version, so its only effect was launching the
  application. Edge treats the unknown flag as a launch request; VS Code's launcher can behave the
  same and outlive the probe.
- **Fix**: `apps/desktop/src/onboarding.rs` probes the filesystem only and reports no version until
  a non-launching probe exists (e.g. PE file version info).
- **Verification**: `cargo test -p wind-desktop-app --test p04_desktop_alpha --locked p04_a01`
  passes with the real probe, and the observed Edge/VS Code process count is unchanged across the
  run.

No other defect was found in P01 scope.
