# wind-model — Architecture

## Authority

Capability owner: `router` → `wind-model` (`services/router/CAPABILITY.toml`,
dùng chung với `wind-router`).

| Decision | Owner | Notes |
|---|---|---|
| Request/response contract validity | `src/domain/request.rs`, `src/domain/response.rs` | `validate()` before any resolution or dispatch |
| Capability gate (UNKNOWN is unsupported) | `src/domain/capability.rs` | rejects before any network call |
| Stream commitment | `src/streaming/assembler.rs` | first user-visible content commits; reasoning never does |
| Terminal stream outcome | `src/streaming/assembler.rs`, `src/application/attempt.rs` | exactly one Completed/Error/Cancelled outcome |
| Provider-instance selection | `src/routing/instance.rs` | exact model pin wins over alias resolution |
| Provider-option protocol agreement | `src/routing/options.rs` | options never cross protocol families |
| Canonical provider failure taxonomy | `src/domain/error.rs` | kinds, `FailureScope`, `RetryDirective`; router reads only these |
| Provider failure normalization | adapters (`infrastructure/adapters/wind-adapters/src/providers/normalize.rs`) | HTTP status + error code + narrow body markers; never in the router |
| Provider health / circuit breaker | `src/routing/health.rs` | per-instance cooldowns, half-open probe |
| Model cost class | `src/domain/access.rs`, `src/domain/pricing.rs` | provider metadata normalized to canonical `ModelCostClass`; never a name guess |
| Model access policy | `src/routing/access.rs` | FREE_ONLY default, provider+model paid authorization, per-request snapshot |
| Route candidates + gates | `src/routing/candidate.rs` | access/cost, fallback capability and budget gates before dispatch; stable cost-class ranking |
| Routing budget / loop prevention | `src/routing/budget.rs` | bounded attempts, provider/model switches, no A->B->A |
| Stream failure phase | `src/application/error.rs`, `src/streaming/assembler.rs` | tool-call emission and commitment are terminal |
| Retry/fallback policy | `src/application/dispatch.rs` | failure-aware: only before commitment and only in the directions the canonical kind permits; access denial is checked first |
| Effective timeouts | `src/routing/timeouts.rs`, `src/application/gateway.rs` | request overrides instance; gateway caps overall |
| Budget/cost gate | `src/application/gateway.rs` (`check_budget`) | requested > limit rejects pre-dispatch |
| Bounded concurrency | `src/application/limits.rs`, `src/application/attempt.rs` | permit retained until worker terminates |
| Usage reconciliation | `src/domain/response.rs` (`Usage::reconciled`) | missing values stay UNKNOWN, never zero |
| Pricing provenance | `src/domain/pricing.rs`, `src/catalog/static_catalog.rs` | UNKNOWN pricing refuses a configured cost cap and is denied for routing |
| Credential resolution | `ports::CredentialResolver` | implemented by the composition root; material is redacted/zeroized |
| Provider transport | `ports::ProviderPort` | implemented by adapters (`wind-adapters::providers`) |

Pipeline (G03 §25, extended by P36):

```text
validate contract -> resolve model -> resolve instance -> capability gate
  -> budget gate -> provider-option gate -> resolve concurrency
  -> resolve credential -> ProviderPort -> normalize stream -> reconcile usage

P36 candidate pipeline:
candidate build (configured order) -> access/cost eligibility (policy snapshot)
  -> capability gate -> context/budget gate -> cost-class ranking
  -> dispatch (P35 health, credential, ledger, retry/fallback)
```

Cost policy decides *which* routes may be used; the reliability loop decides
*how* eligible routes retry and fall back. Denied candidates never reach the
adapter, credential, health or attempt ledger (zero network dispatch, zero
physical-attempt budget). `ModelAccessPolicyHandle` publishes revisions; one
logical request keeps its `PolicySnapshot` across all retries/fallbacks.

Retry/fallback are legal only while the stream is uncommitted and only in the
directions the canonical failure kind permits (`RetryDirective`). After
commitment or tool-call emission the gateway terminates with the single
terminal error it already surfaced. Rate limits and provider outages set
per-instance cooldowns that steer every worker in the process (P35, ADR-015).

## Dependency direction

```text
kernel  <-  domain/  <-  catalog/  <-  ports/  <-  routing/  <-  streaming/  <-  application/
```

- Files under `src/domain/` and `src/ports/` must not import outer capability
  modules, i.e. any layer to the right of their own in the graph above, plus the
  workspace layers (`adapters`, `platform`, `execution`, ...). The rule is
  per-layer, not one uniform set: `catalog` is left of `ports`, so
  `ports -> catalog` is legal (`ports/provider_port.rs` uses it), while
  `domain -> catalog` is not. The enforced sets are `OUTER_LAYERS` +
  `LAYER_EDGES` in `tests/architecture/module_boundaries.rs`; those are the
  source of truth for this line, and a recorded exception would appear in
  `architecture-debt.toml` (module boundary section).
- The crate is forbidden to depend on provider implementations, secret stores,
  `rusqlite`, `reqwest`, `tokio` or OS APIs. Verified by the per-crate policy
  in `apps/cli/src/deps.rs`.
