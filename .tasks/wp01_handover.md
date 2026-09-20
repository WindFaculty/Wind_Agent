# WP01 Handover — Stable/Beta foundation & artifact trust

- Task: `WP01-STABLE-BETA-TRUST`
- Baseline commit: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- Date: 20/09/2026 (Asia/Ho_Chi_Minh)
- Status: implemented, `cargo check` clean, `cargo test` 100% (one documented pre-existing timing failure excluded)

## 1. Files read (key)

- `WindAgent_Product_Plan_eea879a_v1.md` (§5.3, §8 WP01), `.tasks/wp01_task.md`
- `product-audit-eea879a-20260920/PLAN_DELTAS.md`, `FINDINGS.md` (provenance gap, FND-02)
- `platform/wind-platform/src/{isolation/*, backup/mod.rs, restore/mod.rs, filesystem/handle_relative.rs, database/hash.rs}`
- `apps/supervisor/src/{lib.rs, baseline.rs (new), bootstrap.rs, releases.rs, promotion.rs}`
- `capabilities/workspace/wind-workspace/src/worktrees/mod.rs`
- `tests/system/{beta_isolation,promotion,restore,installation}/gates.rs`
- Architecture/ownership rules: `tests/architecture/*`, `apps/cli/src/deps.rs` (POLICIES)

## 2. Files modified / added

| File | Change |
|---|---|
| `platform/wind-platform/src/launch/mod.rs` | **New.** `ArtifactPin`, `LaunchManifest`, `VerifiedLaunch`, `LaunchVerify::{Allowed,Denied}`, `verify_launch`. Digest binds path → bytes; manifest digest checked first; verified file held open (Windows `FILE_SHARE_READ` only) to close the check-to-use race. |
| `platform/wind-platform/src/isolation/channel.rs` | **New.** `ChannelKind`, `ChannelLayout` (worktree/data/artifact roots, IPC endpoint, Edge profile), `ChannelSeparation`, `SharedLimits` ($20 budget + promotion authority in the trusted zone). |
| `platform/wind-platform/src/isolation/mod.rs` | Export the channel module. |
| `platform/wind-platform/src/lib.rs` | `pub mod launch;` + re-exports. |
| `apps/supervisor/src/baseline.rs` | **New.** `BaselineManifest`, `ReleaseClassification`, `ProvenanceDisclosure`, `BaselineRejection`, `verify_baseline`; `write_to`/`read_from` for the immutable release directory. |
| `apps/supervisor/src/lib.rs` | Register `baseline`, re-export its types. |
| `apps/supervisor/Cargo.toml` | Add `serde_json` (already in the workspace lock; not a forbidden external). |
| `tests/system/wp01_foundation.rs` | **New.** 6 gate tests. |
| `runtime/wind-runtime/Cargo.toml` | Register the `wp01_foundation` test target. |
| `Cargo.lock` | Updated for `wind-supervisor -> serde_json`. |

No user-facing documentation was edited or deleted. No secret/API key is logged.

## 3. Behavior before → after

| Requirement | Before | After |
|---|---|---|
| Baseline manifest | Only per-release `ReleaseManifest`; no commit SHA, classification or provenance disclosure. | `BaselineManifest` records `eea879a…`, classification `TECHNICAL_BASELINE`, explicit `219a365` (parent) provenance gap (`legacy_evidence_usable = false`), pins `wind-host`/`wind-cli`/`wind-supervisor` digests, writes/reads an immutable release directory. |
| Stable/beta separation | `ReleaseChannel` enum only; no namespace model. | `ChannelLayout` derives disjoint worktree/data/artifact/IPC/Edge namespaces per channel; `separation_from` reports overlaps; `SharedLimits` keeps budget + promotion in `Supervisor`. |
| Launch verification | `verify_artifacts` compared name→digest strings only (no path, no bytes, no TOCTOU guard). | `verify_launch` hashes the bytes at the pinned path, refuses a rewritten manifest or a digest mismatch with `LaunchVerify::Denied`, and holds the verified handle (Windows share-mode lock) so bytes cannot be swapped before launch. |
| Backup/restore | Primitive existed (`create_backup`/`restore`). | Covered by a WP01 acceptance test: restore into a new root, unknown external effect held (never replayed), leases invalidated, schema/release metadata carried. |

## 4. Test results

Command:

```powershell
cargo check --workspace
cargo test -p wind-runtime --test wp01_foundation
cargo test --workspace -- --skip e2e_06_cancel_terminates_a_running_process
```

| Command | Exit | Result |
|---|---:|---|
| `cargo check --workspace` | 0 | clean, no warnings |
| `cargo test -p wind-runtime --test wp01_foundation` | 0 | **6 passed; 0 failed** in 0.02s |
| `cargo test --workspace -- --skip e2e_06…` | 0 | 194 binaries, **1505 passed; 0 failed; 3 ignored** |

WP01 gate tests:

1. `test_beta_cannot_modify_stable_digest`
2. `test_try_write_protected_root_denied`
3. `test_candidate_cannot_increase_budget_or_self_promote`
4. `test_launch_verification_fails_on_tampered_binary`
5. `test_sample_backup_restore_to_new_root`
6. `test_technical_baseline_manifest_and_provenance` (requirement 1)

## 5. Known gaps & next step

- **Pre-existing timing failure** `runtime/wind-runtime/tests/g04_e2e.rs::e2e_06_cancel_terminates_a_running_process`: the task finishes and is marked `Failed` before the 100 ms cancel lands. Documented as an exception in `.tasks/wa08/wa09/wa10_task.md`; not caused by WP01 (no runtime code touched). It remains a real robustness gap for WP03.
- **Isolation is operational, not an OS security boundary.** `IsolationProfile` still reports same-user separation as weak/restricted; autonomous arbitrary code stays off until an AppContainer/service boundary is verified (plan §5.3).
- **Release directory immutability is contract-level** (`immutable` flag + access matrix), not yet enforced by ACL. Real ACL/handle enforcement belongs with the AppContainer work.
- **Launch verification holds a Windows read/share lock**, which is the strongest guard available without changing the process launcher; wiring `verify_launch` into `wind-supervisor` bootstrap and the integration host is the next integration step.
- **Windows TOCTOU lock assertion is `#[cfg(windows)]`**; the cross-platform path verifies bytes but cannot lock. CI on non-Windows should not treat that as a regression.

Next: **WP02** (provider/catalog/quota/cost), consuming `SharedLimits` and the credential broker boundary established here. WP03 must fix FND-02/FND-03 before any UI work.
