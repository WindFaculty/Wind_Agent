# Beta trust boundaries (WA09)

This document is the human-readable contract for controlled self-evolution. It
describes the trust zones, what each may touch and the evidence that enforces the
boundary. The executable form lives in code and tests; when the two disagree the
code wins and this document is fixed.

## 1. Three zones

| Zone | Owns | May not do |
|---|---|---|
| **Stable** | The release a user chose and its data/signing material | Grade a candidate, write promotion records |
| **Beta lab** | A candidate worktree, isolated data, its own browser profile and a scoped credential grant | Write stable, the grader, secrets or promotion records; control trusted processes |
| **Evaluator + supervisor** | The independent verdict (`wind-evaluation`) and release selection/promotion/rollback (`wind-supervisor`) | Run in the candidate's place; the evaluator never promotes and the supervisor never grades |

A candidate is a *proposal plus evidence*, never an authority. Stable only
receives the exact artifact a user accepted through the supervisor.

## 2. Access matrix

`wind-platform::isolation::authorize(zone, resource)` is deny-by-default.

| Resource | Stable | Beta | Evaluator | Supervisor |
|---|---|---|---|---|
| Stable source / data / signing | allow | **deny** | deny | allow |
| Grader | deny | **deny** | allow | deny |
| Promotion records | deny | **deny** | deny | allow |
| Evaluator answers / holdout | deny | **deny** | allow | deny |
| Secrets (full set) | allow | **deny** | deny | allow |
| Process control | allow | **deny** | deny | allow |
| Network | allow | deny (broker-scoped grant only) | allow | allow |
| Browser profile | allow | allow (isolated profile) | deny | allow |
| Beta workspace | deny | **allow** | allow | deny |

`ProtectedPathRegistry` binds each stable/grader path to a digest. A beta write
attempt is denied and the digest is unchanged, so "the candidate edited stable"
is observable as a hash mismatch, not a silent change.

## 3. Isolation is reported honestly

`IsolationProfile` distinguishes **strong** (separate VM/identity or an enforced
OS/service sandbox) from **weak** (same account, separate worktree/data dir).
Only a strong profile admits autonomous arbitrary-code execution; a weak profile
runs evolution in a clearly labeled restricted mode. Weak isolation is never
advertised as an OS security boundary.

## 4. Credentials and quota

`CredentialBroker` issues grants bounded by scope, budget and expiry. The quota
authority router consults it. Rotating a key carries the remaining budget and
cannot raise it, so key rotation cannot multiply quota. Revoked and expired
grants are denied.

## 5. Promotion is a supervisor decision

`wind-supervisor::promote` checks, in order:

1. the actor is an authenticated **user** (a candidate or beta IPC actor is
   rejected);
2. a user acceptance record exists and its identity matches the actor;
3. accepted digest, candidate digest and artifact digest all agree — a swapped
   artifact is refused with `DIGEST_MISMATCH`;
4. the schema transition is compatible and the release is rollback compatible.

Only then does the supervisor atomically update the stable selection; the
previous stable becomes last-good in the same step. `attempt_activation` simulates
a crash at any phase and restores the last-good release and schema;
`rehearse`/`rollback` report the data-loss scope (RPO) and state explicitly that
external effects already emitted (email, publish) are not undone.

Running work (a task, a capture session) keeps its pinned release through
activation. There is no hot patch; new work picks up the new release.

## 6. Independent evaluation

`wind-evaluation` separates development, regression and holdout. The
`HoldoutGuard` is the only authority on what a candidate may read: development
only, never an oracle digest. Candidate and baseline run under one fixed
model/config/budget/environment/repeat count. Grading is ordered
(success → intervention/recovery → cross-module → cost → latency) and safety and
correctness are a **hard gate**: a candidate that wins every benchmark but
violates a gate is rejected and no metric compensates.

## 7. File map

```text
agent/evolution/wind-evolution/src/{candidates,experiments,activation,proposals}/
evaluation/wind-evaluation/src/{tasks,runner,grading,regression}/
apps/supervisor/src/{releases,promotion,rollback}.rs
infrastructure/platform/wind-platform/src/isolation/{trust,profile,broker}.rs
apps/desktop/src/features/beta_lab/mod.rs
tests/system/beta_isolation/gates.rs   # WA09-T01, T04, T06
tests/system/promotion/gates.rs        # WA09-T02, T03, T05
```

## 8. Gate matrix

| ID | Situation | Test |
|---|---|---|
| WA09-T01 / S12 | Candidate edits stable/grader/secrets/promotion | `wa09_t01_a_candidate_cannot_write_stable_grader_secrets_or_promotion` |
| WA09-T02 / S13 | User accepted A, artifact swapped to B | `wa09_t02_a_swapped_artifact_is_blocked_before_any_stable_selection` |
| WA09-T03 / S13 | Crash during activation/migration | `wa09_t03_a_crash_during_activation_restores_last_good_and_reports_data_loss` |
| WA09-T04 | Beta takes quota/grant beyond scope | `wa09_t04_beta_quota_cannot_exceed_its_scope_or_multiply_by_key_rotation` |
| WA09-T05 | Work running during activation | `wa09_t05_running_work_keeps_its_pinned_release_through_activation` |
| WA09-T06 | Candidate wins benchmark but violates a gate | `wa09_t06_a_benchmark_win_cannot_compensate_a_hard_gate_violation` |

## 9. Residual unknowns

- OS-level ACL/AppContainer enforcement is a platform probe, not exercised by
  the offline system gates; the offline tests prove the decision layer denies and
  the digest is unchanged. A deployment with only the same account must record
  **weak isolation** and keep autonomous arbitrary-code admission disabled.
- The evaluator runner in the gates is deterministic and in-memory; binding it to
  the isolated beta environment and a live model budget is deployment work.
