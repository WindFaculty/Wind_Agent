# wind-model

Model capability (Core V2, P05): the canonical model protocol, the static
catalog, routing/retry policy, stream assembly/commitment and the provider and
credential ports.

The crate depends only on `wind-kernel`. It never imports a provider
implementation (`wind-providers`), an HTTP client (`reqwest`/`tokio`), storage
(`rusqlite`) or a credential store (`wind-secrets`) — provider adapters
implement `src/ports/provider_port.rs` and the composition root implements
`src/ports/credential_port.rs`.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| Canonical request / generation / budgets / timeouts | `src/domain/request.rs` |
| Canonical response / usage / finish reasons | `src/domain/response.rs` |
| Canonical stream events | `src/domain/stream.rs` |
| Provider error taxonomy | `src/domain/error.rs` |
| Capability model + gate (`TEXT`, `TOOLS`, ...) | `src/domain/capability.rs` |
| Chat messages / content blocks / tool schemas | `src/domain/message.rs` |
| Provider / model / instance identity, health | `src/domain/provider.rs` |
| Credential reference + material (redacted) | `src/domain/credential.rs` |
| Pricing + cost estimate (UNKNOWN stays UNKNOWN) | `src/domain/pricing.rs` |
| Catalog records (`ProviderRecord`, `ModelRecord`, aliases) | `src/catalog/static_catalog.rs` |
| Which protocol serves which model | `src/catalog/static_catalog.rs` (`ProviderProtocol`) |
| Provider port implemented by adapters | `src/ports/provider_port.rs` |
| Credential resolution port | `src/ports/credential_port.rs` |
| Provider-instance selection / pinning | `src/routing/instance.rs` |
| Provider-option protocol agreement | `src/routing/options.rs` |
| Effective timeout resolution | `src/routing/timeouts.rs` |
| Retry backoff | `src/routing/backoff.rs` |
| Stream assembler + commitment | `src/streaming/assembler.rs` |
| Gateway pipeline (validate → resolve → gate → dispatch) | `src/application/gateway.rs` |
| One physical attempt + worker/reaper | `src/application/attempt.rs` |
| Gateway config / limits / retry policy | `src/application/config.rs` |
| Gateway error + attempt history | `src/application/error.rs` |
| Bounded concurrency | `src/application/limits.rs` |
| Metrics | `src/application/metrics.rs` |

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

`crates/wind-model-gateway`, `crates/wind-model-catalog` and the
`wind_contracts::{model,dto}` modules are compatibility bridges (explicit
re-exports, no logic). Since P11 this crate also owns the model protocol schema
(`src/schema.rs` -> `schemas/model-protocol.schema.json`). The bridges disappear
at P13 together with `wind-contracts`. See `ARCHITECTURE.md`.

## Test

```text
cargo test -p wind-model                   # domain + catalog + stream invariants
cargo test -p wind-model-gateway           # gateway pipeline (bridge crate)
cargo test -p wind-providers               # adapter matrix
cargo test --workspace --all-features      # behavior is exercised from wind-app (G03/G04)
cargo test -p wind-architecture-tests      # dependency direction, file size, boundaries
```
