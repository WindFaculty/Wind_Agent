---
name: spec-to-checklist
description: Use when starting any issue, feature spec, or instruction before writing code - turn every spec sentence into an asserting probe/checklist row and enumerate boundary values, entry points, root kinds, error identity, API receivers, and precedence across nesting levels
---

# Spec To Checklist

No production code until every spec sentence has a row you can run.

## Build the matrix first (first fraction of the budget)

1. Copy each spec sentence into `todo_write` items. One sentence = one row.
2. For each row, write the expected result BEFORE running anything, derived from the words of the spec, not from your implementation idea.
3. Expand each row along every axis it touches:

- Boundary values: 0, 1, 2, max, empty, null/none/absent, equal-after-folding, leading zeros.
- Malformed variants: unterminated quote, dangling escape, missing/duplicate/unknown keys, wrong types, empty after stripping.
- Presence combinations: primary present/absent x each alias/option present/absent; required x optional; enabled x disabled.
- All entry points: grep every caller of sibling functions (Parse vs ParseSrc, load vs inline, sync vs async, each transport, each public surface). Hook the lowest shared function or update every caller.
- All root kinds: if a feature works at a root, probe item, map, list, record, anyOf/union, lazy/recursive, and top-level scalar roots.
- Error identity: exact class AND instanceof/issubclass against the consumer-visible class AND name/message. Probe bare and wrapped in the feature's own try/catch/error channel.
- API surface: exact call form from the spec (template-tag factory vs method vs constructor), receiver mutability (immutable/shared binding must compile), full returned struct field-by-field, not the one derived field you computed.
- Precedence across nesting: competing values at EVERY level (route, inner include, outer include, router, app), minimum three nested levels with arguments at two levels. A value already resolved by an inner level must outrank an outer argument unless the spec says otherwise.
- Identity/default values are explicit outputs: span/count/enum = 1, true, 0 must still emit the spec'd attribute/field when the node is present.
- Consumer channel: assert what the consumer OBSERVES (streamed record, context array, accessor return shape, serialized output), never only the internal field your implementation chose to fill.

## Probe rules

- Every probe asserts; a probe that only prints is exploration, not evidence. Label print-probes exploration and never count them green.
- Suspicious output that matches your own error message or a plausible-looking order is a hypothesis to re-check against the spec sentence, never acceptance.
- Keep a probe registry: one runnable file/command per row, listed in a todo. Re-run the whole registry after every refactor and on the final tree.
- If a row's expected result cannot be derived from the spec, write "spec silent" and use scope-discipline; do not invent the row's semantics.
- Keep probes/scratch outside the change and delete them before finishing; add real tests only when the repository's conventions or the task call for them.
- In a VM session, scratch probe files go under `/tmp` (outside `/tmp/work`) via `write_file` and run with `run_command`.