- File-size policy: every production file is `<= 1000 LOC`, and `<= 700` is the
  review threshold. What is *enforced* is `tests/architecture/file_size.rs`:
  `> 1000` fails unless the file is listed in `architecture-debt.toml` with a
  `baseline_loc` ceiling it may only shrink from, and the `701-1000` band only
  warns. Files over 700 are therefore tracked by that list, not by this line —
  read `architecture-debt.toml` (file-size section) for the current set.
- The P05–P13 compatibility bridges (`wind-model-gateway`,
  `wind-model-catalog`, `wind-contracts`) no longer exist; callers import
  `wind_model::*` directly.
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
| I14: missing usage is `Estimated` or `UNKNOWN`, never `0` | `domain/response.rs` (`ESTIMATED_COST_SOURCE`, `Usage::reported_cost_usd`), `streaming/assembler.rs` (`apply_usage_estimate`), `wind-router/src/budget.rs` (`BudgetHold::settle`), tests in `usage_estimation` and `catalog` |
| I14: an estimate is never billing evidence | `domain/response.rs` (`reported_cost_usd` refuses `ESTIMATED_COST_SOURCE`), `wind-router/src/budget.rs` (estimated cost stays unresolved for H5) |
| I14: the paid-access gate reads only the catalog, never usage | `routing/access.rs` (`decide_at` → `ModelRecord::effective_cost_class`), `domain/pricing.rs` (`pricing_cost_class`), test `usage_estimation::a_wildly_wrong_estimate_never_moves_the_paid_gate` |
| P35: tool-call emission forbids retry/stitch | `application/error.rs` (`FailurePhase::ToolCallEmitted`), `application/dispatch.rs` |
| P35: rate limits/outages never hammer a provider | `routing/health.rs`, `application/dispatch.rs`, `tests/provider_reliability.rs` |
| P35: exhaustion is one deterministic bounded failure | `application/dispatch.rs` (`exhausted`), `application/error.rs` (`routes` diagnostics) |
| P36: default routing is FREE_ONLY (paid/unknown denied) | `domain/access.rs`, `routing/access.rs` |
| P36: paid dispatch requires provider+model authorization | `routing/access.rs`, `domain/access.rs` (`PaidModelAuthorization`) |
| P36: unknown pricing is denied, never assumed free | `domain/pricing.rs` (`pricing_cost_class`), `routing/access.rs` |
| P36: access policy is snapshotted per logical request | `application/gateway.rs`, `routing/access.rs` (`PolicySnapshot`) |
| P36: denied candidates do zero network/budget work | `application/dispatch.rs`, `tests/model_access_policy.rs` (`COST-11`) |
| P36: `cost_class` never contradicts verified pricing | `catalog/static_catalog.rs` (`validate`) |
| I16: reasoning not duplicated across field variants | parser tests in `infrastructure/adapters/wind-adapters/src/providers/` |
| I19: no credential in logs/artifacts | `domain/credential.rs` (redacted Debug/Display/serde), gateway error tests |

## Ports (implemented outside this crate)

```text
ports::provider_port::{ProviderPort, AdapterRequest, StreamSink}  → wind-adapters::providers
ports::credential_port::CredentialResolver                        → composition root / wind-adapters::secrets
```

## Decomposition note (P05)

### Measurement V2 (P3)

`ModelObservabilitySnapshot` đếm observed/persisted/refused/unconfigured và tail
eviction cho một instrumentation instance. Persisted là acknowledgement của
sink khai durability, chưa phải phép đối chiếu số row SQLite hoặc hóa đơn.
Snapshot đọc atomic riêng nên eventual consistency khi còn request đang chạy.
`NoAttemptSink` khai không durable; không thể biến discard thành persistence
thành công. Facade chỉ expose snapshot cho gateway cục bộ, không đo router ở
process khác. Cost/provenance đầy đủ và cancellation coverage còn cần evidence.

Identity/confidence chuyển sang `routing/model_profile/identity.rs` để giữ file
dưới ceiling của architecture gate. API re-export và format storage key giữ
nguyên; dispatch vẫn ghi key model legacy, chưa đủ nguồn identity để route.

`CallerProvenance` truyền metadata do caller khai báo qua
`ModelGatewayService::stream_with_provenance`, riêng khỏi `ModelRequest` để giữ
schema provider. Mỗi physical attempt giữ cùng metadata, kể cả retry/failure;
giá trị trống thành absent, không suy agent/tool version từ model. SQLite adapter
ghi metadata trong chính raw row (migration 0016). Production caller chưa truyền
metadata này; profile dispatch vẫn dùng key legacy, không tự động route theo nó.

P05 gathered `wind-model-gateway` (968 LOC service), `wind-model-catalog` and
`wind-contracts::model` into this crate, split the gateway into
`application/{gateway,attempt,config,error,limits,metrics}`, moved the model
domain into `domain/*` and inverted the credential dependency behind a port so
core never depends on `wind-secrets` (a cycle through `wind-contracts` would
otherwise be unavoidable).
