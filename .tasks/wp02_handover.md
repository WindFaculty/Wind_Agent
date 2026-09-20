# WP02 Handover — Provider thật, multimodal và quản lý chi phí

- Task: `WP02-PROVIDER-ROUTING-COST`
- Baseline commit: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- Date: 20/09/2026 (Asia/Ho_Chi_Minh)
- Status: implemented, `cargo check --workspace` clean, `cargo test` 100% (one documented pre-existing timing failure excluded)

## 1. Files read (key)

- `WindAgent_Product_Plan_eea879a_v1.md` (§8 WP02), `product-audit-eea879a-20260920/FINDINGS.md` (FND-08), `.tasks/wp02_task.md`
- `services/router/wind-router/src/{production.rs, router.rs, dispatch.rs, pool.rs, state.rs, protocol.rs, lib.rs}`
- `services/router/wind-model/src/{catalog/static_catalog.rs, catalog/mod.rs, domain/{capability,access,pricing,response,error}.rs}`
- `services/router/wind-model/src/routing/{options.rs, access.rs, candidate.rs}`
- Test patterns: `services/router/wind-router/tests/{router_production_config.rs, router_quota_pool.rs}`, `tests/system/wp01_foundation.rs`
- Architecture gate: `tests/architecture/file_size.rs`, `architecture-debt.toml`

## 2. Files modified / added

| File | Change |
|---|---|
| `services/router/wind-router/src/production.rs` | **FND-08 fix.** `validate_config` now keys duplicate detection on the unique provider **instance id**, tracks provider **identities** separately and lets credentials reference a shared identity. Added `BudgetLayer` (`cap_usd`, `max_inflight`), always attaches a `BudgetLedger` + `CatalogCostEstimator` in `build_service`. `summarize` adds `provider_identities`, `budget_cap_usd`, `budget_max_inflight`. |
| `services/router/wind-router/src/budget.rs` | **New.** `BudgetLedger`, `BudgetPolicy` ($20 / 2 in-flight), `Reservation`, `BudgetError`, `BudgetSnapshot`, `CostEstimator`, `CatalogCostEstimator`, `BudgetHold` + `reserve_budget`. Enforces `settled + reserved_inflight + reserved_retry + unresolved_upper_bound <= cap`; abandoned reservations stay as a conservative unresolved upper bound. |
| `services/router/wind-router/src/runner_support.rs` | **New.** Moved dispatch-completion/timeout/pool-feedback helpers out of `router.rs` to keep it under the 1000-LOC architecture ceiling. |
| `services/router/wind-router/src/router.rs` | `RouterService::{with_budget, budget}`; runner reserves before dispatch, settles on success (`usage.cost_usd`, else reserved upper bound) via RAII `BudgetHold`, and refuses dispatch when the ledger blocks. |
| `services/router/wind-router/src/state.rs` | `RequestScope` carries `token_budget` so the ledger can reserve on `input + max_output` tokens. |
| `services/router/wind-router/src/lib.rs` | Export `budget` module + `runner_support`. |
| `services/router/wind-router/Cargo.toml` | Register the external `wp02_provider_cost` system test target. |
| `services/router/wind-model/src/catalog/target_models.rs` | **New.** Five WP02 target models (deepseek/glm/qwen omni/qwen max/gemini), xKiro + Google provider identities, `TARGET_MODEL_IDS`, fail-closed `unverified_role_capabilities`, and their unit tests. |
| `services/router/wind-model/src/catalog/static_catalog.rs` | `ProviderProtocol::Google` variant; append target models/providers via `target_models`; `target_models()` + `target_model_checklist()` helpers. |
| `services/router/wind-model/src/catalog/mod.rs` | Re-export `target_models` items. |
| `runtime/wind-runtime/src/composition/providers.rs` | Handle `ProviderProtocol::Google` with an explicit "not implemented" error (never silently treat Google as OpenRouter). |
| `tests/system/wp02_provider_cost.rs` | **New.** 6 gate tests. |

No user-facing documentation was edited or deleted. No secret/API key is logged or committed.

## 3. Behavior before → after

