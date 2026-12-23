---
name: time-and-budget
description: Use at the start of long autonomous work and whenever resuming after a step cap, timeout, or provider failure - phase the budget shown to you (steps/time) as fractions (orient+matrix, reproduce, implement, verify, review, submit), commit checkpoints after green slices when the task asks for commits, freeze edits at 70-80%, and resume from git state and the todo checklist instead of re-exploring
---

# Time And Budget

Use the budget shown to you (steps/time) - the phases below are fractions of
it, not fixed clocks. In autonomous mode the runtime blocks the first
production edit until the matrix exists, and blocks finishing until hard
workflow blocks, soft blocks and the review gate pass (budget-final downgrade
keeps only open rows and new failing tests - never plan on it).

## Phases

- First ~10%: repo-orientation + writing-spec. `spec_write` rows carry
  `id`, `spec_ref`, `expected`, `probe`, `kind` before any production edit.
- ~10-20%: reproduce. Write the first-slice probe under `/tmp` and watch it go
  red for the expected reason (`run_probe`, default expect). No fix code before a red.
- ~20-70%: implement slice by slice: smallest production change -> probe green
  with the same probe text -> re-run the registry -> next row. Checkpoint-commit
  after every green slice when the task asks for commits
  (`git add -A && git commit -m wip`). Uncommitted work is unrecoverable across turn death.
- 70-80%: freeze new features. Remaining budget is the registry re-run after
  the last edit, the touched-area suite vs the pristine baseline, removing stray
  files outside `.windagent/tmp/`.
- ~85%+: review (`request_review` with `focus`), fix Critical/Important, re-run
  affected probes, then `submit` (autonomous) or the final summary. Reserve
  these steps - a turn that ends mid-refactor or before review is bounced.
- Last steps in autonomous mode: `git diff` read, `known_failures` honest,
  `submit`. Never end mid-refactor.

Worked shape: by 20% the R1 row is red
(`run_probe {"probe":"python3 /tmp/probe-r1.py","expect":"red"}`); by 70% that
same probe text is green and committed; the last fifth is only re-runs, review
and `submit` - no new rows.

## Resource discipline

- Large files: grep/slice (`read_file` with `start_line`/`max_lines`), never
  whole-file reads repeatedly; cap command output; batch independent reads in
  one step (each VM shell round-trip costs a sync).
- Output spilled to a CAS artifact: continue with `read_artifact {"ref":"<hash>"}`,
  don't re-run the command to see it again. Long notes go to `scratchpad_write`.
- One rabbit hole = 3 failed fixes or a noticeable budget fraction, then
  systematic-debugging's stop rule: re-read spec + sibling code, write the
  hypothesis down.

## Resume protocol (after cap/provider failure/continuation)

1. First actions, in order: `git status --porcelain`, `git diff --stat HEAD`,
   `git log --oneline -3`, re-read the pinned spec rows and checklist.
2. Re-run every row's probe (same probe text) on the current tree before any
   new edit - the last edit before death is usually untested.
3. Resume from the last green commit; do NOT re-audit files already covered.
   Note what the diff says you already decided.
4. If the tree contains an untested half-refactor, either finish-and-test it
   or revert to the last commit - never layer new work on unknown state.
