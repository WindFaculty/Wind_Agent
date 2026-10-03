# wind-router — architecture

## Authority

Capability owner: `router` → `wind-router`, dùng chung `CAPABILITY.toml` với
`wind-model` (`services/router/CAPABILITY.toml`).

- Owns the **request lifecycle**: one logical request -> N physical attempts ->
  exactly one committed outcome; queue, retry/fallback, deadline, cancellation,
  durable persistence and restart recovery.
- Owns the provider adapters and (later) the credential/quota pool. Provider
  secrets never leave this process; the store keeps only a `credential_ref`.
- Does **not** own the task lifecycle, tool execution, context assembly or
  persistence of turns — those stay in Wind (`wind-agent`).

## Layers

```text
protocol.rs     wire vocabulary (pure DTOs, no transport) + API_VERSION
pool.rs         CredentialPool: quota groups, cooldowns, concurrency, probe leases, audit
credential_config.rs  parse/validate one credential entry from WIND_ROUTER_CONFIG
dispatch.rs     DispatchPolicy, canonical failure table, session-fair transport gate
fault.rs        ProviderErrorKind -> canonical router failure classification
persistence.rs  RequestStore (rusqlite, WAL): requests/attempts/events/ownership + prune
persistence/schema.rs  DDL + migration for the store
state.rs        RequestRegistry (state machine + event log + recovery sweep + Notify)
router.rs       RouterService + RouterBackend seam + wait-based generation-fenced runner
runner_support.rs  spawn_blocking helper for the blocking gateway
ids.rs          request id / idempotency key generation
http.rs         axum adapter over RouterService (private router; only `serve` is public)
client.rs       RouterClient (HTTP/SSE) + RouterModelPort (wind-agent ModelPort)
admin.rs        blocking RouterAdmin facade for the CLI
production.rs   WIND_ROUTER_CONFIG -> providers + per-credential gateways + pool + access
budget.rs       cost budget accounting
budget_journal.rs  durable budget journal
quota_scope.rs  key/quota-group scope semantics
timeout.rs      six-level timeout profile
progress.rs     stream progress accounting
report.rs       SSE/report rendering for the CLI
retention.rs    RetentionPolicy (age/count bounds for terminal requests)
security.rs     validate_bind_security (non-loopback binds require a token)
network.rs      loopback detection for bind security
writer_lock.rs  single-writer lock around the store
metrics.rs      RouterMetrics counters/gauges + Prometheus exposition
```

`RouterBackend` is the dispatch seam: production uses the `wind-model`
`ModelGatewayService`; tests inject deterministic backends. `run_with_credential`
adds the pool's `credential_id` for a credential-aware backend while defaulting
to `run` so Phase 1/2 backends are unchanged. `wind-router` never filters
provider errors itself — it stores and forwards the canonical `ProviderError` /
`AttemptRecord` vocabulary, and feeds rate-limit/auth kinds back into the pool.

## Invariants enforced here

- One logical request has exactly one committed outcome (ROUTER-01). A restart
  never produces a second final outcome (ROUTER-08).
- Only the backend retries; the client only reconnects with `after_seq`
  (ROUTER-02/ROUTER-05). Reconnect replays the authoritative log; it never
  creates an attempt.
- Cancel is idempotent, effective while queued or streaming, and durable across
  restart (ROUTER-07): a cancelled request can never become `Succeeded`.
- Post-commitment failures are terminal; no stream is replayed or stitched
  (ROUTER-06). A crash mid-stream records the attempt as `UnknownOutcome` and
  fails the request `InterruptedDuringExecution`.
- Attempts from an older `owner_generation` can never append events or commit
  results for a newer generation (fencing).
- SSE payloads are the canonical `ModelStreamEvent` JSON verbatim, so CLI
  renderers and crash helpers need no second dialect.
- Credential selection is explainable and secret-free: only `credential_id` and
  `quota_group` are recorded, in attempts, audit events and logs (ROUTER-03).
- Waiting for a credential never opens an attempt, so it never consumes the
  physical-attempt budget (ROUTER-09). The request parks in `WaitingRetry` with
  `next_eligible_at_utc` and resumes automatically. A waiting request also
  releases its transport turn, so "waiting" and "running" never share a slot.
- A session-fair transport gate admits turns round-robin by `session_id`, so one
  task cannot monopolize the pool, and a saturated bounded queue sheds new
  logical requests (HTTP 503) instead of growing memory without bound.
- A half-open probe is single-flight per key and quota group and its lease
  carries an expiry, so a crashed probe or a restart cannot wedge the pool.
