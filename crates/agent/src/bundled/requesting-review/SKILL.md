---
name: requesting-review
description: Use when completing implementation and probes are green, before the final commit or finishing reply - dispatch a separate read-only reviewer subagent with the spec, checklist evidence, and BASE..HEAD diff, never your session history; fix Critical and Important findings, then re-verify
---

# Requesting Review

Review early, review often. The reviewer gets crafted context, never your narrative.

## When

Mandatory before finishing when budget remains (more than ~20% of the budget shown to you left). Skip only by stating why in the final summary.

## Dispatch (spawn_agent)

Call `spawn_agent` with `agent: "internal"`, `mode: "plan"` (read-only plan mode), and `isolation: "shared"`. Task text:

    You are a senior reviewer. Read-only: do not edit, write, commit, or spawn subagents.
    Description: <one paragraph of what was built>
    Requirements (verbatim spec):
    <full instruction text>
    Checklist evidence (row: command -> result):
    <paste spec-to-checklist registry results>
    Review range: BASE <base-sha/tag> .. HEAD <head-sha> (git diff --stat and git diff)
    Check: spec alignment row by row; missing matrix rows (boundaries, entry points, root kinds, error identity, receivers, precedence, consumer channel); invented behavior not in spec; unspecified fields changed; dead/unused code; existing test assertions in touched files (exact keys/order/throws); probe honesty (asserts vs prints, re-run after last edit).
    Before your verdict, list every behavior you considered and set aside as out of scope, one line each with reason.
    Output: Strengths; Issues Critical/Important/Minor each with file:line, why, fix; Assessment Ready/Not/With-fixes.

## Act

Fix Critical immediately, Important before finishing; re-run registry + touched suite after fixes; re-review once if a Critical was fixed. Push back only with a probe or spec citation. Note Minor in the final summary.
