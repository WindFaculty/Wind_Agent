# repo-tour skill

Produce a short, source-grounded tour of a repository: its languages, module
layout, entry points and the files a newcomer should read first.

## When to use

- The user asks "what is this repository?", "give me a tour" or "where do I
  start?".
- You need a bounded orientation before a larger change.

## When not to use

- The user asks for a specific bug fix or a single-file answer; use normal
  code intelligence instead.
- The path is outside the project root, or the code index is stale.

## Preconditions

- `repo.read` is granted and the code index for the requested revision exists.
- The project root is a known workspace; protected paths are never read.

## Sequence

1. Resolve the project root and verify the index revision is fresh.
2. Read the top-level manifest files and the module map.
3. Summarize languages, module layout and entry points.
4. List the three files a newcomer should read first, with reasons.

## Acceptance

- Every claim cites a file path that exists in the index.
- The summary stays within the declared output limit (256 KiB).
- Unknowns (for example an unknown license) are reported as unknown, never
  invented.

## Recovery

- If the index is stale, refresh it once and retry; if it is still stale,
  return a partial tour with the missing areas marked unknown.
- If `repo.read` is denied, stop and request the grant; do not fall back to a
  hidden executable.
