# memory — authority and invariants

## Authority

Capability owner: `memory` → `wind-memory` (`agent/memory/CAPABILITY.toml`).

- Owns **no database table**. `owned_tables` is `[]` and
  `migrations/sqlite/` (0001–0010) contains no memory schema. A lesson lives in
  an in-memory `BTreeMap` (`src/lessons/mod.rs:308`) that no adapter persists, so
  it does not survive a restart. Persistence is a future composition-root
  concern, not a current one.
- Owns three state machines, named after the types in source:
  `LessonStatus` (`src/lessons/mod.rs:17`), `BundleStatus`
  (`src/collection/mod.rs:52`) and `Classification`
  (`src/collection/privacy.rs:36`).

## Trạng thái wiring — capability này CHƯA chạy trên turn path

Cập nhật 2026-09-28, bằng grep chạy thật:

| Kiểm tra | Lệnh | Kết quả |
|---|---|---|
| Agent loop biết memory? | `grep -rn "wind_memory" agent/wind-agent/src agent/context/wind-context/src` | 0 hit |
| Ai import `wind_memory::`? | `grep -rn "wind_memory" --include=*.rs .` (bỏ `target/`) | 4 file: `runtime/wind-runtime/src/evolution/{memory.rs:18,skills.rs:19,loop.rs:191}` + `tests/system/memory_skills/gates.rs:20-25` + `tests/system/wp12_evolution_memory.rs:28` |
| Module đó có phải production call site? | đọc `runtime/wind-runtime/src/evolution/mod.rs:3-14` | tự khai "Not wired to the turn path"; import production duy nhất ra khỏi module là `SecretRedactor` tại `facade/executions.rs:17` |
| `retrieve()` có ai gọi? | `grep -rn "retrieve(" --include=*.rs .` (bỏ `target/`) | 0 call site production. Chỉ unit test (`src/retrieval/mod.rs` ×10, `src/invalidation/mod.rs:302` trong `#[cfg(test)]` tại dòng 252) và `tests/system/memory_skills/gates.rs` ×6 |
| Bảng DB? | `grep -rn "memory_entries\|evidence_links" migrations/` | 0 hit (`migrations/sqlite/` có 0001–0010) |

Lưu ý về hai cách grep dễ sai:

- `grep "retrieval::retrieve"` ra 0 hit **không** phải bằng chứng "không ai
  gọi" — nó chỉ không match tên viết đầy đủ. `retrieve` được gọi thật trong
  `tests/system/memory_skills/gates.rs`. Bằng chứng thật cho "không có
  production call site" là danh sách 4 file ở trên cộng với việc hai file
  `evolution/*.rs` nằm trong module tự khai không nối vào turn path.
- `memory.rs` và `skills.rs` **là** production source được biên dịch vào
  `wind-runtime`. "Chưa có production call site" nghĩa là *chưa có caller trên
  turn path*, không phải *không file production nào nhắc tới crate này*.

Hệ quả: 2.8k LOC của crate này hiện chỉ được chạy bởi unit test trong chính nó
và hai file test hệ thống (`tests/system/memory_skills/gates.rs` và
`tests/system/wp12_evolution_memory.rs`). Đọc các invariant dưới đây như
**contract** của capability, không phải hành vi đã xảy ra.

## Invariants

1. Collection is idempotent per `(run_id, attempt_id, bundle_version)`; a
   re-delivery of the same attempt adds no record and no cost. `attempt_id` is
   part of the key on purpose (`src/collection/mod.rs:296-304`): without it a
   genuine retry would be reported as a duplicate and its evidence discarded.
   Hệ quả phải nói thẳng: `EvidenceCollector` **không có cap, không prune,
   không `remove`** (`impl` block chỉ có `new`, `len`, `is_empty`, `bundle`,
   `bundles`, `collect`), nên map lớn theo *số lần retry* chứ không chỉ theo số
   run. Một caller giữ collector lâu dài phải tự drop/replace nó.
   `CollectionOutcome::cost_recorded` chỉ là cờ của *lần gọi đó*, crate này
   không giữ tổng chi phí nào.
2. Missing evidence is recorded as `unknown`. A crash without evidence still
   produces a bundle, and failure runs are not dropped from the learning set.
3. Private chain-of-thought is never collected. `RunSignals::private_reasoning`
   (`src/collection/mod.rs:270`) is read only to record
   `model.private_chain_of_thought` in `excluded_private_fields`; the bundle
   itself has no field carrying the content.
4. A redacted/classified source gates the learner; a `SENSITIVE` bundle is not
   shareable and cannot seed a shared skill.
5. Redaction (`src/collection/privacy.rs`) chỉ bảo vệ ba trường *do AI/provider
   soạn*: `feedback.text`, `verdict.detail`, `receipts[].diagnostics`
   (`redact_free_text`, `src/collection/mod.rs:446-462`). Ranh giới là **ai viết**,
   không phải "có phải chuỗi": `spec.criteria` và `spec.constraints` được lưu
   nguyên văn vì đó là acceptance criteria của operator; bôi đen chúng sẽ làm hỏng
   bằng chứng mà bundle được thu thập để đối chiếu. Bù lại, `redact` **không phải
   máy dò secret tổng quát** — nó chỉ biết 8 marker (`SECRET_MARKERS`) và 16 prefix
   trong đó có PEM opener (`SECRET_PREFIXES`); một secret ở định dạng lạ sẽ đi lọt.
6. A lesson is an observation until validated by multiple independent runs; one
   success run is only a hypothesis, and correlation is never causation.
7. Retrieval is scoped on user/project/app/version/channel, checks expiry and
   source freshness, and returns reference data only — never a system
   instruction. Chưa có caller nào trên turn path gọi nó.
8. A newer source revision deprecates dependent lessons and invalidates their
   cached context refs; a contradiction revokes them. A pinned task is marked
   for revalidation, not silently rewritten.

## Boundaries

- `wind-memory` depends only on `wind-kernel`; no SQLite, HTTP, filesystem or
  model loop.
- Skills never write memory data; memory never writes skill data.
