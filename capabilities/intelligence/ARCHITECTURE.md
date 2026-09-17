# capabilities/intelligence — architecture

## Authority

| Decision | Owner |
|---|---|
| What L1 records exist? | `domain::records` |
| What relation kinds exist and which way do they point? | `domain::relation::RelationKind` |
| Are two snapshots equal (same facts)? | `snapshot::IndexSnapshot::new` (canonicalization + diff) |
| Which symbol does a definition query find first? | `ranking::rank` (match strength, kind priority) |
| How are references/callers/callees/tests/imports queried? | `query::CodeIndex` |
| How far does a neighbor/path traversal go? | `graph::RelationGraph` (BFS, allowed edge kinds) |
| Which file extension is a language / test / documentation? | `language::pack` + path classifiers |
| How is a Rust file parsed into symbols? | adapter `intelligence/parser/rust.rs` (Tree-sitter) |
| How is a Python file parsed into symbols/tests? | adapter `intelligence/parser/python.rs` (Tree-sitter, P20.6) |
| Where do responsibility labels and invariants come from? | adapter `intelligence/parser/markdown.rs` (P18.4) |
| Which import target resolves to which file? | adapter `intelligence/index/resolver.rs` (conservative, Rust + Python) |
| When is a file re-parsed? | content hash comparison (`IndexStore::stored_hashes`) |
| Is the index corrupt? | `persistence::IndexStore::open` (`PRAGMA quick_check` + schema version) |
| How do index facts become planner architecture facts? | adapter `intelligence/architecture.rs` |
| Which tests cover a changed file? | adapter `agent/verification_targets.rs` (`tested_by` + heuristic, P20.4) |

## Invariants

1. **Deterministic facts** — a snapshot is canonical: every list is sorted and
   deduplicated by an explicit key, so identical facts always compare equal and
   query results always have the same order.
2. **Hash invalidation** — a file is retained if and only if its content hash
   matches; mtimes and git revisions never decide (dirty workspaces are
   first-class, P17.4).
3. **Conservative resolution** — cross-file edges are created only for
   unambiguous targets (unique in the file, else unique workspace-wide).
   Unresolved names are not guessed; they stay `External`/omitted.
4. **Atomic incremental update** — changed files' facts are deleted and
   reinserted in one transaction; deleted files are dropped; resolution runs
   in memory over the complete fact set.
5. **Deterministic rebuild** — a missing/corrupt/version-mismatched index is
   deleted and rebuilt; the rebuilt snapshot is byte-for-byte the same as a
   fresh build of the same workspace.
6. **Source over documentation** — `FactOrigin` rank is `Source > Config >
   Documentation`; README/ARCHITECTURE facts never outrank source facts
   (P17.7).
7. **Local-only index** — `repo/.wind/` is never committed; the adapter adds
   exactly one `.wind/` entry to `.git/info/exclude`.
8. **No infrastructure in core** — no Tree-sitter, SQLite, filesystem or OS
   type crosses the `wind-code-intelligence` boundary (policy-checked).

## Dependency position

```text
capabilities/intelligence/wind-code-intelligence
        │ depends on
        ▼
(no workspace crate; thiserror only)

adapter:   adapters/wind-adapters/src/intelligence/{workspace,parser,index,persistence}
           ──implements──► wind-code-intelligence::CodeIntelligencePort
           uses tree-sitter + tree-sitter-rust + rusqlite + sha2 + toml
```

`wind-agent` never talks to intelligence directly; later phases reach it
through Context (P18 planner) or through tools (P20), never by parsing the
repository themselves.

## Deferred to later phases

- TypeScript/Java language packs (after P21); the schema is already
  language-agnostic (P20.6 proved it with Python).
- Persisting *resolved* edges is deliberately avoided until profiling needs
  it; resolution is cheap in memory and always derived from stored raw facts.
- LLM-written L1 is never a path: parsing stays deterministic.
