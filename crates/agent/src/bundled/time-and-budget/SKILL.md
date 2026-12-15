---
name: time-and-budget
description: Use at the start of long autonomous work and whenever resuming after a step cap, timeout, or provider failure - phase the budget shown to you (steps/time) as fractions, commit checkpoints early when commits are part of the task, freeze edits for verification at the end, and resume from git state instead of re-exploring
---

# Time And Budget

Use the budget shown to you (steps/time) - the phases below are fractions of it, not fixed clocks.

## Phases

- First ~10%: repo-orientation + spec-to-checklist. First failing probe within this fraction.
- By ~1/3: first concrete edit for the first slice, compiling/passing its probe. Exploration without an edit is debt.
- Checkpoint-commit after every green slice when the task asks for commits (`git add -A && git commit -m wip`). Uncommitted work is unrecoverable across turn death; commit before any risky refactor.
- 70-80% spent: freeze new features. Remaining budget is probe registry, touched-area suite, review, cleanup, final commit if asked.
- Last steps: `git status` clean of scratch, final commit if asked, summary. Never end mid-refactor.

## Resource discipline

- Large files: grep/slice (sed -n, read ranges), never whole-file reads repeatedly; cap command output.
- One rabbit hole = 3 failed fixes or a noticeable budget fraction, then systematic-debugging's stop rule: re-read spec + sibling code, write the hypothesis down.

## Resume protocol (after cap/provider failure/continuation)

1. First actions, in order: `git status --porcelain`, `git diff --stat HEAD`, `git log --oneline -3`, re-read your todo/checklist from history.
2. Re-run the probe registry on the current tree before any new edit - the last edit before death is usually untested.
3. Resume from the last green commit; do NOT re-audit files already covered. Note what the diff says you already decided.
4. If the tree contains an untested half-refactor, either finish-and-test it or revert to the last commit - never layer new work on unknown state.
