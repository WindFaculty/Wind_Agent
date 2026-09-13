# 05 — Root-cause analysis

## RC-1 — Baseline Wind timeout on A-BUG-02 (900 s, 47,189 output tokens, 44,884 reasoning tokens)

```
Wind A-BUG-02 baseline: 9 model calls, 12 tool calls, 900 s cap hit (timeout), grader PASS
├── reasoning burns output budget without any usable-output classification
│   └── reasoning-only / empty rounds have no recovery semantics (B02)
├── first-token/activity gate only tracked visible text
│   └── reasoning-only phases could look like a stalled stream (B01)
├── weak stop condition in the coding instruction (B07)
│   ├── re-reads unchanged files
│   └── restates reasoning instead of acting
└── repair path had non-actionable verification feedback (B06)
    └── blind retries instead of targeted fixes
```

Confirmation: after the fixes, the same task (same model, same fixture) completed 3/3 with 252–526 s wall and 12k–25k output tokens. No timeout.

## RC-2 — Excess tool calls and duplicates

```
Baseline Wind: mean 15.8 tool calls/run, 2.0 duplicate calls/run (sum 12/6 runs)
├── instruction did not forbid repeating a call whose result is unchanged (B07)
├── empty/reasoning-only rounds forced extra model rounds (B02)
└── verbose unstructured tool output → model re-reads to recover state (P2, partially addressed)
```

After: tool calls median 16 → 12 (−25%), duplicate mean 2.0 → 1.06 (−47%), model calls median 9 → 8.

## RC-3 — Completion semantics

```
COMPLETED could be persisted for a semantically empty response (B02)
├── transport success conflated with answer validity
├── no distinction between text / tool-only / reasoning-only / empty / truncated / filtered
└── verification only gates coding completion, not the "final answer" decision
```

## RC-4 — State / event consistency

```
Terminal and settled states could be overwritten
├── turn: unconditional RUNNING write could resurrect CANCELLED/COMPLETED (B03)
├── tool operation: events emitted without verifying the durable transition (B04)
└── gateway: duplicate terminal Error events (B05)
```

## RC-5 — Repair quality

```
Verification failure did not carry evidence (B06)
└── model repaired by guessing → repeated failures / extra tool rounds
```

## Non-causes explicitly checked

- Model limitation on A-BUG-02 was **ruled out** as sole cause: same model reaches 3/3 success after the runtime fixes.
- Harness bug was not the cause of the baseline timeout (grader PASS, model was still generating at the cap).
- The KiraAI `glm-5.3-free` vs `glm-5.3-flash` difference is a benchmark-arm change, not a runtime bug (documented in 09/11).
