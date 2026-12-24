---
name: verification-before-completion
description: Use when about to claim work is complete, fixed, or passing, before committing or finishing - requires every checklist row to have a fresh unmasked green run of its exact probe after the last edit, the touched-area suite compared to a pristine baseline, a request_review ruling or fix for every open finding, and an honest submit (known_failures, diff_reviewed) in autonomous mode
---

# Verification Before Completion

NO COMPLETION CLAIMS WITHOUT FRESH VERIFICATION EVIDENCE

The runtime joins each `spec_write` row to the verification ledger. A row is
covered only by a green, unmasked run matching its exact `probe` text after
the last edit. Evidence is derived by the harness - never author it, and a
summary is not evidence.

## The gate (before commit AND before finishing)

1. For each row: run its probe again, unmasked, with the SAME probe text
   (`run_probe`, or `run_command` where the probe is a whole command segment),
   and read the exit code and the decisive output line. No green run after the
   last edit = UNCOVERED.
2. Every completed row must have been seen to fail first (4b): its probe was
   RED on the pristine/ original behaviour before the fix (`run_probe` with
   the default expect does this in one call), or the row carries an
   `exemption` saying why a red run is impossible.
3. Re-run the entire registry after the last edit. Renames, moves and cleanups
   invalidate every earlier run.
4. Run the touched-area existing suite unmasked, via `run_tests` with its
   pristine baseline. A failing test NAME that is new vs the baseline is
   yours. A missing runner, a collection error, or 0 tests collected is a
   failure - never a pass.
5. Never accept a masked pipeline (`cmd | tail`): the exit code belongs to the
   last stage. Run the bare command or preserve the code.
6. Check the consumer channel: assert what the consumer observes (returned
   value, serialized output, public accessor), not the internal field you filled.
7. `git status --porcelain`: only intended source files. Files under
   `.windagent/tmp/` never enter the change: leave them there and ignore them.
   `/tmp` is outside the change too. Delete only scratch or probe files you
   wrote elsewhere in the workspace.

A new standalone program is the exception to the re-run rules above: a
`solution_check` that passed after the last edit of the target file is enough
evidence. Editing scratch files does not make it stale; report done at once
(`orch_done` in a worker).

4b. Cite every completed row as `- <command> -> exit 0 - <decisive line>`,
written from the run you just read. A row without that line is unfinished.

## Review (autonomous mode)

Before finishing, call `request_review` with `focus` set to your least certain
checklist row (see the requesting-review skill). The host builds the packet;
you see only the `REVIEW rev=... verdict=...` marker - the raw text is
`.windagent/review/rev-<n>.md`, read via `read_file` only when you need detail.
Fix Critical/Important findings, re-run the registry, and re-review if edits
made the review stale. Rule every remaining finding in your final answer, in
this exact grammar:

```text
REVIEW RULING F1: false-positive because "<verbatim spec quote>"
REVIEW RULING F2: fixed-by `<command>`
REVIEW RULING F3: deferred: <reason>
REVIEW SKIPPED: <reason>
```

A false-positive needs a spec quote of at least 20 characters, verbatim from
the task text. `fixed-by` needs that exact command green after the review.
`deferred` is accepted only for Minor findings or when less than 15 minutes
remain. `REVIEW SKIPPED` is written once, only when budget is low.

## Candidate selection (when two readings are defensible)

If a checklist row has two defensible readings and more than half the budget
remains, do not guess:

1. Commit the current implementation as `candidate-a`
   (`git add -A && git commit -m candidate-a`).
2. Implement the other reading; commit it as `candidate-b`.
3. Call `candidate_select` with both refs (`candidates: [{label, git_ref}]`).
   Omit `probes` to reuse the probes on your spec rows, or pass
   `probes: [{id, command}]` explicitly; add `regression` for the touched-area
   test command. The tool (VM sessions only) refuses a dirty tracked tree,
   runs every probe on every candidate and once on the pristine ref, ranks by
   the selection rules, restores your original HEAD/branch afterwards, and
   returns a compact table plus `CANDIDATE_SELECT winner=<label>` and the
   fixed line `CANDIDATE_SELECT applied=<paths>` right after it.
4. `apply: true` checks the winner's files into the working tree without
   moving HEAD. That changes files without an `edit` call, so after apply,
   re-run every row probe; earlier green runs are stale. The applied paths
   are listed on the `CANDIDATE_SELECT applied=` line.
5. Record the fork and the decision in the final summary.

Never fork without a discriminating probe: two candidates that pass the same
probes are not a choice, they are noise. A capped or inconclusive selection
says `INCONCLUSIVE` - treat it as no evidence, not as a win for the first
candidate.

## Submit (autonomous mode)

Finish with the `submit` tool, not a bare-text reply. Bare text and `submit`
share one capped finish pipeline: submit nudge once -> hard workflow blocks ->
soft blocks -> review gate -> budget-final downgrade. You may see:
`Submit gate (autonomous)` (the one-time nudge), `Workflow gate (autonomous):
phase <p>. Still blocking:`, `Submit rejected (the turn is not finished)`, and
`Review gate:`. A rejection names every problem and does not finish the turn:
fix it and submit again. Soft blocks: never-red rows (run the probe on the
original behaviour first - `run_probe` default - or add an `exemption`),
duplicate probes (give each row its own, or merge), uncovered completed rows
(re-run after the last edit), missing kinds (add the row).

Before submitting:

- Run `git diff` after your last edit and read it; only then set
  `diff_reviewed: true` (the ledger must contain that `git diff` run).
- `known_failures`: the exact command of every failing, masked or unrun check
  after your last edit. An empty list claims there are none.
- `checklist`: one entry per spec row. `verified` needs a green
  unmasked run of that row's probe after the last edit - the runtime checks
  the ledger, so a row without one must be `unverified`, `spec_silent` or
  `blocked`, honestly.

Worked example - after `run_probe` `{"probe":"python3 /tmp/probe-r1.py"}`
(default expect) is green on the current tree and `git diff` is read:

```json
{"summary":"parse_config keeps an explicit 0 instead of falling back to the default (R1).","checklist":[{"row":"R1","status":"verified","note":"python3 /tmp/probe-r1.py -> exit 0 - assert passed"}],"known_failures":[],"diff_reviewed":true}
```

## Not sufficient

- A previous green run, "should pass", linter/typecheck instead of tests, a
  partial suite, a print-only probe, your own summary of the diff.
- A probe whose expected value was copied from current output.
- Leaving any self-probe failure unexplained: fix it, prove it pre-existing on
  the pristine tree with output, or list it in `known_failures`.

Say "136/137 pass; 1 unresolved: R12 - <command> output", never "done" while
a row is red or unrun.
