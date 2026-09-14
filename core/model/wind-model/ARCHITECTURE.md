# wind-model — Architecture

## Authority

| Decision | Owner | Notes |
|---|---|---|
| Request/response contract validity | `src/domain/request.rs`, `src/domain/response.rs` | `validate()` before any resolution or dispatch |
| Capability gate (UNKNOWN is unsupported) | `src/domain/capability.rs` | rejects before any network call |
| Stream commitment | `src/streaming/assembler.rs` | first user-visible content commits; reasoning never does |
| Terminal stream outcome | `src/streaming/assembler.rs`, `src/application/attempt.rs` | exactly one Completed/Error/Cancelled outcome |
| Provider-instance selection | `src/routing/instance.rs` | exact model pin wins over alias resolution |
| Provider-option protocol agreement | `src/routing/options.rs` | options never cross protocol families |
| Retry/fallback policy | `src/application/gateway.rs` | only before commitment; bounded attempts |
| Effective timeouts | `src/routing/timeouts.rs`, `src/application/gateway.rs` | request overrides instance; gateway caps overall |
| Budget/cost gate | `src/application/gateway.rs` (`check_budget`) | requested > limit rejects pre-dispatch |
| Bounded concurrency | `src/application/limits.rs`, `src/application/attempt.rs` | permit retained until worker terminates |
| Usage reconciliation | `src/domain/response.rs` (`Usage::reconciled`) | missing values stay UNKNOWN, never zero |
| Pricing provenance | `src/domain/pricing.rs`, `src/catalog/static_catalog.rs` | UNKNOWN pricing refuses a configured cost cap |
| Credential resolution | `ports::CredentialResolver` | implemented by the composition root; material is redacted/zeroized |
| Provider transport | `ports::ProviderPort` | implemented by adapters (`wind-providers`) |

Pipeline (G03 §25, unchanged by the P05 move):

```text
validate contract -> resolve model -> resolve instance -> capability gate
  -> budget gate -> provider-option gate -> reserve concurrency
  -> resolve credential -> ProviderPort -> normalize stream -> reconcile usage
```

Retry/fallback are legal only while the stream is uncommitted. After
commitment the gateway terminates with the single terminal error it already
surfaced.

## Dependency direction

```text
kernel  <-  domain/  <-  catalog/  <-  ports/  <-  routing/  <-  streaming/  <-  application/
```

- Files under `src/domain/` and `src/ports/` must not import outer capability
  modules; enforced by `tests/architecture/module_boundaries.rs`.
- The crate is forbidden to depend on `wind-providers`, `wind-secrets`,
  `wind-storage`, `rusqlite`, `reqwest`, `tokio` or OS APIs. Verified by the
  per-crate policy in `apps/cli/src/deps.rs`.
- File-size policy: every production file is `<= 700 LOC`.
- Compatibility bridges re-export explicitly (no glob re-exports):
  `wind-model-gateway`, `wind-model-catalog`, `wind-contracts::{model,dto}`.
  They contain no owner logic and disappear at P13.
- The model protocol JSON schema is generated from `src/schema.rs` (P11) and
  verified against `schemas/model-protocol.schema.json` by
  `tests/model_schema_drift.rs`.

## Runtime invariants kept by this capability

| Invariant | Where |
|---|---|
| G04 #2: reasoning counts as stream activity | `application/attempt.rs` (any observed event refreshes activity), `openrouter` parser tests |
| G04 #2: reasoning never commits and never becomes content | `streaming/assembler.rs` |
| G04 #5: exactly one terminal stream outcome | `application/attempt.rs` + `application/gateway.rs` (no duplicate Error after commitment) |
| I03: no stream stitching after commitment | `application/gateway.rs` (`failure.committed` → return) |
| I04: provider fields schema-validated | `domain/request.rs` (`ProviderOptions::validate`) |
| I05: gateway never executes a tool | no tool executor exists in this crate |
| I13: fragmentation does not change canonical output | `streaming/assembler.rs` (accumulators keyed by index) |
| I14: missing usage is UNKNOWN, never zero | `domain/response.rs`, tests in `catalog` and `gateway_pipeline` |
| I16: reasoning not duplicated across field variants | parser tests in `wind-providers` |
| I19: no credential in logs/artifacts | `domain/credential.rs` (redacted Debug/Display/serde), gateway error tests |

## Ports (implemented outside this crate)

```text
ports::provider_port::{ProviderPort, AdapterRequest, StreamSink}  → wind-providers / adapters/providers
ports::credential_port::CredentialResolver                        → composition root / adapters/secrets
```

## Decomposition note (P05)

P05 gathered `wind-model-gateway` (968 LOC service), `wind-model-catalog` and
`wind-contracts::model` into this crate, split the gateway into
`application/{gateway,attempt,config,error,limits,metrics}`, moved the model
domain into `domain/*` and inverted the credential dependency behind a port so
core never depends on `wind-secrets` (a cycle through `wind-contracts` would
otherwise be unavoidable).
