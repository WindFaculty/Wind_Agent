# 07 — Fixes applied

All changes are uncommitted on `fix/g04-full-stabilization-before-g05` (HEAD `d17480e` = baseline snapshot). Diffstat of tracked files:

| File | Δ | Bug |
|---|---|---|
| `apps/cli/src/commands/chat.rs` | +2 | B07 |
| `config/agents.toml` | +1/−1 | B07 |
| `crates/wind-agent-runtime/src/coding.rs` | +205/−63 | B02, B07 |
| `crates/wind-agent-runtime/src/lib.rs` | +1/−1 | B07 |
| `crates/wind-agent-runtime/src/service.rs` | +280/−82 | B02, B03 |
| `crates/wind-agent-runtime/src/types.rs` | +51 | B02, B07 |
| `crates/wind-agent-runtime/src/verification.rs` | +70/−4 | B06 |
| `crates/wind-app/src/tooling.rs` | +28/−9 | B07 |
| `crates/wind-model-gateway/src/service.rs` | +40/−13 | B05 |
| `crates/wind-model-gateway/tests/gateway_pipeline.rs` | +9/−4 | B05 |
| `crates/wind-providers/src/openrouter.rs` | +149/−6 | B01 |
| `crates/wind-providers/src/scripted.rs` | +64/−2 | B08 |
| `crates/wind-storage/src/repository.rs` | +27 | B03 |
| `crates/wind-tool-runtime/src/pipeline.rs` | +34/−14 | B04 |
| **Total** | **+866/−97** | |

Untracked: `crates/wind-app/tests/g04_stabilization.rs` (514 lines, 7 tests), `artifacts/g04-stabilization/`.

## What changed, by bug

- **B01** — `process_payload` now canonicalizes reasoning from `reasoning`, `reasoning_content`, or `reasoning_details[].text` (first non-empty wins, so no duplication); a shared `saw_activity` flag is set by text, reasoning and tool-call fragments so the first-token timeout cannot fire mid-reasoning. Unit tests added.
- **B02** — new `CompletionOutput { Text, ToolCalls, ReasoningOnly, Empty, Truncated, Filtered }` with `is_usable()`. `service.rs` validates every completed response before persisting `Completed`; unusable rounds produce bounded feedback + nudge via `unusable_output_feedback`; `finish_reason=length` never becomes the final answer. `coding.rs` wires the classification into the coding loop.
- **B03** — `TurnRepository::start_running_if_nonterminal` performs a guarded `UPDATE ... WHERE state IN ('CREATED','RUNNING')`; the agent runtime refuses to continue a turn whose terminal state already won (cancellation cannot be resurrected).
- **B04** — `ToolOperationRepository::transition` returns `changed`; deny / finish / recovery paths bail with `StorageError::Invariant` when the row was concurrently resolved, so no stale terminal event is emitted.
- **B05** — gateway emits a terminal `Error` exactly once: adapter-emitted errors are tracked (`consumer_saw_error`), uncommitted failures surface once at the end of retry/fallback, post-commitment failures surface once and are never stitched.
- **B06** — verification failure detail now includes the command (`executable + args`) and bounded stdout (4 kB) / stderr (2 kB) tails, marked truncated when cut.
- **B07** — `DEFAULT_CODING_INSTRUCTION` + `RuntimeConfig::coding_instruction()` (from `config/agents.toml [coder].instruction`, trusted TaskTurn channel), threaded through `CodingLoop::with_instruction` from the composition root. Instruction: inspect before editing, act with tools instead of describing, don't repeat unchanged tool calls, run checks, stop and summarize.
- **B08** — scripted scenarios and regression tests listed in 01.

## Key invariants enforced by the diffs

`I03` (no stitching after commitment), `I06` (invalid calls not dispatched), `I08/I09` (terminal immutability), `I10` (coding completion after verification), `I11` (transport retries vs semantic repair are distinct paths), `I15` (empty output cannot complete), `I16` (reasoning never dropped).
