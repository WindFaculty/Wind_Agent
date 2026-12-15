---
name: test-first-bugfix
description: Use when fixing a bug or implementing behavior where a reproduction exists - write a failing asserting probe first, watch it fail for the expected reason, then make the minimal fix; for features, write the first-slice probe before production code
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
- Keep probes/scratch outside the change and delete them before finishing; add real tests only when the repository's conventions or the task call for them. Their registry (command list) lives in your todo.
