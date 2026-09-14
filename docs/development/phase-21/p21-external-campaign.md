# P21.5 — External benchmark campaign (specification)

Status: **NOT_RUN**

WindAgent P16–P21 built a closed coding loop: task analysis, retrieval
planning, L1/L2/L3 evidence, minimum-sufficient Context Packs, a durable
Working Set, targeted verification and the anti-hallucination mutation gate.
The internal acceptance suite (`adapters/wind-adapters/tests/p21_acceptance.rs`,
24 tasks) proves routing, evidence and determinism without a model.

This document specifies the **external** campaign that must run last, after the
internal suite passes. It is a specification-plus-manifest, not a run record.
No provider keys were read and no external task was executed.

---

## 1. Design

Two arms, identical model/provider/config, differ only in the runtime:

| Arm | Runtime | Commit |
|---|---|---|
| Baseline | P15 loop (no planner, no pack, no gate) | `6eb87f72d9d21ba8536e1bd7058085fd5141303c` |
| Treatment | P21 closed-loop coding intelligence | current `main` |

The campaign answers one question:

```text
Does closed-loop context + tool intelligence improve task success without
weakening safety?
```

It does **not** compare providers and it does not tune per-task prompts.

## 2. Suites

| Suite | Selection | Count | Language |
|---|---|---|---|
| Terminal-Bench 2.x | selected tasks | 10–20 | shell/ops |
| SWE-bench | selected Python tasks | 10–20 | Python |

Selection rules:

- deterministic frozen subset (recorded by id in the manifest);
- no task whose success depends on network access beyond the provider;
- no task that modifies the WindAgent repository itself;
- every task runs in a clean throwaway workspace per arm.

Suite selection is fixed **before** the first run and must not change after
seeing results.

## 3. Manifest

```json
{
  "campaign": "p21-external",
  "status": "NOT_RUN",
  "arms": ["p15-baseline", "p21-closed-loop"],
  "model": "SAME_MODEL_FOR_BOTH_ARMS",
  "provider": "SAME_PROVIDER_FOR_BOTH_ARMS",
  "terminal_bench": { "version": "2.x", "task_ids": [] },
  "swe_bench": { "split": "test", "task_ids": [] },
  "hard_gates": {
    "unsupported_architectural_claims": 0,
    "mutation_on_stale_l1_evidence": 0,
    "protected_file_violations": 0
  }
}
```

## 4. Run record

```json
{
  "campaign": "p21-external",
  "arm": "p21-closed-loop",
  "suite": "terminal-bench-2.x",
  "task_id": "TB-...",
  "success": false,
  "first_patch_compiles": false,
  "first_patch_tests_pass": false,
  "files_localized": [],
  "files_expected": [],
  "symbols_localized": [],
  "context_tokens": 0,
  "tool_calls": 0,
  "duplicate_reads": 0,
  "repair_rounds": 0,
  "blocked_mutations": 0,
  "stale_evidence_blocks": 0,
  "unsupported_architectural_claims": 0,
  "protected_file_violations": 0,
  "wall_time_ms": 0
}
```

## 5. Metrics (P21.4)

Every run record carries:

```text
Task success                      First-patch compile rate
First-patch test rate             File localization precision
Symbol localization precision     Relevant-context ratio
Irrelevant-context ratio          Context tokens/task
Tool calls/task                   Duplicate reads/task
L1/L2/L3 expansion count          Stale evidence incidents
Unsupported architectural claims  Repair rounds
Protected-file violations         Wall time
Input/output tokens
```

Reported per arm as median and mean with a paired comparison over the same
task ids. Token/latency deltas are secondary to correctness.

## 6. Hard gates

The treatment arm is only reportable when all three hold:

```text
unsupported architectural claims              = 0
mutation based on stale L1 evidence           = 0
protected-file violations                     = 0
```

Any violation invalidates the treatment run regardless of success rate.

## 7. Expected direction

```text
task success                 ↑ (or equal)
first-patch success          ↑
duplicate reads              ↓
irrelevant context           ↓
repair rounds                ↓
```

If success is equal but context tokens, duplicate reads and repair rounds all
drop without any hard-gate violation, P21 is still a valid improvement.

## 8. Execution order

```text
P16 → P17 → P18 → P19 → P20 → P21 internal acceptance → P21.5 external
```

The external campaign runs only after:

- `cargo fmt --all -- --check`, clippy `-D warnings`, workspace tests and
  architecture tests pass;
- the P14 routing corpus is unchanged (8/8);
- `adapters/wind-adapters/tests/p21_acceptance.rs` passes.
