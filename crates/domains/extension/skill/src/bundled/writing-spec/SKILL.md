---
name: writing-spec
description: Use when starting any issue, feature spec, or instruction before writing code - turn every spec sentence into a short spec_write row the runtime can join to a run (id, spec_ref, expected, probe, kind), cover the falsy/whitespace/namespace/error/API/entry/unsupported/interaction/regression axes, derive expected values from the spec before running anything, and patch rows instead of resending them
---

# Writing Spec

No production code until every spec sentence has a row the runtime can run.
The pre-edit gate refuses production edits until some `spec_write` row carries
`expected` + `probe`. Scratch under `/tmp`, `/var/tmp` or `.windagent/` stays
writable before that. Rows are the contract, not prose.

The spec says WHAT must be true. Your next steps go in `todo_write` (skill
`working-checklist`), never here.

## Row contract (`spec_write` rows)

A new row goes under `rows` and must carry `id`, `expected`, `probe` and
`kind` in the same object (`spec_ref` too when it comes from a task sentence);
a new row without `expected` or `probe` is rejected. Write the fields in this
order: `id`, `spec_ref`, `expected`, `probe`, `kind`.

- `id`: stable `S1`, `S2`, ... (max 16 chars). Reuse it on every patch.
- `spec_ref`: the spec sentence quoted verbatim (max 200 chars; quote the
  clause that matters, not the paragraph).
- `expected`: the exact observable result - value, exception type/sub-errors,
  attribute set, exit code - derived from the spec or the closest sibling code
  BEFORE you run anything (max 300). Never copy it from your implementation.
- `probe`: the exact asserting command (max 1,000). It must be able to fail.
  Long logic goes in a script file; the probe is `python3 /tmp/probe-s1.py`.
- `kind`: `spec | falsy | whitespace | namespace | error | api | entry |
  unsupported | interaction | regression`. Kind content is checked:
  `falsy` needs a falsy token (0/false/empty/null/none/absent/zero/default) in
  text/expected/spec_ref; `whitespace` needs space/tab/whitespace/header/
  continuation/trim; `namespace` needs eval/repr/namespace; `error` needs an
  error form in `expected`; `api`/`entry` need a spec identifier in `probe`;
  `unsupported` needs `expected` to say raise/error/panic/unchanged/must not;
  `interaction` needs two spec identifiers in `spec_ref` or `expected`;
  `regression` needs `test` in `probe`.
- There is no free-text field: the row title is derived from `spec_ref` or
  `expected`. Reasoning, notes and plans never go into a row.
- `status`: `pending | in_progress | completed | blocked | cancelled`. A
  `completed` row needs `probe` + `expected` and a green run after the last
  edit. `blocked` needs a `reason`.
- Never author `evidence`: the runtime derives it from the verification ledger.

Each field holds one thing. Notes, plans and probe output go nowhere: an
over-long field is cut and reported, and a row with a hard problem (print-only
or masked probe, `completed` without probe/expected) is rejected alone.

## Patch, never resend

`spec_write` merges by `id`. Send only what changed:

- add rows: `{"rows":[{"id":"S3","spec_ref":"...","expected":"...","probe":"...","kind":"error"}]}`
- mark progress: `{"update":[{"id":"S1","status":"completed"}]}`
- fix one field: `{"update":[{"id":"S2","probe":"python3 /tmp/probe-s2.py"}]}`
- clear a field: send it as `""`; drop a row: `{"remove":["S4"]}`

Resending rows that did not change is refused: it wastes the budget the task
needs.

## Worked example (copy the shape, not the values)

Task sentence: "`parse_config(text, default=0)` returns `0` when the option value is `0`."

```json
{"rows":[{"id":"S1","spec_ref":"`parse_config(text, default=0)` returns `0` when the option value is `0`.","expected":"int 0, not the default fallback","probe":"python3 /tmp/probe-s1.py","kind":"falsy"}]}
```

1. `write_file` the asserting probe to `/tmp/probe-s1.py` (assert the value from `expected`).
2. Before the fix: `run_probe` with the SAME probe text - `{"probe":"python3 /tmp/probe-s1.py","expect":"red"}`.
3. After the fix: `run_probe` with the same text and the default `expect`
   (`red_then_green`), then `{"update":[{"id":"S1","status":"completed"}]}`.

These rows are also the probe registry `candidate_select` consumes when
`probes` is omitted - it runs each row's `probe` on every candidate and once
on the pristine ref, so write a probe that fails differently on the two.

## SAME probe text - the runtime join

Covered = a green, unmasked ledger run whose command matches the row `probe`
after the last edit. The match differs per tool:

- `run_probe`: matched on the `probe` argument verbatim. Its pristine run is
  the row's red evidence; its current-tree run is the green check.
- `run_command`: the row `probe` must appear as whole command segments of the
  executed command - `cd app && python3 /tmp/probe-s1.py` matches, but a
  substring or a `| tail` suffix does not (and masks the exit code).
- `run_tests`: matched on the synthesized `command:` line - fragile. Put the
  exact test command in the `regression` row's `probe` and run it via
  `run_command`; still use `run_tests` for the suite report and baseline.

Duplicate probe text across rows is a finish block: each row gets its own
probe that can fail on its own, or you merge the rows.

## Anti-tautology

Write `expected` from the spec sentence, a sibling/analogous path, or a
stdlib/spec example - never from your implementation idea. If the expected
value equals what the current implementation already does, re-derive it.
Name the one-line production change that would make the probe fail; if none
exists, split or strengthen the row. A probe that only prints, or that passes
on the pristine tree and never fails, proves existing behaviour, not your fix.

## Axes (one row per cell the spec implies)

The runtime always requires `spec` and `regression` rows, plus whichever kinds
the task text implies; a missing kind soft-blocks finishing.

- `falsy`: 0, false, "", empty, null/none/absent - each against an explicit
  default present.
- `whitespace`: SP, HTAB and mixed runs separately; assert the exact repr.
- `namespace`: `eval(repr(x))` under the namespace stdlib repr assumes.
- `error`: exact class AND sub-errors AND message, bare and wrapped in the
  feature's own try/catch channel.
- `api`: the exact call form the spec names; full returned shape.
- `entry`: every ingestion path the spec names, probed through its real surface.
- `unsupported`: every sibling path the spec does NOT name - probe it still
  raises or is unchanged.
- `interaction`: two rules sharing state, crossed pairwise; one row per cell.
- `regression`: the touched-area existing suite, unmasked, failing test NAMES
  compared to the pristine baseline.

## Named vs unnamed callers

List every caller of the functions you touch. A caller named-by-spec gets the
new behaviour and a probe. An unnamed caller must keep raising/unchanged -
probe that old behaviour; do not add a generic fallback that makes an
unsupported path succeed, and do not delete an existing rejection for
convenience. If callers share a helper, hook the helper once and probe both.

## Spec silent

If the spec cannot decide a row's `expected`, write `spec silent`, add a
deviation line for the reviewer, and give the row `spec_silent` at submit.
Probe the preserved old behaviour; do not invent the semantics.

## Probe rules

- Every probe asserts. Print-only probes are exploration, never evidence.
- Run the probe on the pristine tree first: it must fail for the expected
  reason (the assertion), not a typo/import error. `run_probe` with the
  default expect does this in one call.
- Any edit invalidates every earlier green: re-run all rows after the last edit.
- Keep probes outside the change (`/tmp` in a VM, `.windagent/tmp/` on the host) and leave them there; delete only ones written elsewhere in the workspace.
