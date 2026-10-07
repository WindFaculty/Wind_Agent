# TASK.md — desktop/07-settings

Task ID: `desktop/07-settings`
Branch: `desktop/07-settings`
Base SHA: `460431984dd7b58e31d9ad1197b58bb0e451be8e`

## Goal

Make Desktop settings real and honest (`wind_agent_v1.md` sections 16, 36). Every
setting must carry scope, source of truth, requires-restart / hot-reload
semantics, and owner, and the runtime must actually consume what the UI says is
saved. Eliminate "UI says saved but runtime never sees it".

## Owned files

- `apps/desktop-app/src/commands/settings.rs`
- `apps/desktop-app/src/core.rs` (settings persistence path only)
- `apps/desktop-app/src/core/settings_diagnostics.rs`
- `apps/desktop-app/src/features/settings/**`
- `apps/desktop-app/tests/**` (settings-specific)
- `runtime/wind-runtime/src/control/**` (add `settings_set` method + handler)
- `core/protocol/wind-protocol/src/control.rs` (add `SettingsSet` ControlMethod)
- `docs/desktop/**` (findings only)

## Allowed shared files

- `apps/desktop-app/src/main.rs` (only if already-registered command signatures change — expect none)
- `runtime/wind-runtime/src/control/contract.rs`
- `config/*.toml` handling code under `infrastructure/platform/wind-platform/src/configuration/**` (read-only projections expected; no writes unless proven safe)

## Forbidden files

- `apps/desktop-app/src/shared/**` — frozen TS contract (`settings.ts`, `bindings.ts`, `commands.ts`)
- `apps/desktop-app/src/app/bootstrap/mocks.ts` — foundation file (remove settings registrar only if it exists there; otherwise leave)
- Worktrees other than `D:\code_ca_nhan\WindAgent-wt-07-settings`
- `apps/desktop-app/src/app/**`, `src/layouts/**`, `src/styles.css`

## Contracts

- `apps/desktop-app/src/shared/types/settings.ts` — frozen `SettingDescriptor`
  (`scope/source/requiresRestart/hotReload/owner/notConsumedReason`) and the 6
  `settings_*` command payloads. DO NOT CHANGE.
- Rust command arity must match Foundation stubs so `tests/ui_contract.rs` stays green:
  - no `query`: `settings_catalog_get`, `settings_storage_get`, `settings_updates_get`, `settings_about_get`
  - `query: Option<Query>`: `settings_value_set`, `settings_reset_section`

## Implementation

1. `settings_catalog_get`: real catalog assembled from desktop app settings
   (`desktop-app.json`), host config files (read-only projections), and honest
   entries carrying `notConsumedReason` where nothing consumes the value.
2. `settings_value_set`: persist app-scoped values through the AppCore save path
   (atomic write, fix two-instance race if cheap); runtime-scoped values go
   through a new `settings_set` ControlMethod + handler that hot-applies what the
   host can safely apply; restart-required values persist honestly and the
   descriptor says `requiresRestart: true`; unconsumable values carry
   `notConsumedReason`.
3. `settings_reset_section`: restore defaults for a section.
4. `settings_storage_get`: real disk usage (walk dirs, sum bytes/files) for
   runtime data / cache / asset storage / recording storage roots + free/total
   disk for the data drive; nulls where a root does not exist.
5. `settings_updates_get`: honest `state: "unsupported"` with a message.
6. `settings_about_get`: real versions (APP_VERSION, host, router if config,
   DB schema/migration, build digest), null where unknown.
7. Wire frontend: delete settings handlers from
   `features/settings/mocks/index.ts`; move vitest fixtures to
   `features/settings/mocks/test-only.ts` (imported by tests only);
   `app/bootstrap/mocks.ts` must not reference them. Rebuild
   `features/settings/settings.test.tsx` assertions from the real catalog.
8. Rust unit tests: catalog assembly/metadata, value persistence round-trip,
   reset, storage report shape, about null-handling. Keep
   `cargo test -p wind-desktop-app` green.

## Tests

- `cargo check -p wind-desktop-app -p wind-runtime -p wind-host --locked`
- `cargo test -p wind-desktop-app --locked -- --test-threads=1` (ui_contract MUST stay green)
- targeted runtime tests touched by `settings_set`
- `cargo test -p wind-architecture-tests --locked --no-fail-fast -- --test-threads=1`
- `npx vitest run` + `npm run typecheck` in `apps/desktop-app`
- `python scripts/generate-capability-catalog.py --check` (only if `CAPABILITY.toml` touched)

