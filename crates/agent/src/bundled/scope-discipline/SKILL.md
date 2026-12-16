---
name: scope-discipline
description: Use throughout implementation of any spec or issue fix - implement only validations, errors, and behavior the spec enumerates; do not invent overlap errors, extra sanitizers, permissive fallbacks, or new success paths, and preserve every field/behavior the spec does not say to change
---

# Scope Discipline

The spec is the whole contract. Silence is not permission to invent - in either direction.

## Rules

1. Errors/validations: raise ONLY the errors the spec enumerates, with the named type. Filter-style options (include/exclude, allow/deny lists) compose sequentially by default: select/order, then remove/record. Overlap of include and exclude is a filter, not an error, unless the spec says so.
2. Unsupported paths stay unsupported: if the spec defines a method only for supporting transports/implementations, others must RAISE as before. Do not add a generic fallback that makes every implementation succeed. Unnamed surfaces stay unsupported even when a named sibling gains the capability. Probe the unnamed path raising; a generic fallback that makes it succeed is a defect, not a convenience. The counterpart rule in spec-to-checklist (`Named vs unnamed callers`) lists every caller but grants the new behaviour only to callers the spec names.
3. Preserve unspecified surface: fields not named for clearing/normalization pass through verbatim (continuation flags, metadata); existing rejections/throws in the codebase stay unless the spec explicitly replaces them - check existing tests before removing any.
4. No invented tiebreaks or fallbacks: equality under the active comparison mode returns Equal and falls through to later keys/final tiebreaks; do not decide ties with raw values inside a comparator. Sequential candidate filtering beats parallel/bulk-set tricks that lose ordering or provenance.
5. Exact allowlists stay exact: sanitizers, keywords, classifiers, and recognized literals come from the spec text ONLY. Probe negative cases (near-miss functions/literals must NOT be treated specially) and synonyms the spec wording implies - both directions.
6. Mirror sibling forms, invent none: new public API copies the call form, naming, and receiver style of the closest sibling export. If the spec names a constructor/factory, it must exist in exactly that form - verify with a probe before building on it.
7. No unrelated refactoring, no new abstraction without a second call site, no `while I'm here` cleanup inside a fix (separate commit/branch if the harness allows).
8. Keep a deviation list: every behavior you chose where the spec was silent, one line each, in your final summary for the reviewer to rule on. In autonomous mode the affected row is submitted `spec_silent`; never upgrade it to `verified`.

## Worked example (named vs unnamed)

Spec names `load_file` only. Two rows, two probes:

- Named: a `kind: "entry"` row probes the new behaviour through `load_file` -
  green after your change.
- Unnamed sibling `load_string`: a `kind: "unsupported"` row probes that it
  still raises (or returns the old result) after your change. If your change
  makes the unnamed path succeed, that is scope creep - revert that part,
  however convenient the shared helper made it look.
