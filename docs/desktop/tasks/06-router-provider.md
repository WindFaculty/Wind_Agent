# TASK.md — desktop/06-router-provider

Task ID: `desktop/06-router-provider`
Branch: `desktop/06-router-provider`
Base SHA: `460431984dd7b58e31d9ad1197b58bb0e451be8e`

## Goal

Provider / model / credential management for Desktop V1 (`wind_agent_v1.md`
sections 14 and 35) for the 10 provider-side commands:

```text
router_providers_list  router_provider_get   router_models_list
router_credentials_list router_provider_save router_provider_remove
router_provider_select router_provider_probe router_credential_save
router_credential_delete
```

Source of truth: the workspace production router config
`<workspace>/config/router.json` (`WIND_ROUTER_CONFIG`, vocabulary in
`services/router/wind-router/src/production/schema.rs`) plus the OS credential
store (`WindAgent` namespace). Writing that file for the first time is the fix
for the audit's first-run gap: nothing in production wrote it; the status quo
was a single hardcoded `openrouter` onboarding profile.

Branch 05 owns `router_dashboard_get`, `router_requests_list`,
`router_request_get`, `router_health_get`, usage and telemetry; none of those
are implemented here.

## Owned files

```text
apps/desktop-app/src/core/router_v1/**            (new: V1 config + DTO + AppCore)
apps/desktop-app/src/commands/router.rs           (V1 stub -> real for the 10 names)
apps/desktop-app/src/features/router/mocks/**     (split: providers.ts / dashboard.ts
                                                   / fixtures.ts / test-only.ts / index.ts)
apps/desktop-app/src/features/router/router.test.tsx
TASK.md
```

## Allowed shared files (minimal, one-line contracts)

```text
apps/desktop-app/src/core.rs          - `pub mod router_v1;` + re-exports
apps/desktop-app/src/lib.rs           - re-export the V1 query types used by commands
apps/desktop-app/src/app/bootstrap/mocks.ts - registrar switch: registerRouterMocks()
                                      -> registerRouterDashboardMocks() (branch 05's names
                                         stay mocked; branch 06's names go real/Tauri)
architecture-debt.toml                - `wiring_debt.loc` for wind-desktop-app (3952 -> 5813)
```

## Forbidden files

```text
apps/desktop-app/src/bindings.ts, src/commands.ts   (frozen Foundation surface)
apps/desktop-app/src/shared/**                      (Foundation; DTO contracts read-only)
apps/desktop-app/src/main.rs                        (registry unchanged: all 14 already registered)
services/**, runtime/**, infrastructure/**          (read-only reference)
```

## Contracts

- `bindings.ts` command names and arity are frozen. Query payloads arrive as one
  `query` argument; Rust query structs use `#[serde(rename_all = "camelCase")]`.
  Responses are camelCase (`#[serde(rename_all = "camelCase")]` on DTOs), matching
  `shared/types/router.ts`.
- `ui_contract.rs` reconciles the registry (unchanged), `commands.ts` and
  `bindings.ts`; the 10 command fns keep the `query` parameter name.
- Legacy pre-V1 router commands stay registered and untouched.

## Implementation

1. `core/router_v1/mod.rs`: quartermaster DTOs (ProviderSummary, ProviderModel,
   CredentialSummary, ProviderHealthEntry, ProviderDetail) + `AppCore` methods.
   The workspace `config/router.json` is read as `serde_json::Value` and only
   `providers` / `credentials` are mutated, so unknown operator sections
   (`service`, `quota`, `access`, `budget`, …) survive a save.
2. ProviderKind -> protocol mapping (schema-validated):
   `openrouter|openai|anthropic|local|custom` -> `"openrouter"` (OpenAI-compatible
   wire; the endpoint selects the service), `google` -> typed `INVALID` (the
   Google wire path is rejected at build; `production.rs:897-907`).
3. Model resolution: first `StaticModelCatalog::builtin()` record for the provider
   identity, else the app's selected model; blank -> `INVALID` (the production
   `ProviderLayer.model` is required).
4. Credentials: only `credential_id`/`secret_ref` are persisted (`secret://<alias>`);
   the value is written one-way to the OS store (`WindAgent/<alias>`, the same
   target `OsCredentialStore`/host `credential_put` use). `fingerprint` is a
   sha256-derived identifier of `secret://<provider>/<alias>` — never secret
   material. Reads list layers only; presence from the OS store; telemetry
   (`requests24h`, `cost24hUsd`, `lastUsedAt`, health) is branch 05's domain and
   reads as `0`/`null`/`unknown` with the DTO's fixed shape.
5. Probe: the legacy TCP-connect semantics, labeled as such; never an API call.
6. Frontend: split the shared mock file, keep `feature/router/mocks/index.ts` as
   the aggregator with stable names; branch 05 handlers stay registered, the 10
   branch-06 handlers move behind `mocks/test-only.ts` and are no longer
   registered in `app/bootstrap/mocks.ts`.

## Tests

- Rust unit tests: config read/write round-trips (multi-provider, unknown-section
  preservation), save/remove/select, NOT_FOUND/INVALID paths, probe mapping,
  credential save stores only a ref (assert no secret in the JSON/DTO).
- `cargo test -p wind-desktop-app --locked -- --test-threads=1`
- `cargo test -p wind-architecture-tests --locked --no-fail-fast -- --test-threads=1`
- Frontend: `npx vitest run`, `npm run typecheck`.

## Acceptance

All of the above green. Every command below classified REAL/PARTIAL with file:line
in the final report; credential non-disclosure demonstrated by a test that scans
the persisted config and the returned DTOs for the secret string.

## Known limitations

- `router_providers_list.requests24h` is `0` and `health` is `unknown`: durable
  request/health telemetry is branch 05 (`router_health_get`, request store). The
  frozen DTO has no nullable request counter.
- The production `ProviderLayer` does not persist the UI `label`/`kind`/`enabled`
  bits, so reads re-derive them: label from the catalog/identity, kind from the
  provider identity, enabled = declared. A custom provider saved with
  kind=openai reads back as `custom`.
- Saving requires a model: providers without a catalog model fall back to the
  app's selected model. A provider without either is `INVALID` (the sidecar
  cannot represent an instance without a model).
- The running host only picks up a new `config/router.json` after a restart
  (providers/credentials are constructed once; only quota/budget are reloadable
  — `production.rs:656-711`).
- `CredentialSummary.state` maps "OS store unreadable/absent" to `missing`; the
  frozen union has no `unknown`.
- A credential stored by the legacy onboarding path (`WindAgent/openrouter`)
  without a `credentials` layer is not listed; the provider's `credential_ref`
  still resolves it at dispatch. Deleting it through the V1 command requires a
  layer, so the legacy value survives until the legacy command removes it.
- `router_credential_save`/`delete` write the OS store directly (namespace
  `WindAgent`, honoring `WIND_CREDENTIAL_NAMESPACE`), not through a live host
  round trip: the store is the same one the host reads, and it keeps credential
  management working while the host is down. The legacy host path is untouched.
  `credential_put` is therefore not on the branch-06 path; the OS store is the
  one-way boundary instead (same Win32 target `WindAgent/<alias>`).