- A worker that ignores cancellation past the cleanup grace is abandoned: the
  request is finalized with a typed timeout immediately, but the worker keeps
  its transport turn and credential lease until it actually returns. Physical
  provider concurrency therefore never exceeds the configured ceilings; a truly
  stuck worker is only recovered by restarting the service.
- Retention never deletes a non-terminal request: age/count pruning applies to
  terminal rows (and their attempt/event rows) only.
- A non-loopback bind without a token is refused at startup (`security.rs`,
  enforced by the binary and by `http::serve`/`spawn`).
- `/v1/meta` and the `x-wind-router-api` header pin the wire version: a
  mismatched client gets `426` before authentication; `/metrics` exposes the
  counters and gauges without any secret.

## Wait-based dispatch (Phase 4)

`router.rs::run_request` is one loop per logical request. It acquires a
session-fair transport turn from `dispatch::DispatchScheduler`, selects a
credential from the pool (excluding keys that already spent their per-key
budget), opens exactly one physical attempt, dispatches on the blocking pool and
classifies the outcome with `dispatch::classify_failure`:

```text
RateLimit        record cooldown (key + quota group), switch key, else wait
Transient        exponential backoff + jitter (Retry-After is a floor)
Authentication   quarantine the key, switch key, never retry the same key
InvalidRequest   terminal `InvalidRequest`; no key cycling
ContextOverflow  terminal; Wind compacts the context
Cancelled        terminal `Cancelled`
Committed        terminal `Interrupted`; never retried or stitched
Fatal            terminal; another credential cannot fix it
```

Waiting for a cooldown/backoff **drops both the transport turn and the
credential lease** before sleeping, so a parked request holds no provider slot
(ROUTER-09). Waiting never opens an attempt (`begin_run_scoped` is the only
budget-consuming call), is cancellable (`sleep_backoff`/`wait_for_pool_change`
observe the `CancelToken`), and is bounded by the absolute request deadline. The
dual budget caps total attempts and per-key attempts; a saturated bounded queue
is shed at admission (`SubmitOutcome::Rejected` -> HTTP 503) before a runner is
spawned.

Tùy chọn `service.dispatch.alternate_stream_on_transient` chỉ áp dụng cho
provider protocol `openrouter`. Sau lỗi transient có HTTP status trước commitment,
runner thay đổi `provider_options.stream` cho attempt tiếp theo: SSE → JSON buffered
→ SSE. Cùng logical request giữ nguyên model, messages, tools, generation và hash
payload đã submit. Adapter JSON kiểm tra envelope và tool arguments trước khi emit
event; tool index và usage được giữ nguyên qua canonical stream. Không phát lại
stream committed, không retry kết quả transport không xác định; không tăng budget
và không đổi key để vượt quota. Test: `tests/router_transport_recovery.rs`.

## Credential pool internals

`CredentialPool` is an `Arc`-shared, `Mutex`-guarded map of per-key and
per-quota-group state (`cooldown_until_utc`, `active_in_flight`, `recovering`,
probe lease, auth quarantine). `acquire` is the seven-step selector; it returns a
`CredentialLease` (RAII slot release), a `Wait { next_eligible_at_utc, reason }`
or an `Unavailable { PoolError }`. The runner loops on `Wait`, parking the
request, until the cooldown/slot frees or the deadline is exceeded (then a
concrete `RateLimitExhausted`). State is in-memory for the single router
instance; request-level wait state (`next_eligible_at_utc`) is durable in
SQLite, so a restart resumes the wait.

## Concurrency

- `RequestStore` owns one `rusqlite::Connection` behind a `Mutex`; every method
  is a short transaction and cross-process writers use WAL with a busy timeout.
- `RequestRegistry` caches only live `CancelToken`s and a `tokio::sync::Notify`;
  all mutations `notify_waiters`, and SSE readers replay the log then wait, so no
  event is missed and no busy-poll happens.
- The blocking gateway runs on `spawn_blocking` under its dispatch generation;
  the runner records the single outcome when it returns. A supervisor timer maps
  the time budget to a durable `Expired`.

## Startup recovery

`RouterService::open` -> `RequestRegistry::recover` bumps the ownership
generation and sweeps `Running` -> `RecoveryRequired`, `WaitingRetry`, `Queued`
as described in the README, then `RouterService::resume` dispatches the recovered
work on the Tokio runtime.

## Boundaries

- `tokio`/`reqwest`/`axum`/`rusqlite` are owned by `wind-adapters`,
  `wind-platform` and `wind-router` only (see
  `tests/architecture/forbidden_imports.rs` and the `wind-router` policy in
  `apps/cli/src/deps.rs`).
- No infrastructure type appears in the public surface (`RequestStore` exposes
  no rusqlite type).
