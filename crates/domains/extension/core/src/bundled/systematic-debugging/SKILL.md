---
name: systematic-debugging
description: Use when encountering any bug, test failure, or unexpected behavior, before proposing fixes - reproduce consistently, trace to root cause, compare with working sibling code, test one hypothesis at a time; after 3 failed fixes, stop and question the approach
---

# Systematic Debugging

NO FIXES WITHOUT ROOT CAUSE INVESTIGATION FIRST

## Phase 1 - Root cause

1. Read the error completely: message, file:line, codes. Note exact reproduction command, interpreter/toolchain, and environment.
2. Reproduce consistently and minimally. Flaky or environment-only? Prove it with a pristine-tree baseline run before calling it environmental.
3. Check recent changes (git diff/log) and gather evidence at each component boundary before proposing a fix.
4. Trace the bad value backward to its origin; fix at the source, not the symptom site.
5. If probe output surprises you (your own error text, a plausible order, a silent no-op), treat it as unexamined evidence: re-derive the expected result from the spec word by word. Rationalising observed output is the failure mode this skill exists to prevent.

## Phase 2 - Pattern analysis

Find a working sibling in the same codebase and read it completely. List every difference from the broken path, however small. Import forms, receivers, error constructors, precedence ranks, and reset/clear points are the usual culprits - check whether an internal base/error/helper is being used where the codebase injects a per-context subclass or instance.

## Phase 3 - One hypothesis

State: "X is the cause because Y." Test with the smallest possible change or probe, one variable at a time. Did not work? Form a NEW hypothesis; do not stack fixes. Keep a tried-hypotheses ledger: hypothesis -> probe -> result; never re-run a disproven variation without a new reason.

Worked ledger (same probe text as the checklist row, watched red first):

```text
H1: falsy 0 falls back to the default in parse_config
probe: run_probe {"probe":"python3 /tmp/probe-r1.py","expect":"red"} -> RED on pristine/current, assertion shows default returned
result: confirmed at the fallback site; fix there only, then run_probe default -> RED_THEN_GREEN
```

## Phase 4 - Fix and counts

Failing probe from test-first-bugfix first, single fix, registry + suite green. Count fix attempts: at 3 failures STOP, re-read spec and sibling code, and question the architecture/approach instead of attempting fix #4. Time pressure is an argument for this process, not against it.
