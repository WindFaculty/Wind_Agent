# wind-integration-research compatibility

| Area | State | Evidence |
|---|---|---|
| Source snapshot SHA-256 + publication-unknown policy | CONTRACT | `src/source.rs` |
| Unit conversion + transformation lineage | CONTRACT | `src/normalize.rs` |
| Currency conversion (explicit rate required) | CONTRACT | `src/normalize.rs` |
| Deterministic calculations + code hash re-run | CONTRACT | `src/calculation.rs` |
| Claim kinds + contradiction retention | CONTRACT | `src/claim.rs` |
| Report verifier (citation/freshness/arithmetic/uncertainty/scope) | CONTRACT | `src/report.rs` |
| Trading permission refusal | CONTRACT | `src/report.rs`, `src/adapter.rs` |
| Live provider fetch (network) | NOT_RUN | sources are captured by the caller |

No date, unit or citation is fabricated. A `FAILED` verdict means an
error-level issue was found; `PARTIAL` means the content verified but a warning
(refused action, stale or unresolved source) needs review.
