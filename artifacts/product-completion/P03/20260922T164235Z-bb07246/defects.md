# P03 defects

## D1 — intermediate full-suite failure: stale generated schema (fixed before candidate)

- **Symptom**: `p03-full-regression-rerun` (started 2026-09-22T16:45:30Z) exited 101.
  `wind-protocol --test schema_drift` failed with
  `schema drift detected for ["control-envelope.schema.json"]; regenerate with WIND_SCHEMA_WRITE=1 ...`.
- **Root cause**: the P03 protocol change (`protocol/wind-protocol/src/control.rs`, new
  `integration_status`/credential methods) had been made in the working tree, but the committed
  `schemas/control-envelope.schema.json` had not been regenerated yet. The drift test correctly
  detected the mismatch; it was not a product bug.
- **Fix**: regenerate the schema (`WIND_SCHEMA_WRITE=1 cargo test -p wind-protocol --test schema_drift`)
  and commit the regenerated file as part of the P03 candidate `bb07246` (schema file mtime 2026-09-22 23:53 local,
  commit 2026-09-23 00:07 local).
- **Verification**: `cargo test -p wind-protocol --test schema_drift --locked` passes on the clean
  candidate tree (4/4), and `p03-full-regression-final` (started 16:54:08Z) passed with exit 0.
- **History**: the failed rerun log is preserved at `runner/p03-full-regression-rerun/`; it was not
  deleted or relabelled.

No other defect was found in P03 scope.
