# wind-router

Standalone model router service (ADR-017). It owns the **logical request
lifecycle** — admission, dispatch, retry/fallback, deadline, durable
persistence and one committed outcome — behind a loopback REST + SSE contract,
and ships `RouterModelPort`, the `ModelPort` client Wind uses to reach it. Phase
3 added the shared **credential pool**: many keys are selected by quota group,
priority and concurrency, cooled down per key/group, and probed half-open. Phase
4 adds the **wait-based dispatch loop** with a canonical failure table, a dual
attempt budget, session fairness and a bounded wait queue. Phase 7 hardening
adds the production composition (`WIND_ROUTER_CONFIG`), retention pruning,
fail-closed bind security, the version handshake and the metrics surface.

The service never executes tools and never hands provider credentials to Wind.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Mở file |
|---|---|
| Wire DTOs: `CreateRequest`, `RequestStatusResponse`, `RequestState`, `SubmitOutcome`, `API_VERSION` | `src/protocol.rs` |
| Credential pool: `CredentialConfig`, quota groups, cooldowns, concurrency, half-open probe leases, audit | `src/pool.rs` |
| Credential config parsing/validation cho `WIND_ROUTER_CONFIG` | `src/credential_config.rs` |
| `DispatchPolicy` (dual attempt budget, backoff, bounded queue), the canonical failure table, the session-fair transport gate | `src/dispatch.rs` |
| Budget crash-injection points (`WIND_ROUTER_FAULT_POINT`) | `src/fault.rs` |
| Typed provider errors: kind taxonomy, `default_retryable`, `AttemptRecord`, `FailurePhase` | `wind-model/src/domain/error.rs` |
| SQLite store (WAL): requests, attempts, events, ownership + fencing + terminal prune | `src/persistence.rs` |
| DDL / schema của store | `src/persistence/schema.rs` |
| Durable `RequestRegistry`, state machine, event log and startup recovery sweep | `src/state.rs` |
| `RouterService`, the `RouterBackend` seam, the wait-based generation-fenced dispatch loop and `resume` | `src/router.rs` |
| Blocking-pool helper cho `spawn_blocking` gateway | `src/runner_support.rs` |
| Request id generation / idempotency key | `src/ids.rs` |
| axum REST/SSE surface, local-token gate, version gate, `/v1/meta`, `/metrics`, `/v1/admin/prune` | `src/http.rs` |
| `RouterClient` (REST/SSE) and `RouterModelPort` (`ModelPort`) | `src/client.rs` |
| Blocking `RouterAdmin` facade for `wind router …` | `src/admin.rs` |
| `WIND_ROUTER_CONFIG`: provider instances, credential pool, access policy, profiles | `src/production.rs` |
| Cost budget accounting / journal | `src/budget.rs`, `src/budget_journal.rs` |
| Quota scope (key/group) semantics | `src/quota_scope.rs` |
| Six-level timeout profile + stream progress | `src/timeout.rs`, `src/progress.rs` |
| SSE/report rendering cho CLI | `src/report.rs` |
| `RetentionPolicy` for terminal request data | `src/retention.rs` |
| `validate_bind_security` (non-loopback requires a token) | `src/security.rs` |
| Counters/gauges + Prometheus text exposition | `src/metrics.rs` |
| Network/loopback detection cho bind security | `src/network.rs` |
| Single-writer lock quanh store | `src/writer_lock.rs` |
| Standalone binary: scripted backend or production config, recovery + periodic prune | `src/main.rs` |

## Persistence schema (SQLite, WAL)

| Table | Contents |
|---|---|
| `router_requests` | payload, state, deadline, `next_eligible_at_utc`, `committed`, `attempts_count`, `owner_generation`, committed outcome / error |
| `router_attempts` | one physical dispatch: provider/model, `credential_ref` (reference only), outcome (`Running`/`Completed`/`Failed`/`Interrupted`/`UnknownOutcome`), `error_kind`, `usage_json` |
| `router_events` | append-only canonical log; `(request_id, seq)` is the SSE cursor |
| `router_ownership` | `service_id` lease + `owner_generation` fencing token |

`PRAGMA journal_mode = WAL`, `synchronous = NORMAL`, `foreign_keys = ON`. No
secret/API key/reasoning content is written to the attempt log.

## Credential pool and quota (Phase 3)

