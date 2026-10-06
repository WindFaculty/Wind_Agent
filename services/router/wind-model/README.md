# wind-model

Model capability (Core V2, P05): the canonical model protocol, the static
catalog, routing/retry policy, stream assembly/commitment and the provider and
credential ports.

The crate depends only on `wind-kernel`. It never imports a provider
implementation (`wind-adapters::providers`), an HTTP client (`reqwest`/`tokio`),
storage (`rusqlite`) or credential material — provider adapters implement
`src/ports/provider_port.rs` and the composition root implements
`src/ports/credential_port.rs`.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| Canonical request / generation / budgets / timeouts | `src/domain/request.rs` |
| Provenance do caller khai báo, truyền riêng khỏi protocol request (P3.4) | `src/domain/provenance.rs`, `src/application/gateway.rs`, `tests/p3_4_caller_provenance.rs` |
| Canonical response / usage / finish reasons | `src/domain/response.rs` |
| Canonical stream events | `src/domain/stream.rs` |
| Provider error taxonomy | `src/domain/error.rs` |
| Cost class / access authorization vocabulary | `src/domain/access.rs` |
| Canonical cancellation token carried on a request | `src/domain/cancel.rs` |
| Capability model + gate (`TEXT`, `TOOLS`, ...) | `src/domain/capability.rs` |
| Chat messages / content blocks / tool schemas | `src/domain/message.rs` |
| Provider / model / instance identity, health | `src/domain/provider.rs` |
| Credential reference + material (redacted) | `src/domain/credential.rs` |
| Pricing + cost estimate (UNKNOWN stays UNKNOWN) | `src/domain/pricing.rs` |
| Catalog records (`ProviderRecord`, `ModelRecord`, aliases) | `src/catalog/static_catalog.rs` |
| Which protocol serves which model | `src/catalog/static_catalog.rs` (`ProviderProtocol`) |
| Explicit target-model allow/deny list | `src/catalog/target_models.rs` |
| Provider port implemented by adapters | `src/ports/provider_port.rs` |
| Credential resolution port | `src/ports/credential_port.rs` |
| Provider-instance selection / pinning | `src/routing/instance.rs` |
| Provider-option protocol agreement | `src/routing/options.rs` |
| Effective timeout resolution | `src/routing/timeouts.rs` |
| Route candidate build + access/cost gate | `src/routing/candidate.rs` |
| Routing budget / loop prevention | `src/routing/budget.rs` |
| Model access policy snapshot | `src/routing/access.rs` |
| Per-instance health + circuit breaker | `src/routing/health.rs`, `src/routing/health/store.rs` |
| Identity key format và confidence policy của model profile | `src/routing/model_profile/identity.rs` |
| Mất telemetry, sink acknowledgement và tail eviction (P3) | `src/application/profile_instrumentation.rs`, `tests/p3_observability_completeness.rs` |
| Retry backoff | `src/routing/backoff.rs` |
| Stream assembler + commitment | `src/streaming/assembler.rs` |
| Gateway pipeline (validate → resolve → gate → dispatch) | `src/application/gateway.rs` |
| One physical attempt + worker/reaper | `src/application/attempt.rs` |
| Retry/fallback loop (failure-aware) | `src/application/dispatch.rs` |
| Gateway config / limits / retry policy | `src/application/config.rs` |
| Gateway error + attempt history | `src/application/error.rs` |
| Bounded concurrency | `src/application/limits.rs` |
| Metrics | `src/application/metrics.rs` |
| Model protocol JSON schema generator | `src/schema.rs` |
| Stream invariants regression | `tests/stream_invariants.rs` |
| Catalog + pricing regression | `tests/catalog_tests.rs` |
| FREE_ONLY access policy regression | `tests/model_access_policy.rs` |
| Provider reliability (cooldown, retry) | `tests/provider_reliability.rs` |

## Ownership

- The model capability owns **stream commitment** and the **one terminal
  outcome** rule: retry/fallback are only possible before commitment.
- Reasoning is stream activity but never user-visible content and never
  commits a stream.
- Usage values missing from the provider stay UNKNOWN; zero is never invented.
- Pricing without provenance is UNKNOWN; a cost cap refuses UNKNOWN prices.
- The gateway never executes a tool and never sees a plaintext credential
  beyond the adapter call.
- Provider brands are catalog data + adapters; core logic only knows
  `ProviderProtocol`, instances and ports.

## Compatibility

P13 removed `wind-model-gateway`, `wind-model-catalog`, `wind-contracts` and
`wind-providers`; callers import `wind_model::*` and
`wind_adapters::providers::*` directly. Since P11 this crate also owns the model
protocol schema (`src/schema.rs` -> `schemas/model-protocol.schema.json`). See
`ARCHITECTURE.md`.

## Chạy test

```text
cargo test -p wind-model --locked           # domain + catalog + stream invariants
cargo test -p wind-adapters --test gateway_pipeline  # gateway + provider matrix
cargo test --workspace --all-features      # behavior is exercised from wind-runtime (G03/G04)
cargo test -p wind-architecture-tests      # dependency direction, file size, boundaries
```
