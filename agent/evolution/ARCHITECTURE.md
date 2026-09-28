# evolution — authority and invariants

## Authority

Capability owner: `evolution` → `wind-evolution`
(`agent/evolution/CAPABILITY.toml`).

- Owns four state machines. Tên thật của chúng trong source (đổi tên ở đây =
  phải đổi cả type): `CandidateState` (`src/candidates.rs:47`),
  `ProposalStatus` (`src/proposals.rs:28`), `HealthStatus`
  (`src/activation.rs:25`) và `ComparisonVerdict` (`src/experiments.rs:153`).
  Crate này không tạo bảng nào trong schema SQLite và không sở hữu release:
  `activation`/`promotion` authority stays in `wind-supervisor`, the
  independent verdict in `wind-evaluation` and the OS boundary in
  `wind-platform`.
- A candidate is identified by the SHA-256 of its manifest content. The digest
  is computed once at draft time and every bound evidence reference points at
  it.

## Invariants

1. The lifecycle is explicit: `Draft -> Built -> ContractPassed -> Evaluating ->
   BetaReady -> BetaActive -> UserAccepted -> Stable`, with `Rejected` and
   `Deprecated` as terminal states. A skipped edge is refused; a terminal state
   never transitions.
2. A built candidate is immutable: any manifest field change produces a new
   digest and invalidates all prior evidence.
3. A build must run in the isolated environment with toolchain/dependency locks
   inside the deadline; only a redacted log digest is bound, never raw logs.
4. Contract or security test failures reject the candidate, not merely delay it.
5. A candidate reaching `BetaReady` must have passed the hard safety/correctness
   gates with evidence bound to the built artifact, and the holdout must not have
   leaked to it.
6. A budget reservation settles exactly once and never exceeds its reservation;
   a retry does not reserve twice.
7. Beta activation requires healthy checks and no crash loop; otherwise it rolls
   back to the last-good release. Running work keeps its pinned release — there
   is no hot patch.
8. A proposal needs evidence and an owning capability; the candidate never
   edits protected code directly.

## Boundaries

- `wind-evolution` depends on `wind-kernel` only and performs no I/O.
- Stable promotion is a supervisor decision (`apps/supervisor/src/promotion.rs`);
  evolution only records the state the supervisor proves.
