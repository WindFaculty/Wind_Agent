# memory — authority and invariants

## Authority

Capability owner: `memory` → `wind-memory` (`agent/memory/CAPABILITY.toml`).

- Owns `memory_entries` and `evidence_links`; the `wind-memory` crate is the
  single writer of that schema. Persistence, scheduling and the model loop stay
  in adapters/runtime.
- Owns four state machines: `evidence_collection`, `lesson_lifecycle`,
  `memory_retrieval`, `memory_invalidation`.

## Invariants

1. Collection is idempotent per `(run_id, bundle_version)`; a retry adds no
   record and no cost.
2. Missing evidence is recorded as `unknown`. A crash without evidence still
   produces a bundle, and failure runs are not dropped from the learning set.
3. Private chain-of-thought is never collected; the schema has no field for it
   and the collector records only that it was excluded.
4. A redacted/classified source gates the learner; a `SENSITIVE` bundle is not
   shareable and cannot seed a shared skill.
5. A lesson is an observation until validated by multiple independent runs; one
   success run is only a hypothesis, and correlation is never causation.
6. Retrieval is scoped on user/project/app/version/channel, checks expiry and
   source freshness, and returns reference data only — never a system
   instruction.
7. A newer source revision deprecates dependent lessons and invalidates their
   cached context refs; a contradiction revokes them. A pinned task is marked
   for revalidation, not silently rewritten.

## Boundaries

- `wind-memory` depends only on `wind-kernel`; no SQLite, HTTP, filesystem or
  model loop.
- Skills never write memory tables; memory never writes skill tables.
