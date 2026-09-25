# features/coding — Code Intelligence

Code Intelligence capability (P17, Python pack P20): repository facts (L1) and
relations (L2) built deterministically from source, exposed through graph
queries. It answers *what is true* — Context decides what enters the model,
Agent executes tasks, Tools expose explicit actions.

```text
features/coding/wind-code-intelligence   domain: records, graph, queries, ranking
infrastructure/adapters/wind-adapters/src/intelligence    implementation: scan, parse, index, persist
```

The core crate is domain only: no filesystem, no database, no OS. Parsing
(Tree-sitter Rust), the `.wind/intelligence/` index and workspace scanning live
in `wind-adapters` and implement the `CodeIntelligencePort`.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| L1 record vocabulary (file, symbol, import, test, config, docs) | `features/coding/wind-code-intelligence/src/domain/records.rs` |
| L2 relation vocabulary (defines, contains, imports, calls, ...) | `features/coding/wind-code-intelligence/src/domain/relation.rs` |
| Snapshot canonicalization / deterministic order / diff | `features/coding/wind-code-intelligence/src/snapshot/mod.rs` |
| Graph traversal (neighbors, dependency_path) | `features/coding/wind-code-intelligence/src/graph/mod.rs` |
| Definition/reference/call/test/import queries | `features/coding/wind-code-intelligence/src/query/mod.rs` |
| Result ranking (match strength, kind priority) | `features/coding/wind-code-intelligence/src/ranking/mod.rs` |
| Language packs / test path and documentation classification | `features/coding/wind-code-intelligence/src/language/` |
| Port consumed by P18/P20 (index + refresh) | `features/coding/wind-code-intelligence/src/query/port.rs` |
| L3 architecture fact mapping for the planner (P18.4) | `infrastructure/adapters/wind-adapters/src/intelligence/architecture.rs` |
| Tree-sitter Rust parsing (symbols, calls, impls) | `infrastructure/adapters/wind-adapters/src/intelligence/parser/rust.rs` |
| Tree-sitter Python parsing (classes, imports, pytest mapping) | `infrastructure/adapters/wind-adapters/src/intelligence/parser/python.rs` |
| README/ARCHITECTURE routing rows + invariants | `infrastructure/adapters/wind-adapters/src/intelligence/parser/markdown.rs` |
| Cargo manifest facts | `infrastructure/adapters/wind-adapters/src/intelligence/parser/manifest.rs` |
| Cross-file relation resolution | `infrastructure/adapters/wind-adapters/src/intelligence/index/resolver.rs` |
| Incremental refresh orchestration | `infrastructure/adapters/wind-adapters/src/intelligence/index/mod.rs` |
| Workspace scan / hashes / `.git/info/exclude` | `infrastructure/adapters/wind-adapters/src/intelligence/workspace/mod.rs` |
| SQLite index schema / persistence | `infrastructure/adapters/wind-adapters/src/intelligence/persistence/store.rs` |
| P20 symbol tools / batch reads | `infrastructure/adapters/wind-adapters/src/tools/concrete/{symbols,query,batch}.rs` |
| P20 targeted verification planner | `infrastructure/adapters/wind-adapters/src/agent/verification_targets.rs` |

## Ownership

- Parsing is deterministic (Tree-sitter); an LLM never creates L1 facts.
- Rust (P17) and Python (P20) share one schema: a Python class indexes as a
  type symbol (`Struct`), a method as a `Function`, a module constant as a
  `Const`; pytest functions become `TestRecord`s with `tested_by` edges just
  like `#[test]`.
- Invalidation is by **content hash**, never by mtime or git revision, so a
  dirty workspace is indexed exactly as it is.
- Relations are conservative: an edge exists only when its target is
  unambiguous in the file or uniquely workspace-wide; unresolved names stay
  unresolved (no guessing).
- Architecture documentation facts are indexed but ranked below source and
  config facts (P17.7). Routing rows (label + targets) and `Invariants` list
  items are indexed as documentation facts; the P18 planner derives L3 from
  them plus package/module boundaries and L2 relations.
- The index is local-only: `repo/.wind/` plus one `.git/info/exclude` entry.
  Schema v2 adds `routing_rows` and `invariants` to documentation facts; a
  version mismatch rebuilds the index deterministically.
- No semantic embedding in L1/L2.

## Test

```text
cargo test -p wind-code-intelligence                 # domain/query/ranking/graph
cargo test -p wind-adapters --test code_index_rust   # L1/L2 acceptance corpus
cargo test -p wind-adapters --test code_index_python # P20.6 Python language pack
cargo test -p wind-adapters --test code_index_incremental # P17.6 incremental gate
cargo test -p wind-adapters --test planner_routing   # P18 L3 routing gate (P14 8/8)
cargo test -p wind-adapters --test p20_symbol_tools  # P20 symbol/batch tool gates
cargo test -p wind-adapters --test p20_verification_targets # P20.4 targeted tests
cargo test -p wind-architecture-tests                # dependency direction, file size, boundaries
```
