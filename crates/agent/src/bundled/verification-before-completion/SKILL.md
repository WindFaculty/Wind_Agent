---
name: verification-before-completion
description: Use when about to claim work is complete, fixed, or passing, before committing or finishing - requires fresh full verification commands, exit codes, probe-registry re-runs on the final tree, and git status showing only intended files
---

# Verification Before Completion

NO COMPLETION CLAIMS WITHOUT FRESH VERIFICATION EVIDENCE

## The gate (before commit AND before finishing reply)

1. IDENTIFY the command that proves each checklist row. "Tests pass" needs a real 0-failure run now.
2. RUN it fresh and in full. Never pipe through tail/head without preserving the exit code (pipefail or check PIPESTATUS); a masked exit 0 over failures is a failed verification.
3. READ full output: exit code, failure counts, and any line naming a test in a file you touched.
4. Re-run the entire probe registry from spec-to-checklist. Any edit since a probe ran invalidates that probe - including renames, moves, and cleanups.
5. Re-run existing tests for the touched area unmasked. If mass failures appear, establish the baseline (git stash, re-run pristine tree) before dismissing any of them as pre-existing; check environment causes (locale/UTF-8, interpreter, PATH) with one explicit re-run.
6. Red-green once per bugfix row: revert only the fix, confirm the probe fails for the expected reason, restore, confirm pass.
7. If the task asks for commits, commit first, then re-run registry + touched tests on the committed tree. Fix on the branch and amend; never verify a transient tree that no longer exists.
8. `git status --porcelain`: only intended source files. No scratch, probe, helper, generated, or test files in the patch. Delete or exclude them explicitly. Keep probes/scratch outside the change and delete them before finishing; add real tests only when the repository's conventions or the task call for them.
9. In a VM session, scratch probe files go under `/tmp` (outside `/tmp/work`) via `write_file` and run with `run_command`.

## Not sufficient

- Previous green run, "should pass", linter/typecheck as a substitute for tests, partial suite, a probe that prints the right-looking value, your own summary of the diff.
- Leaving any self-probe failure unexplained. Either fix it, prove it pre-existing on the pristine tree with output, or list it as unresolved in the final summary.

## Claims must cite evidence

Say "136/137 pass; 1 unresolved: <row> - <command> output" - never "done" while a row is red or unrun.