Each `CredentialConfig` names a `secret_ref` (a reference, never the value), a
provider, a `quota_group`, a `priority`, a per-key `concurrency_limit`, an
`allowed_models` glob list and `enabled`. Selection là thuật toán bảy bước
(filter by provider/model, drop disabled or auth-quarantined keys, drop
keys/groups in cooldown, enforce per-key and per-group concurrency, order by
priority, round-robin (least-in-flight) across equal priority, and otherwise
report `next_eligible_at_utc` or a concrete `RateLimitExhausted`).

- **Quota group:** a rate limit cools the whole group (keys sharing one GCP
  project stay together); independent groups are unaffected. The group limit is
  the sum of its enabled members' concurrency limits.
- **Auth isolation:** a 401/403 quarantines only the failing key; the provider
  and its sibling keys stay usable (`clear_quarantine` is the operator
  override).
- **Half-open probe lease:** when a cooldown elapses exactly one probe is
  granted, carrying `probe_lease_expires_at_utc`. A crashed probe or a router
  restart cannot leave a probe "in flight" forever — after the timeout the slot
  is reclaimed and a new probe allowed.
- **Wait, don't burn budget:** with a pool attached, the runner acquires a
  credential before opening any attempt. Waiting for a cooldown or a free slot
  records `WaitingRetry` with `next_eligible_at_utc` and opens no attempt
  (ROUTER-09); once eligible it resumes automatically.
- **No secrets:** only `credential_id` and `quota_group` enter audit events,
  attempt rows and logs.

## Wait-based dispatch (Phase 4)

The runner is a state-and-time aware loop instead of a one-shot dispatch. Every
failed attempt is classified from the canonical `ProviderErrorKind`:

| Event / error | Behaviour |
|---|---|
| Rate limit (429/quota/overload) | Cool the key **and** its quota group, try an independent key; if none, `WaitingRetry` until `next_eligible_at_utc` (inside the deadline). Waiting costs no attempt budget. |
| Transient network / 5xx | Retry with bounded exponential backoff + jitter; a `Retry-After` hint is a floor (never shortened), bounded by the request deadline. |
| Phục hồi transport OpenRouter-compatible | Bật `service.dispatch.alternate_stream_on_transient = true` để luân phiên SSE và JSON buffered sau lỗi transient có HTTP status, trước commitment. Giữ nguyên model, messages, tools và generation; vẫn chịu giới hạn attempt, quota và deadline. Mặc định tắt. |
| Auth (401/403) | Quarantine that key and switch to a valid one; the failing key is never retried. |
| Invalid payload (400) | Terminal `InvalidRequest`; never cycles other keys. |
| Context overflow | Terminal immediately, so Wind can compact/trim the context. |
| Deadline elapsed | Terminal `Expired`; no attempt is scheduled past the deadline. |
| Post-commitment failure | Terminal `Interrupted`; never retried or stitched. |

`DispatchPolicy` adds a **dual budget** (`max_total_attempts`,
`max_attempts_per_key` — spent keys are excluded from selection), a **bounded
wait queue** (`max_pending_requests`; over the ceiling `POST` returns 503
`queue_full`), and a **session-fair transport gate**: turns are granted
round-robin by `session_id`, and a turn is held only while a blocking provider
worker is actually running — cooldown and backoff sleeps release both the turn
and the credential lease. Every wait observes the `CancelToken`, so cancel or
expiry interrupts a long cooldown immediately.

**The cause survives every synthesis.** A request that ends after its budget or
its pool is spent reports a synthesized error, and so does a request whose later
attempts were all skipped because the provider scope was cooling. In both cases
the synthesized error carries the real failure's `http_status`, `provider_code`
and retry hint (`runner_support.rs`: `budget_exhausted_error`,
`pool_unavailable_error`, `remember_cause`). A summary that reached no provider
— no status, no code — never replaces an answer the router already holds, so
"out of credit" is never reported as "routes exhausted".

## Lifecycle and recovery

```text
Queued -> Running -> Succeeded
          Running -> WaitingRetry -> Queued
          Running -> RecoveryRequired -> Queued | Failed
Queued | WaitingRetry | Running -> Cancelled | Expired
```

On start the service bumps `owner_generation` and sweeps the store: `Running`
requests become `RecoveryRequired`; committed ones fail
`InterruptedDuringExecution`, uncommitted ones re-queue if the deadline holds
(else `Expired`), `WaitingRetry` keeps its cooldown, `Queued` past deadline
expires. `RouterService::resume` dispatches the recovered work. Every write
carries its dispatch generation, so a stale attempt can never append an event or
commit an outcome under a newer generation.

## HTTP contract

