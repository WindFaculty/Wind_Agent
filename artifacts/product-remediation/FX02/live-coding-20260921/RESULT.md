# Live coding result — 2026-09-21

Provider: OpenRouter `nex-agi/nex-n2.5-pro:free`, credential reference
`env://OPENROUTER_API_KEY`, free-only route. No credential value is recorded.

## Attempt 1

`sample/` started with `add(left, right) = left - right`; its independent
`cargo test` failed (`-6 != 40`). The live CLI turn read and edited only
`src/lib.rs`, producing `left + right`. The independent oracle then passed.
The durable turn nevertheless failed after invalid/failed model `exec` calls
and a final OpenRouter 502. Session:
`ses_001a0bff52cea0025d0000002`.

## Attempt 2

`retry-no-exec/` used a prompt that prohibits the model from invoking `exec`.
The model read and edited only `src/lib.rs`, then returned a normal stop. The
production verifier's `exec cargo test` operation was recorded as
`effect_status=UNKNOWN`, `execution_outcome=FAILED`; the durable turn correctly
ended `FAILED` with `verification failed and repair budget exhausted`.

The independent oracle in the same sample passed after the patch. Durable
session: `ses_001a0bff91042004f14000002`, turn:
`trn_001a0bff91046004f14000007`.

Verdict: `PATCH_AND_INDEPENDENT_ORACLE_PASS`, but **not**
`LIVE_CODING_COMPLETED`. The blocker is the production process/verifier path;
FX01 must also close the session/task lifecycle after a terminal turn.
