# P36 — Model Cost / Access Policy (implementation notes)

Status: implemented and verified (continues P35 provider reliability routing).
Authority ADR: `docs/adr/ADR-016-model-cost-access-policy.md`.
Live evidence: `benchmark_runs/terminal_bench_2_1/p36_smoke/SMOKE_SUMMARY.md`.

## Problem

P35 routes through provider reliability (retry, cooldown, circuit, budget) but
has no notion of model pricing. A paid model can be selected as a fallback and
dispatched silently. WindAgent must default to free models only, and paid
models may only enter the candidate list after an explicit, provider+model
scoped, persisted authorization.

## Existing abstractions reused

| Concern | Existing abstraction | Change |
|---|---|---|
| Canonical model metadata | `catalog::ModelRecord` / `ResolvedModel` | additive `cost_class: ModelCostClass` field |
| Pricing provenance | `domain::pricing::Pricing` | new pure `pricing_cost_class()` normalizer |
| Model id / provider id | `domain::provider::{ProviderId, ModelId}` | reused |
| Candidate build + pre-dispatch gates | `routing::candidate::build_candidates` / `RouteCandidate` | access decision + cost-class ranking |
| Dispatch loop diagnostics | `application::dispatch`, `AttemptRecord` | additive `cost_class` / `access_skip_reason` fields |
| Reliability policy config | `application::config::GatewayConfig` | new `access: ModelAccessPolicy` field |
| Provider config | `wind-platform` `[gateway]` / `[agent]` layers | new optional `[routing.cost]` layer |
| Error taxonomy | `ProviderErrorKind` (additive only) | new `MODEL_ACCESS_DENIED` variant |
| CLI contract | `wind models`, `wind providers` | additive `cost_class` / access fields (no credential data) |

No new catalog subsystem: the canonical descriptor (`ModelRecord`) is the
normalization target; provider-specific pricing parsing stays in the provider
layer that produces records.

## New types

```text
domain/access.rs     ModelCostClass, CostRoutingMode, UnknownCostPolicy,
                     PaidModelAuthorization, ModelAccessSkipReason, AccessDecision
routing/access.rs    ModelAccessPolicy, ModelAccessPolicyHandle, PolicySnapshot
```

`ModelAccessPolicy` is per-request snapshotted (`PolicySnapshot`) so a config/UI
change mid-request cannot change eligibility between retries of one logical
request; `ModelAccessPolicyHandle` owns the revision counter.

## Candidate gate position

```text
Request
  -> resolve model/provider
  -> candidate builder (configured order)
  -> access/cost eligibility   (NEW: snapshot, per candidate)
  -> capability gate           (existing)
  -> budget gate               (existing)
  -> cost-class ranking        (NEW: authorized paid never precedes free)
  -> dispatch loop             (P35: health, credential, ledger, retry/fallback)
```

Denied candidates stay in the candidate list marked `CandidateAccess::Denied`
so the exhaustion summary shows *why* they were not called (matching how
`preflight_error` already works). They never reach adapter lookup, credentials,
health or the attempt ledger: zero network dispatch and zero physical-attempt
budget consumption.

## Config compatibility

`[routing.cost]` is optional and additive. Absent means:

```text
mode = free_only
unknown_model_policy = deny
authorized_paid_models = []
```

which is the new intended default (documented behavior change). Old P35
`providers.toml` files load unchanged.

## Out of scope

- Frontend/UI. Only the backend/domain/config contract is designed now.
- Dynamic provider catalog refresh (no live `/models` fetch exists yet); the
  free/paid classification of a static record is data produced by the provider
  metadata layer and validated against verified USD pricing.
- Any change to P35 retry/fallback/health/circuit/replay semantics.

## Implementation checklist (done)

```text
[x] ModelCostClass / CostRoutingMode / UnknownCostPolicy / PaidModelAuthorization
[x] ModelAccessSkipReason / AccessDecision            domain/access.rs
[x] ModelRecord.cost_class + pricing_cost_class + catalog validation
[x] ModelAccessPolicy / PolicySnapshot / ModelAccessPolicyHandle
[x] candidate access gate + cost-class ranking (routing/candidate.rs)
[x] dispatch skip (zero network + zero budget) + typed diagnostics
[x] AttemptRecord.cost_class / access_skip_reason (additive)
[x] ProviderErrorKind::MODEL_ACCESS_DENIED (additive, PolicyDenied public code)
[x] [routing.cost] config layer + safe JSON + tests
[x] runtime composition + ModelFacade access contract + `wind models`/`providers`
[x] tests: domain unit, policy unit, candidate unit, 18 integration (COST-01..12),
    platform config, P35 regression updated and green
[x] docs: ADR-016, ARCHITECTURE.md, provider examples
[x] evidence: 2-task live smoke (2/2, paid dispatch 0) + FREE_ONLY 10-task canary
```