| Requirement | Before | After |
|---|---|---|
| **1. FND-08 duplicate provider** | `production.rs:355` rejected a second instance whose `provider.provider` repeated, so 4 xKiro models could not be declared. | Duplicate detection is on the unique **instance `id`**; many instances share one provider identity, and instances/credentials may share one `quota_group` and `credential_id`. A duplicate instance id or credential id is still refused precisely. |
| **2. Model metadata / checklist** | No xKiro or Google provider; no target role models. | `xkiro/deepseek-v4.1-flash`, `xkiro/glm-5.3-flash`, `xkiro/qwen3.8-omni-flash:free`, `xkiro/qwen3.8-max:free`, `google/gemini`. TEXT is declared supported; STREAMING/TOOLS/VISION/STRUCTURED_OUTPUT are explicitly `CapabilitySupport::Unknown` (never inferred from `:free`/`max`/`omni`). Cost class stays `Unknown`. Google is its own `ProviderProtocol`, rejected for dispatch until probed. |
| **3. Retry owner & error taxonomy** | Phase 4 already classified failures; WP02 had no regression gate. | Verified by tests: 400/InvalidRequest is terminal after exactly one physical attempt; 401/403 quarantines the key (one attempt, no loop); 429 records the pool cooldown and retries once it elapses, preserving the logical request id. |
| **4. Budget reservation ($20 cap)** | Only a per-request `gateway.max_estimated_cost_usd`; no shared campaign ceiling and no in-flight budget gate. | `BudgetLedger` reserves before dispatch: `settled + reserved_inflight + reserved_retry + unresolved_upper_bound <= 20`, default 2 in-flight system-wide. Success settles the observed cost; a stopped runner keeps the reserved upper bound. Production always attaches it (scripted/free models estimate 0). |
| **5. Test suite** | None for WP02. | `tests/system/wp02_provider_cost.rs`: the 5 required scenarios plus a 401/403 no-loop test. |

## 4. Test results

Command:

```powershell
cargo check --workspace
cargo test -p wind-model -p wind-router
cargo test -p wind-router --test wp02_provider_cost
cargo test --workspace -- --skip e2e_06_cancel_terminates_a_running_process
cargo test -p wind-architecture-tests --test file_size
```

| Command | Exit | Result |
|---|---:|---|
| `cargo check --workspace` | 0 | clean, no warnings |
| `cargo test -p wind-model -p wind-router` | 0 | all green (lib + integration) |
| `cargo test -p wind-router --test wp02_provider_cost` | 0 | **6 passed; 0 failed** |
| `cargo test --workspace -- --skip e2e_06…` | 0 | 195 binaries, **1519 passed; 0 failed; 3 ignored** |
| `cargo test -p wind-architecture-tests --test file_size` | 0 | **1 passed** (all production files ≤ 1000 LOC) |

WP02 gate tests (`tests/system/wp02_provider_cost.rs`):

1. `test_multi_model_same_provider_allowed` (FND-08)
2. `test_duplicate_instance_id_rejected`
3. `test_budget_cap_reservation_enforced`
4. `test_error_taxonomy_invalid_payload_fails_immediately`
5. `test_rate_limit_backoff_and_cooldown`
6. `test_auth_error_does_not_loop_the_same_key`

Additional unit coverage: `wind-router::budget` (cap, retry cushion, in-flight ceiling, abandoned→unresolved, unknown-cost=0, duplicate id) and `wind-model::catalog::target_models` (presence + fail-closed capabilities).

## 5. Known gaps & next step

- **Google wire path is not implemented.** `ProviderProtocol::Google` exists so the profile is honest, but `build_service`/`build_gateway` reject a Google instance rather than routing it through the OpenRouter adapter. The native-vs-compatible decision and adapter belong to the WP02 probe (plan §3).
- **Target models are metadata-only.** Offline-first: no live probe ran, so tools/vision/streaming are `Unknown` (the capability gate rejects them before any network call) and cost is `Unknown` (denied by the default access policy). A real probe must record evidence before any live dispatch.
- **Budget input estimate uses `token_budget.max_input_tokens`** (no tokenizer); callers must supply a conservative input bound. Unknown pricing reserves zero and is still denied by the access policy, so the ledger never invents a price.
- **Settlement uses provider `usage.cost_usd`** when present, else the reserved upper bound (conservative). The ledger is in-process only; durable ledger/backoff across restart (plan §6/§7) is not done.
- **RPM/TPM/RPD admission and pinned config snapshot** for in-flight requests (plan §6) remain for a later WP.
- **Pre-existing timing failure** `runtime/wind-runtime/tests/g04_e2e.rs::e2e_06_cancel_terminates_a_running_process`: the task reaches `Failed` before the 100 ms cancel lands (unrelated to WP02, no runtime code touched; documented in WP01). Excluded from the workspace run as before.

Next: **WP03** consumes the provider/instance/model/credential separation and the budget ledger when wiring the real goal-execution path.
