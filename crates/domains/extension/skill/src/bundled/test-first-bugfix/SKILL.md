---
name: test-first-bugfix
description: Use when fixing a bug or changing existing behavior that a probe can reproduce - write a failing asserting probe first, watch it fail for the expected reason, then make the minimal fix. Not for writing a new program or file from scratch
---

# Test-First Bugfix

If you didn't watch it fail, you don't know it tests the right thing.

## Cycle

1. RED: smallest probe reproducing the bug (or first feature slice) through the real consumer surface - real code, no mocks of the thing under test. Assert exact expected values from the spec.
2. Watch it fail. Failure must be the expected assertion, not a typo/import error. Test passes immediately? You are testing existing behavior - rewrite the row.
3. GREEN: minimal production change to pass. No bundled refactor, no extra features.
4. Watch it pass, then run the full probe registry and touched-area existing suite unmasked.
5. REFACTOR only while green; re-run registry after.

## Probe honesty rules

- Name the production change that would make this probe fail, before writing it.
- Mirror sibling call forms exactly in a compile/run probe - adapting the probe to your invented signature proves nothing.
- For new public API, probe every binding mode the spec implies: immutable and mutable receivers, shared-reference arguments, captures in closures/callbacks.
- Tests written after implementation answer "what does this do"; probes written first answer "what should this do". If you slipped and coded first, delete the production change you cannot justify, or at minimum write the probe from the spec sentence alone and watch it fail against the pre-change tree (git stash).
- Keep scratch probes outside the change: leave those under `/tmp` or `.windagent/tmp/`, delete only ones written elsewhere in the workspace. Add permanent tests when the repository conventions or the task call for them. In Autonomous mode, record each exact probe command in its `spec_write` row.

## Before the first edit

- Write the smallest probe that fails through the real consumer surface, with expected values taken from the spec, not from your planned code.
- Run it with `run_probe` and `expect: "red"` first. It must be RED on the pristine tree for the expected reason (the assertion), not an import error or typo. Red on pristine but already green on the current tree means the fix (or an equivalent) is already present - stop and check.
- Keep the scratch file under `/tmp` in a VM session or inside the workspace on the host. Leave it if it is under `/tmp` or `.windagent/tmp/`; remove it if it is elsewhere in the workspace.

## After the fix

- `run_probe` with the default `expect: "red_then_green"` on the same probe, then the whole registry and the touched-area suite (`run_tests`) unmasked, before you call the row done.

## `run_probe` usage

- `probe` is the exact command to run on both trees (or a script path; in a VM prefer `/tmp/probe-<row>.py|sh`). It must live under `/tmp`, `/var/tmp` or the workspace - `..`, NUL, and any path inside the pristine tree are rejected.
- `expect`: `red_then_green` (default), `red` (before the fix), `green` (behaviour that must stay green on both trees). Declare it before running; the tool judges that declaration.
- `timeout_s` per run (default 300); `env` is `"K=V;K=V"` applied to both runs (automatic per-tree `PYTHONPATH`/`NODE_PATH` and shared `CARGO_TARGET_DIR` are already set; your entries win).
- Read line 1 `exit code:` (effective verdict code), line 2 `command:` (your probe verbatim), then the `verdict:` line. The pristine tree (`/opt/windagent/pristine` in a VM from the setup snapshot; a detached git worktree of the base commit on the host) is never written by the tool.

## Verdict matrix

| Pristine | Current | Verdict | Meaning / next action |
|---|---|---|---|
| red | green | `RED_THEN_GREEN` | Pass (default): the probe proves the fix. Keep the evidence for the row. |
| green | any | `NOT_RED_ON_PRISTINE` | Error: the probe tests existing behaviour. Rewrite the expected value from the spec or a sibling path, then re-run. |
| red | red | `STILL_RED` (default) / `RED_ON_PRISTINE` (`expect: "red"`) | Default: fix the code or report it still failing - never mark the row done. `expect: "red"` before the fix: reproduced, now implement. |
| red | green under `expect: "red"` | `UNEXPECTED_GREEN` | The fix is already in the current tree; re-run with the default if that was intended. |
| green | green under `expect: "green"` | `GREEN_ON_BOTH` | Pass: guards behaviour that must not change. |
| timeout / unknown exit / no pristine tree | - | `INCONCLUSIVE` / `PRISTINE_UNAVAILABLE` | Never a pass: narrow the probe, raise `timeout_s`, or create the pristine tree, then re-run. |
