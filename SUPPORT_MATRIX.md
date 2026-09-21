# SUPPORT MATRIX — WindAgent v1 (Private Release)

- **Product version**: `1.0.0`
- **Baseline commit of the historical claim**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Classification**: `DEVELOPMENT_BASELINE` — **not accepted as a product release**.
  P00 (baseline freeze) is in progress and no phase gate has been closed under the
  real-acceptance plan (`WindAgent_Completion_Plan_Real_Acceptance_v3.md`).
- **Signature policy**: `UNSIGNED_PRIVATE_V1` — this is a private personal build.
  It is **not** Authenticode-signed and must never be presented as a signed
  commercial publisher release.

This matrix states what has been accepted on the reference machine and what has
not. The statuses below are **historical WP00..WP13 claims kept for
traceability**; they are not re-verified by P00. The authoritative,
evidence-linked matrix is
`artifacts/product-completion/P00/<run-id>/capability-matrix.md`. A capability
whose production call path does not exist at the current candidate, or whose
test is fixture-only, is not "stable" regardless of the historical label.

A capability that is only proven against fixtures is marked `MOCK_VALIDATED`,
never `STABLE`. A capability whose evidence predates the current candidate and
has not been re-run under its phase gate is `NOT_REVERIFIED`.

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

| Capability | Status | Evidence level | Gate that must re-accept it | Notes |
|---|---|---|---|---|
| Coding | `PILOT_ONLY` | 12-task pilot on `eea879a`; full campaign not run | P14A | P00 baseline fixed the migration checksum; no parity claim |
| VS Code | `NOT_REVERIFIED` | dev-dependency only at current candidate; no production call site | P05 | `wind-integration-vscode` is not in the `wind-host` dependency closure |
| Edge | `NOT_REVERIFIED` | dev-dependency only; no production call site | P06 | `wind-integration-browser` backend is fixture-only in production terms |
| Record 1080p60 | `NOT_REVERIFIED` | capture crate linked but not called from a shipped path | P07, P08 | Requires WGC/WASAPI native acceptance and 120-minute soak |
| Record 1600p60 | `MOCK_VALIDATED` | separate soak design only | P08 | Requires the matching display; never stretched to 16:9 |
| Blender | `NOT_REVERIFIED` | dev-dependency only | P10 | Needs native process acceptance through the host |
| Unreal | `NOT_REVERIFIED` | dev-dependency only | P10, P11 | Needs real editor render and project reopen |
| Unity | `PARTIAL` | discovery/version/batchmode contracts proven | P13A | Live `-batchmode` blocked until an Editor is installed |
| Evolution | `NOT_REVERIFIED` | linked but no shipped call site | P13B | Promotion remains a Khoa decision |
| Installer / upgrade | `NOT_REVERIFIED` | isolated-root flow on the reference machine only | P14B | P00 verified DB migration compatibility (v5→v7) and fresh DB, not packaging |
| Diagnostics / runbook | `NOT_REVERIFIED` | WP14 design | P14B | Redaction proven for the tested paths only |

## P00 baseline findings (this run)

- Migration checksums were checkout-line-ending dependent; a fresh Windows
  worktree could not open a released database. Fixed in `0c0a2b1`
  (`migration::checksum` normalizes CRLF→LF, `migrations/*.sql` pinned to LF).
- The `g04_e2e::e2e_06_cancel_terminates_a_running_process` test, excluded from
  full-suite runs since WA02, passes 5/5 plus the full `g04_e2e` target on the
  P00 candidate; no orphan child processes remain.
- Full workspace suite on the P00 candidate: 1807 passed, 0 failed, 4 ignored
  (3 live-provider tests without a key, 1 ignored doctest).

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

- A clean Windows install on a **separate clean profile / VM** has not been
  executed; the install/uninstall/upgrade flow is exercised on the reference
  machine in an isolated temporary root.
- The public Authenticode signature and the marketplace listing are out of
  scope for the private v1.
- Unity live `-batchmode` is blocked until a supported Editor binary is
  installed (see WP13 handover).
- The supervisor release code still carries the historical
  `StableProductReady` classification (`apps/supervisor/src/baseline.rs`); the
  release decision is deferred to P14B and must not be read as an accepted
  product claim.
