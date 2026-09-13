# 04 — Bug inventory

Format per prompt §56. IDs are internal to this stabilization.

## B01 — Reasoning stream variants dropped / false first-token timeout
- Severity: P0
- Subsystem: `wind-providers` (OpenRouter/OpenAI-compatible adapter)
- Symptom: providers sending `reasoning_content` (or `reasoning_details` only) lost reasoning; reasoning-only streaming counted as "no activity" so the first-token timeout could fire while the model was legitimately thinking.
- Reproduction: `parse_delta` unit tests with each field shape; live A-BUG-02 baseline showed reasoning-heavy responses.
- Expected: every known reasoning shape forwarded once; any delta resets the timeout gate.
- Actual: only `reasoning` was parsed; `reasoning_content` dropped; `saw_token` stayed false during reasoning.
- Root cause: hardcoded single field; timeout gate tied to visible text only.
- Evidence: `crates/wind-providers/src/openrouter.rs` tests (`reasoning_content_alias_is_forwarded_and_counts_as_activity`, `reasoning_is_not_duplicated_when_details_repeat_it`, `reasoning_details_is_the_fallback_shape`).
- Fix: `reasoning_text` fallback chain (`reasoning` → `reasoning_content` → `reasoning_details[].text`); `saw_activity` set by text, reasoning and tool fragments.
- Regression risk: low; single-code-path change with unit tests.

## B02 — Empty / reasoning-only / truncated completion could become COMPLETED
- Severity: P0
- Subsystem: `wind-agent-runtime`
- Symptom: `finish_reason=stop` with empty text/reasoning/tool_calls (or reasoning-only, or `length`-truncated output) could be treated as a final answer.
- Reproduction: scripted scenarios `g04-empty-completion`, `g04-empty-then-fix`, `g04-length-then-fix`; tests in `g04_stabilization.rs`.
- Expected: classify output; only text or valid tool calls are usable; empty/reasoning-only gets a bounded recovery nudge, truncated is never executed.
- Actual: `TurnOutcome::Completed` had no output classification.
- Root cause: completion contract checked only for transport success, not semantic usability.
- Evidence: `empty_completion_never_silently_completes`, `empty_completion_is_recovered_by_a_nudge`, `truncated_completion_is_not_treated_as_final_answer`.
- Fix: `CompletionOutput` enum (Text/ToolCalls/ReasoningOnly/Empty/Truncated/Filtered) in `types.rs`; validation + nudge in `service.rs`/`coding.rs`.
- Regression risk: medium (touches completion semantics) — covered by new + existing E2E (`e2e_05_failed_verification_never_completes`).

## B03 — Terminal turn could be resurrected
- Severity: P0
- Subsystem: `wind-storage` + `wind-agent-runtime`
- Symptom: a concurrent cancellation / late write could move a terminal turn back to RUNNING and later COMPLETED.
- Reproduction: `terminal_turn_cannot_be_resurrected` (cancel wins, RUNNING write refused).
- Expected: only CREATED/RUNNING can transition to RUNNING; terminal states are immutable.
- Actual: unconditional UPDATE of turn state.
- Root cause: no state guard in the durable transition.
- Evidence: `repository.rs::start_running_if_nonterminal` (`WHERE state IN ('CREATED','RUNNING')`), test above; invariant I08/I09.
- Regression risk: low.

## B04 — Tool operation terminal events could be emitted for already-resolved rows
- Severity: P0
- Subsystem: `wind-tool-runtime/src/pipeline.rs`
- Symptom: deny/finish/recovery paths could emit terminal events (DENIED/SUCCEEDED/FAILED) when the durable row was concurrently resolved — stale events, ambiguous re-execution.
- Expected: emit a terminal event only if the durable transition actually changed the row.
- Root cause: `transition()` result ignored; events written unconditionally.
- Evidence: transitions now return `changed`; all three paths return `StorageError::Invariant` otherwise; suite green.
- Regression risk: medium (tool path) — existing tool pipeline state-machine tests pass; **no dedicated new test for the concurrent race** (gap noted in 11).

## B05 — Gateway emitted duplicate terminal Error events
- Severity: P1
- Subsystem: `wind-model-gateway`
- Symptom: a post-commitment provider failure could surface two `ModelStreamEvent::Error` events (adapter + attempt layer).
- Expected: exactly one terminal error event; retries/fallbacks only before commitment.
- Root cause: unconditional error emission after attempt termination.
- Evidence: `gateway_pipeline.rs` asserts exactly one Error for the post-commitment failure case; `consumer_saw_error` + `committed` guard in `service.rs`.
- Regression risk: low.

## B06 — Verification failure feedback was not actionable
- Severity: P1
- Subsystem: `wind-agent-runtime/src/verification.rs`
- Symptom: repair prompt said only `exit_code=... state=...`; model had to guess why verification failed.
- Expected: failing command + exit code + bounded stdout/stderr tail.
- Evidence: `verification_failure_feedback_includes_command_output`.
- Regression risk: low.

## B07 — Weak coding instruction / stop condition
- Severity: P1
- Subsystem: `wind-agent-runtime` (`types.rs`), `wind-app/src/tooling.rs`, `apps/cli`, `config/agents.toml`
- Symptom: model described edits instead of making them, re-read unchanged files, repeated tool calls; A-BUG-02 baseline burned 47k output tokens and hit the 900 s cap.
- Expected: act via file tools, don't repeat tool calls whose result is unchanged, stop calling tools when done.
- Fix: `DEFAULT_CODING_INSTRUCTION` + `CodingLoop::with_instruction` from `config/agents.toml [coder].instruction` (trusted TaskTurn channel).
- Evidence: after-phase medians — tool calls 16→12, output tokens 18,022→8,350, wall 359→193 s on the same model.
- Regression risk: low.

## B08 — Missing regression coverage for the fixed semantics
- Severity: P2
- Subsystem: tests / scripted provider
- Fix: 4 scripted scenarios + 7 app-level regression tests + 4 provider unit tests (see 01).

## Status summary

| ID | Severity | Status |
|---|---|---|
| B01 | P0 | FIXED + tests |
| B02 | P0 | FIXED + tests |
| B03 | P0 | FIXED + test |
| B04 | P0 | FIXED; race itself not unit-tested (gap) |
| B05 | P1 | FIXED + test |
| B06 | P1 | FIXED + test |
| B07 | P1 | FIXED; benchmark-measured |
| B08 | P2 | DONE |

No P3 items were pursued in this round.
