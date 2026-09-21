# Codex Implementation Plan — Phase FX19-W1: Architecture Routing & P21 Acceptance Gate Alignment

## Goal
Fix the 4 routing misclassifications in `adapters/wind-adapters/tests/p21_acceptance.rs` (`every_acceptance_task_plans_with_authoritative_evidence`):
1. `local-tool-result-summary` (expected `adapters`, currently routed to `capabilities/execution`)
2. `multi-provider-fallback` (expected `services/router`, currently routed to `capabilities/execution`)
3. `feature-context-delta` (expected `capabilities/intelligence/context`, currently routed to `capabilities/execution`)
4. `reg-large-tool-result` (expected `adapters`, currently routed to `runtime`)

## Root Cause Analysis
1. In `adapters/wind-adapters/src/intelligence/architecture.rs`, `capability_area` previously mapped all `integrations/*` crates to `"capabilities/execution"`. This artificially inflated the vocabulary of `capabilities/execution` with tokens from 12+ integration crates (such as `attempt`, `provider`, `context`, `registry`, etc.), causing tasks intended for `adapters`, `services/router`, and `capabilities/intelligence/context` to be hijacked by `capabilities/execution`.
According to `integrations/CAPABILITY.toml`, the capability ID is `"integrations"`, not `"capabilities/execution"`. Mapping `integrations/*` crates to `"integrations"` (consistent with the workspace layout rule `parts[..parts.len() - 1].join("/")`) restores clean vocabulary boundaries.
2. In `adapters/wind-adapters/README.md`, `reg-large-tool-result` ("Fix artifact spill of a large tool result in the tool pipeline.") was routing to `runtime` because `runtime/wind-runtime/README.md` carries "spill" while `adapters/wind-adapters/README.md` only had "Tool execution pipeline + concrete tools". Updating the routing row in `adapters/wind-adapters/README.md` to declare responsibility for tool execution pipeline and artifact spill (e.g. `| Tool execution pipeline, artifact spill + concrete tools | src/tools/ |`) ensures `adapters` is identified as primary.

## Applicable Acceptance Criteria
1. Edit `adapters/wind-adapters/src/intelligence/architecture.rs`:
   - Ensure `capability_area` handles `integrations` correctly according to `integrations/CAPABILITY.toml` (area `"integrations"`), without dumping all integrations into `"capabilities/execution"`.
2. Edit `adapters/wind-adapters/README.md`:
   - Include `artifact spill` in the routing table for `src/tools/`.
3. Validation:
   - Run `cargo test -p wind-adapters --test p21_acceptance`. All 5 tests including `every_acceptance_task_plans_with_authoritative_evidence` must pass (24 of 24 tasks routed correctly).
   - Run `cargo test -p wind-adapters --test planner_routing` to ensure P14 routing cases continue to pass.
   - Run `cargo test -p wind-architecture-tests` to ensure architecture rules remain valid.
4. Do not commit or push to git.

## Implementation Instructions
1. Check `adapters/wind-adapters/src/intelligence/architecture.rs` `capability_area` function.
2. Check `adapters/wind-adapters/README.md` routing table.
3. Apply the minimal, targeted adjustments.
4. Run `cargo test -p wind-adapters --test p21_acceptance`.
5. Run `cargo test -p wind-adapters --test planner_routing`.
6. Report changed files, test output, blockers, and deviations.
