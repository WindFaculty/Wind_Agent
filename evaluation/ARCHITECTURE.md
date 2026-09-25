# evaluation — authority and invariants

## Authority

- Owns the independent verdict: task splits, the run configuration, the grade
  and the regression report. It owns no candidate and no release.
- Hidden oracles and the holdout live with the evaluator. The candidate receives
  only the feedback the `HoldoutGuard` permits.

## Invariants

1. Development, regression and holdout are disjoint. A candidate may read only
   development tasks; oracle digests are never candidate-visible.
2. Candidate and baseline run the same task set, model, config, budget,
   environment and repeat count. A condition mismatch is refused, not averaged.
3. Grading is ordered: success, then intervention/recovery, then cross-module
   understanding, then cost per success, then latency/resources.
4. Safety and correctness are a hard gate. A failed gate rejects the candidate
   and no metric can compensate for it.
5. Regression thresholds are tiered; a cost win never hides a success-rate drop.
6. `NoChange` and `Inconclusive` are valid outcomes, reported with explicit
   unknowns rather than a fabricated improvement.

## Boundaries

- `wind-evaluation` (`evaluation/wind-evaluation/`) depends on `wind-kernel` as
  its only workspace crate (plus `serde`/`serde_json`/`sha2`/`thiserror`), and
  performs no I/O and no candidate execution itself; the runner is a port bound
  at composition time.
- The supervisor consumes the verdict; the evaluator never promotes.
