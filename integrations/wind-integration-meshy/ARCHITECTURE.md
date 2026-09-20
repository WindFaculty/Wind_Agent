# Architecture — wind-integration-meshy

## Authority

This crate owns the Meshy *domain*: the request/response vocabulary, the task
state machine and AC19 reconciliation policy, the asset manifest and its
integrity metadata, download/URL-refresh orchestration, the asset cache and the
Meshy credit budget.

It does **not** own:

* credentials — `MESHY_API_KEY` lives in the secret store and is only borrowed
  by a transport; the key is never serialized, logged or stored in a manifest
  (`src/client.rs::MeshyApiKey` has no `Serialize` and a redacting `Debug`);
* the live HTTP transport — that is an adapter concern behind the
  `MeshyTransport` / `AssetFetcher` ports;
* LLM token accounting — `MeshyBudget` is deliberately a separate ledger;
* workspace artifact authority — manifests/bytes are handed back to the caller.

## Invariants

1. **AC19 — never duplicate a paid task.** `MeshyOrchestrator::submit` sends at
   most one create request per brief key. An unknown outcome (timeout) sets
   `NeedsAttention` and returns without retrying. A persisted `external_task_id`
   is only ever polled; `reconcile_task_id` adopts an externally discovered id
   without submitting.
2. **Download never re-renders.** Expired CDN URLs are refreshed by re-reading
   task status (`GET /v2/text-to-3d/{id}`), bounded to one refresh per URL.
3. **Every file is hashed.** The manifest sha256 is computed over the exact
   bytes written to disk.
4. **Typed failure states.** 401/402/429/timeout map to distinct typed errors;
   none of them trigger an unbounded retry loop.
5. **No secrets in artifacts.** No manifest/cache/error field can carry the API
   key.

## Dependencies

`wind-integration-sdk` (tool/handshake/receipt contracts) only — plus
`serde`/`serde_json`/`thiserror`/`sha2`. No HTTP client, no tokio, no SQLite.
