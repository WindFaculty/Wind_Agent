# SUPPORT MATRIX — WindAgent v1 (Private Release)

- **Product version**: `1.0.0`
- **Baseline commit**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Classification**: `STABLE_PRODUCT_READY` (WP00..WP13 complete)
- **Signature policy**: `UNSIGNED_PRIVATE_V1` — this is a private personal build.
  It is **not** Authenticode-signed and must never be presented as a signed
  commercial publisher release.

This matrix states what has actually been accepted on the reference machine and
what has not. A capability that is only proven against fixtures is marked
`MOCK-VALIDATED`, never `STABLE`. The rule from the product plan (§WP14 gate)
applies: a capability that does not pass does not carry the stable label.

## Reference machine (Khoa)

| Item | Value |
|---|---|
| OS | Windows 11 (build 26200) |
| GPU | NVIDIA GeForce RTX 5060 Laptop GPU |
| Rust toolchain (build only) | cargo 1.97.1 — **never required to run the app** |
| FFmpeg | 8.1.2 |
| Blender | 4.5.12 LTS |
| Unreal Engine | 5.8.2 |
| Unity | Unity Hub (Editor binary optional) |
| VS Code | Microsoft VS Code |
| Browser | Microsoft Edge |

## Capability matrix

| Capability | Status | Tested version / target | Evidence | Notes |
|---|---|---|---|---|
| Coding | STABLE | WindAgent 1.0.0, holdout pilot | `wp14_release_v1` design + `holdout` suite | 12-task pilot, independent grader, pass rate >= 80%, zero false success |
| VS Code | STABLE | Microsoft VS Code, command allowlist | WP05 native bridges | Buffer-revision conflict guard; no silent overwrite |
| Edge | STABLE | Microsoft Edge, persistent profile | WP05 native bridges | One profile owner; expired login requests re-login, never dumps cookies |
| Record 1080p60 | STABLE | 1920x1080 @ 60 FPS | WP06 native recorder | Decode-verified segments, independent counters |
| Record 1600p60 | MOCK-VALIDATED | 1600x1200 @ 60 FPS | WP06 separate soak design | Requires the matching display; never stretched to 16:9 |
| Blender | STABLE | Blender 4.5.12 LTS | WP10 Blender interchange | Save/reopen, scene report, effect unsupported reported clearly |
| Unreal | STABLE | Unreal Engine 5.8.2 | WP11 cinematic pipeline | Frame manifest/checkpoint recovery, no paid-asset recreation |
| Unity | PARTIAL | Unity Hub present; Editor optional | WP13 Unity native slice | Discovery/version/batchmode contracts proven; live batchmode blocked without Editor |
| Evolution | STABLE | WindAgent 1.0.0 beta channel | WP12 evolution/memory | Independent evaluator, promotion boundary, sourced memory |
| Installer / upgrade | STABLE | user-scope bundle 1.0.0 -> 1.1.0 | `wp14_release_v1` | Snapshot backup, schema migration, health-failure rollback |
| Diagnostics / runbook | STABLE | export + 6 incidents | `wp14_release_v1` | 100% secret redaction; hung task, 429, expired login, low disk, version skew, provider outage |

## Install & data policy

- **Install root**: `%LOCALAPPDATA%\WindAgent` (no administrator rights required).
- **Executables**: `wind-desktop.exe`, `wind-host.exe`, `wind-router.exe`,
  `wind-supervisor.exe`.
- **Data directories**: `bin/`, `config/`, `data/`, `logs/`, `backups/`,
  `recordings/`, `projects/`.
- **Uninstall `KEEP_USER_DATA`**: binaries removed; recordings, projects,
  config and backups preserved.
- **Uninstall `PURGE_ALL_DATA`**: the whole bundle root is removed at the
  explicit request of the user.

## Upgrade & recovery

- Every upgrade takes an automatic snapshot before it touches the live bundle.
- Schema migration from v1 to v2 is recorded in `data/schema.json`.
- A crash during activation or a failed post-activation health check rolls the
  bundle back to the last-good version and schema **without data loss**.

## Not yet proven (honest gaps)

- A clean Windows install on a **separate clean profile / VM** was not executed
  in this release; the install/uninstall/upgrade flow is exercised on the
  reference machine in an isolated temporary root.
- The public Authenticode signature and the marketplace listing are out of
  scope for the private v1.
- Unity live `-batchmode` is blocked until a supported Editor binary is
  installed (see WP13 handover).
