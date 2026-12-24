---
name: requesting-review
description: Use when implementation is done and probes are green, before the final commit or final reply - call the request_review tool so the host hands a read-only reviewer the requirements, checklist, ledger and capped BASE..HEAD diff; act on the compact marker, verify each finding with a probe, fix Critical/Important, rule the rest, and re-review once after a Critical fix
---

# Requesting Review

The reviewer gets a packet built by the host, never your narrative.

## When

- Autonomous mode (finish gate on): mandatory once per turn while more than ~20% of the budget remains. The finish gate bounces a final answer without a review; do not wait for it.
- Interactive: optional; use it for risky or multi-file changes, or when the user asks.
- Never in Plan/Spec mode (`request_review` is blocked there).

## Before you call

1. Probe registry green and complete: every checklist row has an asserting command, run after its last edit.
2. `git status --porcelain` shows only intended files; scratch under /tmp or .windagent/tmp/ stays where it is.
3. Commit WIP (`git add -A && git commit -m wip`) so the diff is stable.

## Call

`request_review` with:

- `focus`: the checklist row or spec sentence you are least sure about (one line).
- `since`: the previous review id (e.g. `rev-3`), only for the scoped re-review after a Critical fix.

Do not paste the diff, tests or your summary into the task: the host attaches them. Anything you write is only a focus hint.

## Forks before review

When two candidate readings both survive your probes, compare them with
`candidate_select` (see verification-before-completion) instead of asking the
reviewer to guess. If `candidate_select` reports a tie, ask the reviewer for
ONE discriminating probe (spec sentence -> command -> expected), run it on the
tied candidates, and prefer the passer.

## The marker (what you get back)

The tool result is a compact marker, not the reviewer's prose:

```text
REVIEW rev=3 verdict=fix-first findings=2 dropped=1 pre_existing=0 timeout=false raw=.windagent/review/rev-3.md
F1 severity=Critical path=src/x.rs line=42 confidence=8 spec="<cited spec sentence>" claim="<what is wrong>"
```

- `verdict=ready`: no blocking Critical/Important finding survived host validation. Minor findings may remain - fix them or rule them deferred.
- `verdict=fix-first`: the `F<n>` lines are the blocking findings to act on, most severe first.
- `verdict=invalid`: no usable verdict (timeout, unparseable or ambiguous output) - it is never `ready`. Retry once with a narrower `focus`, or use `REVIEW SKIPPED` below when budget is low.
- `dropped=<n>`: findings the host discarded (uncited spec, missing/out-of-range file:line, empty counterexample or fix, confidence below 5, duplicate, over the cap of 6, or malformed).
- `pre_existing=<n>`: findings on files outside this change - counted only, they cannot block finishing.
- `raw=<path>`: the full reviewer output (blind cases, counterexamples, fixes, declined-to-judge list). `read_file` it only when you need that detail.

## After the review

For every finding, in order:

1. Reproduce its counterexample with a probe before changing code. If it does not reproduce, rule it false-positive with the probe output and a verbatim spec quote.
2. Critical: fix immediately, re-run the registry, then one scoped re-review (`since: <id>`).
3. Important: fix before finishing; re-run the registry.
4. Minor: fix if cheap, else rule it deferred in the final answer.
5. Never dismiss a finding silently. The finish gate needs each Critical/Important finding either fixed after the review or ruled in your final answer, in this exact grammar:

```text
REVIEW RULING F1: false-positive because "<verbatim spec quote>"
REVIEW RULING F2: fixed-by `<command>`
REVIEW RULING F3: deferred: <reason>
REVIEW SKIPPED: <reason>
```

A false-positive ruling needs a spec quote of at least 20 characters, verbatim from the requirements. `fixed-by` needs that exact command green after the review. `deferred` is accepted only for Minor findings or when less than 15 minutes remain. `REVIEW SKIPPED` is written once, only when budget is low and no new review is demanded.

## Push back

Push back only with a probe or a spec citation, never with preference. The reviewer can be wrong; the ruling format is how you say so on the record.