```text
POST /v1/model-requests                create or replay by idempotency key
GET  /v1/model-requests/{id}           status + committed outcome
GET  /v1/model-requests/{id}/events    SSE, replayable from ?after_seq=N
POST /v1/model-requests/{id}/cancel    idempotent cancel (durable)
GET  /v1/meta                          api_version + service_version
GET  /metrics                          Prometheus text (counters + gauges)
POST /v1/admin/prune                   retention prune over terminal requests
GET  /health/live, /health/ready       liveness / readiness (+ version)
```

- Same `idempotency_key` + same `payload_hash` -> the existing request (200/201).
- Same `idempotency_key` + different `payload_hash` -> 409 Conflict.
- SSE frames: `id: <seq>`, `event: model_event`, `data: <canonical ModelStreamEvent>`.
- `/v1/*` and `/metrics` require `Authorization: Bearer <WIND_ROUTER_TOKEN>` when
  a token is set; clients send `x-wind-router-api: 1` and get `426` on mismatch.

## Run

```powershell
$env:WIND_ROUTER_ADDR="127.0.0.1:8099"    # default
$env:WIND_ROUTER_TOKEN="local-secret"     # required for non-loopback binds
$env:WIND_ROUTER_DB=".wind/router.db"     # default; created if missing
$env:WIND_ROUTER_CONFIG=".wind/router.json"  # production: providers + pool + access
$env:WIND_ROUTER_SCENARIO="text-basic"    # offline backend (no config)
cargo run -p wind-router
```

## Chạy test

```powershell
cargo test -p wind-router --locked
```

`tests/router_contract.rs` proves the Phase 1 contracts end-to-end over real
HTTP/SSE. `tests/router_persistence_and_recovery.rs` proves the Phase 2
recovery contracts against a file-backed store: restart while Queued/Succeeded/
Running(post-commitment)/WaitingRetry, durable cancel, event-cursor replay and
no-secret persistence, plus generation fencing. `tests/router_quota_pool.rs`
proves the Phase 3 pool contracts: 429 switches to an independent key, a shared
quota group cools together, all-cooling waits then resumes, auth isolates one
key, concurrency never exceeds the limit, the probe lease auto-revokes, and the
audit trail never leaks a secret. `tests/router_dispatch_wait.rs` proves the
Phase 4 wait-based dispatch: the 429 switch-key/wait/succeed chain, transient
5xx backoff, payload/context terminal failures, deadline expiry while waiting,
immediate cancel of a long cooldown, session fairness, the transport-slot
lifecycle, the per-key attempt budget and the bounded-queue overload path.
`tests/router_stream_timeouts.rs` proves the Phase 5 bounds.

Phase 7 adds the integration acceptance layer:

- `tests/router_phase7_integration.rs` — the twelve mandatory scenarios
  (Retry-After, independent vs shared quota groups, all-cooling resume, auth
  isolation, pre/post-commitment failure, truncated tool-call stream, restart
  while waiting/streaming/stored, lost-submit reconnect, cancel race, paid
  fail-closed, store write failure, transport that refuses to stop).
- `tests/router_phase7_multiprocess.rs` — a real `wind-router` process serving
  several concurrent clients, and kill/restart recovery across processes.
- `tests/router_production_config.rs` — `WIND_ROUTER_CONFIG` loading, pool
  selection and fail-closed validation.
- `tests/router_retention.rs` — age/count pruning keeps active requests.
- `tests/router_live_smoke.rs` — live provider smoke (ignored; credential
  required), driven by `scripts/router-live-smoke.ps1`.

Operations and migration/rollback documentation lives in
`docs/operations/router_configuration.md`,
`docs/operations/router_migration_and_rollback.md` and
`docs/operations/router_live_smoke.md`.

## Status

Phase 1: contract + service skeleton. Phase 2: SQLite persistence + restart
recovery. Phase 3: shared credential/quota pool with quota groups, half-open
probe leases and wait-based `WaitingRetry` scheduling. Phase 4: the full
wait-based dispatch loop — canonical failure table, dual attempt budget,
session fairness, bounded queue and cancellable waits. Phase 5: six-level
timeout profile + stream progress. Phase 6: Wind client/CLI integration.
Phase 7: the twelve mandatory integration scenarios, multi-process kill/restart
tests, and the configuration / migration / rollback documentation.

Phase 7 hardening: production composition (`production.rs`), retention pruning,
fail-closed bind security, version handshake (`/v1/meta`, `x-wind-router-api`),
Prometheus metrics (`/metrics`) and the live smoke harness. Abandoned workers
now keep their transport slot and credential lease until they actually return,
so the physical concurrency ceiling holds even for a hung provider.
