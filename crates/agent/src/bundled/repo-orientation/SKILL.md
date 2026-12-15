---
name: repo-orientation
description: Use when starting work in an unfamiliar repository or touching a new subsystem - find build/test commands, instruction files, similar code, all callers, and existing test assertions for the touched area, timeboxed within the first fraction of the budget and ending with a first failing probe
---

# Repo Orientation

Timebox: the first ~10% of the budget shown to you (steps/time). Orientation ends when your first spec-to-checklist probe runs - not when you feel informed.

## Inventory (in order)

1. List the root; read README, root AGENTS.md/CLAUDE.md, and any AGENTS.md/CLAUDE.md in directories you will touch (hosts often load only the root one).
2. Build/test truth from manifests and CI config (package.json scripts, pyproject, go.mod, Cargo.toml, Makefile, .github/workflows): exact test command, interpreter/toolchain actually on PATH (which python3/node/go, version, venv), and any required env file the task mentions - source it in commands.
3. `git status`, current branch, base tag/commit. Create a feature branch only if the task or repo conventions call for one.
4. Find the closest existing implementation of a similar feature and read it completely. Note its conventions: error types, factory/export forms, precedence handling, reset/cleanup points.
5. Grep ALL callers/definitions of every symbol you will touch, including sibling entry points and non-obvious ingestion paths (file loaders, transports, registries, generated code paths). Record the list in your todo; spec-to-checklist probes each one.
6. Read existing tests for the touched functions fully - especially assertions on exact exception types, exact key sets/order, Object.keys-style surfaces, and throws/reject expectations. Existing assertions are spec you must not break; wiring changes must fit inside them.
7. Run the touched-area existing tests once on the pristine tree to establish the baseline (and spot environment issues like locale/interpreter while they are cheap).

## Output

A todo with: build/test commands decided, entry-point list, similar-code reference file:line, baseline result. Then spec-to-checklist.
