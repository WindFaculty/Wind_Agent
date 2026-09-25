# wind-integration-research

WA07 research with provenance. Sources carry URL/provider, retrieval time, an
optional (never fabricated) publication time, a SHA-256 snapshot and license
metadata. Values are normalized with a recorded lineage; calculations are
deterministic and reproducible; claims distinguish
fact/estimate/inference/unknown; and an independent verifier checks citations,
freshness, arithmetic, uncertainty and scope.

## IF YOU NEED TO CHANGE

| Area | Path |
|---|---|
| Source records + provenance/hash | `src/source.rs` |
| Unit/currency/time conversion + lineage | `src/normalize.rs` |
| Deterministic calculations + code hash | `src/calculation.rs` |
| Claim model + contradiction handling | `src/claim.rs` |
| Report verifier + action permission | `src/report.rs` |
| Typed failures and stable finding codes | `src/error.rs` |
| SDK adapter (`research.*`) | `src/adapter.rs` |
| Fixtures with conflicting evidence | `src/fixture.rs` |
| Acceptance gates WA07-T04/T06 | `tests/system/engine_recovery/gates.rs` |

## Invariants

- a missing publication time stays `unknown`; it is never invented;
- a source whose snapshot hash cannot be reproduced is not evidence;
- contradictory sources are kept side by side with an explanation;
- market research never grants trading permission — a trading request is denied
  while the permitted research still completes.

See `compatibility.md` and `manifest.toml`.
