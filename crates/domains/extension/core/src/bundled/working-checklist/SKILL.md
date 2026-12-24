---
name: working-checklist
description: Use when planning or tracking your next steps in autonomous work - keep todo_write a short list of 3-8 imperative steps (one line each, under 80 chars), flip status with cheap `update` calls, and leave expected results, probes and spec quotes to spec_write
---

# Working Checklist

`todo_write` is your scratch plan for the next stretch of work. The spec
(`spec_write`, skill `writing-spec`) is the target. Keep them apart: the
checklist says what you do next, the spec says what must be true.

## Shape

- 3-8 items. More means the steps are too small or belong in the spec.
- Give each step a unique `id` such as `T1` or `T2`. Use a short imperative
  `text` (aim for 80 characters, warning above 120, cut at 200). Verb first, as in "Add alias lookup in
  `_resolve_name`", "Run S1-S4 probes after the edit".
- `status`: one `in_progress` at a time; `blocked` needs `reason`.
- Use `covers` to link a step to spec IDs such as `["S2","S3"]`. These links survive status updates. Only a successful probe can verify a target.

Never write expected values, probe commands, spec quotes or findings into an
item. If you catch yourself writing "expected:", "probe:" or a second
sentence, that content goes in a `spec_write` row or nowhere.

## Cheap updates

Flip status without resending the list:

```json
{"update":[{"id":"T2","status":"completed"},{"id":"T3","status":"in_progress"}]}
```

Send `items` (the full list, replacing the old one) only when the plan itself
changes - a new step, a dropped step, a reorder.

## Example

```json
{"items":[
  {"id":"T1","text":"Read name-mapping resolver and its callers","status":"completed"},
  {"id":"T2","text":"Write S1-S5 spec rows with probes","status":"in_progress","covers":["S1","S2","S3","S4","S5"]},
  {"id":"T3","text":"Run probes red on the pristine tree","status":"pending"},
  {"id":"T4","text":"Implement alias lookup in the resolver","status":"pending","covers":["S1","S2"]},
  {"id":"T5","text":"Re-run all probes and the touched suite","status":"pending"}
]}
```

## Rhythm

- Start: after orientation, write the spec first, then a checklist for the
  first stretch.
- During: one `update` per finished step; do not rewrite items to log
  progress or results.
- Stuck: mark the step `blocked` with a one-line `reason`, add the next step
  that unblocks it.
- Done: every step `completed` or `cancelled`; finishing is judged on spec
  rows, not on this list.
