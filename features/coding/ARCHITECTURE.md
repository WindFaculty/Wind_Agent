# features/coding — architecture

Capability `intelligence`, root `features/coding`, crate duy nhất
`wind-code-intelligence` (`features/coding/CAPABILITY.toml`). Đây là **domain
thuần**: L1 facts, L2 relation graph, query deterministic và ranking. Parsing,
workspace scan và persistence nằm ở adapter, không phải ở đây.

`wind-code-intelligence` không sở hữu `agent/context/wind-context`; context thuộc
capability `agent` (root `agent`, crate `agent/context/wind-context`). Xem
[`../../docs/architecture/capability-catalog.json`](../../docs/architecture/capability-catalog.json)
cho ownership đầy đủ của 20 capability.

## Authority

| Quyết định | Owner |
|---|---|
| L1 record nào tồn tại? | `wind-code-intelligence/src/domain/records.rs` |
| Quan hệ nào tồn tại, hướng nào? | `wind-code-intelligence/src/domain/relation.rs` (`RelationKind`) |
| Hai snapshot có bằng nhau (cùng facts)? | `wind-code-intelligence/src/snapshot/mod.rs` (`IndexSnapshot::new`, canonicalize + diff) |
| Symbol nào được definition query trả về trước? | `wind-code-intelligence/src/ranking/mod.rs` (match strength, kind priority) |
| references/callers/callees/imports/tests được query thế nào? | `wind-code-intelligence/src/query/mod.rs` (`CodeIndex`) |
| Traversal đi xa bao nhiêu? | `wind-code-intelligence/src/graph/mod.rs` (`RelationGraph`, BFS, allowed edge kinds) |
| Extension nào là language / test / documentation? | `wind-code-intelligence/src/language/mod.rs` (`LanguagePack` + path classifiers) |
| Generic fact/relation/evidence dùng chung | `wind-code-intelligence/src/domain/generic/` |

Adapter (`infrastructure/adapters/wind-adapters`) giữ toàn bộ I/O:

| Quyết định | Owner |
|---|---|
| Rust file được parse thành symbol ra sao? | `infrastructure/adapters/wind-adapters/src/intelligence/parser/rust.rs` (Tree-sitter) |
| Python file được parse thành symbol/test ra sao? | `infrastructure/adapters/wind-adapters/src/intelligence/parser/python.rs` (Tree-sitter) |
| Responsibility label và invariant lấy ở đâu? | `infrastructure/adapters/wind-adapters/src/intelligence/parser/markdown.rs` |
| Manifest của language pack | `infrastructure/adapters/wind-adapters/src/intelligence/parser/manifest.rs` |
| Import target resolve về file nào? | `infrastructure/adapters/wind-adapters/src/intelligence/index/resolver.rs` (conservative, Rust + Python) |
| Khi nào file được parse lại? | `infrastructure/adapters/wind-adapters/src/intelligence/persistence/store.rs` (so sánh content hash) |
| Index có hỏng không? | `infrastructure/adapters/wind-adapters/src/intelligence/persistence/store.rs` (`PRAGMA quick_check` + schema version) |
| Index fact thành architecture fact của planner ra sao? | `infrastructure/adapters/wind-adapters/src/intelligence/architecture.rs` |
| Test nào cover file vừa đổi? | `infrastructure/adapters/wind-adapters/src/agent/verification_targets.rs` (`tested_by` + heuristic) |
| Workspace scan (bỏ qua thư mục nào) | `infrastructure/adapters/wind-adapters/src/intelligence/workspace/mod.rs` |

## Invariants

1. **Facts deterministic** — snapshot là canonical: mọi list được sort và khử
   trùng theo một khoá tường minh, nên facts giống nhau luôn so sánh bằng và kết
   quả query luôn cùng thứ tự.
2. **Hash invalidation** — file chỉ được giữ khi và chỉ khi content hash khớp;
   mtime và git revision không bao giờ quyết định (workspace bẩn là một trường
   hợp bình thường).
3. **Resolution conservative** — cross-file edge chỉ tạo cho target không mơ
   hồ (duy nhất trong file, nếu không thì duy nhất toàn workspace). Tên không
   resolve được không được đoán; nó giữ `External`/bị bỏ.
4. **Incremental update atomic** — facts của file đổi bị xoá rồi chèn lại trong
   một transaction; file đã xoá bị drop; resolution chạy trong bộ nhớ trên tập
   facts đầy đủ.
5. **Rebuild deterministic** — index thiếu/hỏng/sai schema version bị xoá và
   build lại; snapshot sau rebuild giống hệt một lần build mới trên cùng
   workspace.
6. **Source hơn documentation** — rank của `FactOrigin` là `Source > Config >
   Documentation`; fact từ README/ARCHITECTURE không bao giờ vượt fact từ source.
7. **Index chỉ cục bộ** — `repo/.wind/` không được commit; adapter thêm đúng một
   dòng `.wind/` vào `.git/info/exclude`.
8. **Không infrastructure trong domain** — không Tree-sitter, SQLite, filesystem
   hay kiểu OS nào đi qua ranh giới `wind-code-intelligence` (được gate kiểm).

## Dependency position

```text
features/coding/wind-code-intelligence
        │ depends on
        ▼
(không crate workspace nào; chỉ thiserror)

adapter:   infrastructure/adapters/wind-adapters/src/intelligence/{workspace,parser,index,persistence}
           ──implements──► wind_code_intelligence::CodeIntelligencePort
           dùng tree-sitter + tree-sitter-rust + rusqlite + sha2 + toml
```

`wind-agent` không nói chuyện trực tiếp với intelligence; các phase sau đi tới
nó qua tool, không tự parse repository. Context là đường vào của planner và
thuộc capability `agent` (`agent/context/wind-context`), không thuộc
`features/coding`.

## Deferred

- Language pack TypeScript/Java (sau P21); schema đã language-agnostic (P20.6
  chứng minh bằng Python).
- Persist *đã resolve* edge cố ý trì hoãn tới khi profiling đòi; resolution rẻ
  trong bộ nhớ và luôn derive từ raw facts đã lưu.
- L1 do LLM viết không phải là một đường đi: parsing vẫn deterministic.