## Acceptance

- Every descriptor in the real catalog states real owner, source of truth,
  scope, and real restart/hot-reload semantics.
- Nothing rendered as saved is silently dropped: app values round-trip through
  `desktop-app.json`; runtime values either hot-apply via `settings_set` or the
  descriptor says `requiresRestart: true` with the write persisted.
- No fake data: updates state is `unsupported`; about/storage use `null` for
  genuinely unknown values.
- All gates above green with outputs captured in the branch report.

## Known limitations

- No update feed exists; updates is honestly `unsupported` (`settings_updates`,
  `apps/desktop-app/src/core/settings_catalog.rs:607`).
- Values the host cannot consume at all carry `notConsumedReason` instead of
  being silently accepted (`runtime.budgetCeilingUsd`, `security.privacyMode`,
  `recording.profile`, `general.language`, `appearance.density`,
  `updates.channel`).
- Frontend contract is frozen; no new descriptor fields or commands.

### Final truth (verification run 2026-10-07, worktree desktop/07-settings)

- `settings_set` accepts exactly one key: `runtime.model`
  (`runtime/wind-runtime/src/control/handler/settings.rs:34`). The running host
  cannot rewire its boot composition, so a different model answers
  `applied: false, requires_restart: true`; the desktop app persists the value
  to `config/providers.toml`, which `wind-host` reads on next start. Unknown
  keys are refused with `InvalidCommand`, never silently accepted. A model
  pinned by a Router provider profile is refused by `settings_apply`
  (`settings_catalog.rs:513`) instead of being overwritten.
- `settings_reset_section` restores only writable keys; sections whose rows are
  host-owned projections (general, storage, appearance, integrations, updates,
  diagnostics, about) are a no-op that returns the fresh catalog
  (`settings_catalog.rs:570`).
- With no workspace selected, `runtime.model` persists only to
  `desktop-app.json` (there is no `config/providers.toml` to write yet); once a
  workspace exists the value is written to the host profile
  (`settings_catalog.rs:536-542`).
- `security.privacyMode` and `runtime.budgetCeilingUsd` persist to
  `desktop-app.json` but no runtime path consumes them; their rows say so.
- Storage roots that do not exist / cannot be read report `null` (rendered
  "unknown"); volume free/total come from `volume_bytes`
  (`wind-platform/src/filesystem/space.rs:37`).
- `settings_about_get` reports `null` host/router/local-runtime/database
  versions whenever the process cannot know them (no host reachable, no router
  spawned); `links` is empty because no product URL exists in the repo.
- Integration rows are only emitted while a host is already connected; the
  settings page never spawns one (`settings_catalog.rs:714`).
- Verified gates: `cargo check -p wind-desktop-app -p wind-runtime -p wind-host
  --locked`; `cargo test -p wind-desktop-app --locked -- --test-threads=1`
  (38 lib incl. 9 settings_catalog + ui_contract 5 + p01 1 + p04 5/1 ignored);
  `cargo test -p wind-runtime --locked --lib` (72 pass incl. the new
  `settings_set` test); `cargo test -p wind-protocol` (all pass, schema
  regenerated: `schemas/control-envelope.schema.json` +1 line);
  `cargo test -p wind-platform` (all pass); `cargo test -p wind-desktop`
  (51 pass); `cargo test -p wind-architecture-tests --locked --no-fail-fast`
  (19 pass); `npx vitest run` (112 pass); `npm run typecheck` (clean).
- Environment caveat: the shared `CARGO_TARGET_DIR` is used by several
  worktrees, so cargo served stale artifacts from another checkout until the
  changed sources were touched before a run; the full `cargo test -p
  wind-runtime` (un-gated integration suites) could not link because another
  agent was running `delegation_join_production` from the same target dir. The
  runtime change was verified with the lib target plus the protocol suite.
- `Cargo.lock` was left as committed: `--locked` checks pass with the original
  file. It contained one stale, unreachable `wind-integration-cua` entry (the
  crate is not a workspace member and no `Cargo.toml` references it); a plain
  `cargo` run prunes it, `--locked` does not.

