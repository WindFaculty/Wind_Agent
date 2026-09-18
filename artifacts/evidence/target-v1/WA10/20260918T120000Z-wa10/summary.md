# WA10 — Production, nâng cấp và vận hành phục hồi (evidence summary)

- Run: `20260918T120000Z-wa10`
- Plan: WA10.P1–P6, baseline WA09 `66bc2fa`
- Status: **PASS** (6/6 gate WA10-T01..T06, offline)

## Phạm vi đã triển khai

| Khu vực | Module | Nội dung |
|---|---|---|
| Supervisor bootstrap | `apps/supervisor/src/bootstrap.rs` | `verify_artifacts`, `bootstrap` (INTEGRITY_FAILED/SIGNATURE_MISSING/UNHEALTHY/NO_ARTIFACTS), `safe_diagnostics` redact |
| Supervisor health | `apps/supervisor/src/health.rs` | readiness/liveness, crash-loop window, `ResourceReport`, slow consumer |
| Supervisor updates | `apps/supervisor/src/updates.rs` | precondition matrix, `drain_or_pin`, `apply_update` atomic, `uninstall_plan` |
| Supervisor recovery | `apps/supervisor/src/recovery.rs` | `IncidentKind` runbook, `emergency_stop` giữ ledger, unknown effect held |
| Platform backup | `platform/wind-platform/src/backup/mod.rs` | manifest đa store, hash verify, secret excluded mặc định |
| Platform restore | `platform/wind-platform/src/restore/mod.rs` | isolated restore, invalidate lease, rebuild index, `reconcile_effects` |
| Evaluation release | `evaluation/wind-evaluation/src/release/mod.rs`, `release/soak.rs` | S01–S16 aggregation, maturity downgrade, soak bounded |
| System gates | `tests/system/{installation,upgrade,restore,soak}/gates.rs` | WA10-T01..T06 |

## Gate matrix

| ID | Tình huống | Test | Kết quả |
|---|---|---|---|
| WA10-T01 | Clean install, tampered artifact, uninstall | `wa10_t01_clean_install_blocks_tampering_and_keeps_data_on_uninstall` | PASS |
| WA10-T02 / S14 | Restore khi external effect unknown | `wa10_t02_restore_holds_an_unknown_external_effect_instead_of_replaying_it` | PASS |
| WA10-T03 / S13 | Upgrade crash + schema rollback | `wa10_t03_a_crash_at_any_upgrade_boundary_keeps_release_and_schema_consistent` | PASS |
| WA10-T04 / S15–S16 | Soak + resource exhaustion + compaction | `wa10_t04_soak_stays_bounded_and_preserves_pins_grants_and_goals` | PASS |
| WA10-T05 | Emergency stop + supervisor recovery | `wa10_t05_emergency_stop_and_recovery_preserve_the_ledger` | PASS |
| WA10-T06 | Toàn bộ S01–S16 trong scope | `wa10_t06_every_in_scope_scenario_has_a_runner_and_unsupported_is_named` | PASS |

## Bất biến đã chứng minh

1. Artifact sai hash không bao giờ được activate (`INTEGRITY_FAILED`).
2. Restore không bao giờ blind-replay external effect `OUTCOME_UNKNOWN` (`blind_replay_free`).
3. Crash ở mọi `UpdatePhase` trả về last-good release/schema xác định.
4. Emergency stop dừng work và thu hồi credential nhưng **không** xóa operation ledger.
5. `NOT_RUN`/`BLOCKED` không tính pass; capability thiếu evidence bị downgrade và ghi rõ.

## Tài liệu vận hành

`docs/operations/target-v1/{installation,upgrade-rollback,backup-restore,recovery-runbook,incident-response,support-matrix}.md` và `docs/adr/ADR-019-production-release-and-installer.md`.

## Unknowns

Xem `manifest.json` → `unknowns`.
