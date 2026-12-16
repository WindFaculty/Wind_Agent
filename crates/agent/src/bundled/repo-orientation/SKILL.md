---
name: repo-orientation
description: Use when starting work in an unfamiliar repository or touching a new subsystem - find build/test commands, instruction files, similar code, all callers, and existing test assertions for the touched area, timeboxed within the first fraction of the budget and ending with a first failing probe
---

# Repo Orientation

Timebox: the first ~10% of the budget shown to you (steps/time). Orientation ends when your first spec-row probe runs - not when you feel informed.

## Inventory (in order)

0. Call `repo_map` once with the task's own identifiers. It returns a ranked signature index (paths, line counts, top-level signatures), not source: read the exact range with `read_file` before editing anything. If a file you need is absent, it was ranked out or ignored - call `repo_map` again with a narrower query or path instead of shell `find`/`grep`. Use the map to choose what to read next; never edit from the map.
1. List the root with `list_dir` (depth 2); read README, root AGENTS.md/CLAUDE.md, and any AGENTS.md/CLAUDE.md in directories you will touch (hosts often load only the root one).
2. Build/test truth from manifests and CI config (package.json scripts, pyproject, go.mod, Cargo.toml, Makefile, .github/workflows): exact test command, interpreter/toolchain actually on PATH (which python3/node/go, version, venv), and any required env file the task mentions - source it in commands.
3. `git status`, current branch, base tag/commit (via `run_command`; one of the few shell calls worth paying for). Create a feature branch only if the task or repo conventions call for one.
4. Find the closest existing implementation of a similar feature and read it completely with `read_file`. Note its conventions: error types, factory/export forms, precedence handling, reset/cleanup points.
5. `search_symbol` (definition) for every symbol you will touch, then `grep` for its callers, including sibling entry points and non-obvious ingestion paths (file loaders, transports, registries, generated code paths). Note the list; writing-spec gives each one a spec row. For each caller, record: named-by-spec (gets the new behaviour) or unnamed (must keep raising/unchanged).
6. Read existing tests for the touched functions fully - especially assertions on exact exception types, exact key sets/order, Object.keys-style surfaces, and throws/reject expectations. Existing assertions are spec you must not break; wiring changes must fit inside them.
7. Run the touched-area existing tests once on the pristine tree to establish the baseline (and spot environment issues like locale/interpreter while they are cheap). Record the failing test NAMES of the pristine baseline in the regression row, not just a count.

## Output

Notes (not todo items) with: build/test commands decided, entry-point list, similar-code reference file:line, baseline result (failing test names, not just a count). Then writing-spec (spec rows) and working-checklist (short steps).

Code Map: file:line -- role -- reuse -- do not touch.

Write one Code Map line per relevant file: where it is (`file:line`), what role it plays for this task, what to reuse from it, and what must not be touched. The map is your orientation output: if a step above produced no Code Map line, you have not finished orienting.
