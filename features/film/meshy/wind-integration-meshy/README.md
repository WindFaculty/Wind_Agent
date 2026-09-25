# wind-integration-meshy

WP09 Meshy v2 text-to-3d integration. It owns the *domain* of turning a 3D
asset brief into a reproducible, provenance-carrying artifact:

* `MeshyTransport` / `AssetFetcher` ports (the live HTTP client is an adapter
  concern; the deterministic `FixtureTransport`/`FixtureFetcher` drive CI);
* the task state machine (`Submitted`, `Polling`, `Succeeded`, `Failed`,
  `NeedsAttention`) with persisted external task ids;
* **AC19** — a submit that times out before a `task_id` is *never* retried
  blindly: it becomes `NeedsAttention`, and a persisted id is only ever
  resumed, never re-created (no duplicate billable job);
* `AssetManifest` with sha256 per file, credits, rights/provenance evidence and
  revision history;
* expired-URL recovery: a 403/410 download refreshes the URLs from task status
  instead of re-rendering the asset;
* `AssetCache` reuse by `(prompt_digest, art_style, topology)` or `asset_id`;
* `MeshyBudget`, a credit ledger completely separate from the LLM token budget;
* typed 401/402/429/timeout mappings that never loop on retry.

## IF YOU NEED TO CHANGE

| Need | File |
|---|---|
| Transport/fetch ports (`MeshyTransport`, `AssetFetcher`) | `src/transport.rs` |
| Asset brief, create request, reuse key | `src/request.rs` |
| API request/response shapes, HTTP status mapping, secret redaction | `src/client.rs` |
| Task states, durable task records, AC19 reconcile policy | `src/task.rs` |
| Add a transport/fetcher double for tests | `src/fixture.rs` |
| Manifest fields, sha256, provenance/revisions | `src/manifest.rs` |
| SHA-256 helpers (manifest + request digest) | `src/hash.rs` |
| Download and expired-URL refresh | `src/download.rs` |
| Credit budget semantics | `src/budget.rs` |
| Reuse lookups | `src/cache.rs` |
| End-to-end submit/poll/download flow | `src/orchestrator.rs` |
| SDK tool definition / handshake gate | `src/tool.rs` |
| Typed failures and codes | `src/error.rs` |

See `ARCHITECTURE.md` for authority and invariants.
