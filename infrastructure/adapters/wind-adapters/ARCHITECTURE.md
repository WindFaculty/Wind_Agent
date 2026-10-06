# wind-adapters — architecture

## Authority

Capability owner: `adapters` → `wind-adapters`, `legacy = true`, split
deadline WA03 (`infrastructure/adapters/CAPABILITY.toml`).

| Decision | Owner |
|---|---|
| Is `RUNNING → COMPLETED` valid for this turn? | `agent` (`TurnStateMachine`); the adapter only CAS-applies |
| Does the transaction commit or roll back? | caller via `Storage::commit` (single writer, `BEGIN IMMEDIATE`) |
| Which SQL statement maps which row? | `src/persistence/**` (this crate, the only place with schema knowledge) |
| When is a terminal event published? | capability/core decides `changed == true`; append happens in the same unit of work |
| What is a unique/foreign-key conflict? | SQLite; mapped to `StorageError::Constraint` |
| How is a backup made consistent? | `src/persistence/backup.rs` (`VACUUM INTO` + artifact hashes + manifest) |
| Who is the remote provider / how is a stream parsed? | `src/providers/` (OpenRouter, SSE, scripted) — the only place that speaks HTTP |

The adapters never invent lifecycle transitions: guarded `UPDATE ... WHERE
state = ?` statements only protect a race the core already declared valid.
Business validity always comes from the capability's state machine.

## Invariants

1. **One SQL owner** — every statement lives in `persistence/**`; capability
   crates and `wind-runtime` never write SQL.
2. **No commit from a repository** — repositories take `&WriteTx` /
   `&ReadConn`; only the owner of the unit of work calls `Storage::commit`.
3. **Atomicity over validity** — adapters guarantee compare-and-set and
   durability; they never decide whether a transition is legal.
4. **Row decoding fails closed** — corrupt ids/states/timestamps become
   `StorageError::Corrupt`, never a defaulted row.
5. **Backup never lies** — a backup is refused unless database hash and every
   referenced artifact hash verify; restore refuses to overwrite an active
   database implicitly.
6. **Port implementations only** — this crate implements capability ports
   (`TurnRepository`, `SessionStore`, `SessionEventLog`, `ApprovalStore`,
   `WorkspaceStore`) over SQLite/HTTP/filesystem/OS. It may import capability
   crates to implement their ports, but it never owns business transitions;
   those stay in the capability state machines.
7. **The executor sees exactly the arguments the policy approved** — argument
   normalization (`Tool::relativize_paths`) runs on the canonical arguments
   *before* the `ToolOperation` is built, so `arguments`, `arguments_hash`,
   the policy resource paths and `execute_authorized` all read one value
   (`src/tools/pipeline/mod.rs`). A rewrite applied only to the policy input
   would let a call be approved on one spelling and fail inside the tool on
   another. The rewrite itself grants no authority: a path outside the
   workspace, or one the resolver refuses for its own reasons, is left
   untouched and keeps failing closed (`src/tools/paths.rs`).

## Dependency position

P3.4 lưu caller provenance vào một cột JSON nullable của raw model attempt,
chung transaction và khóa `(request_id, request_attempt)` với các fact khác.
Migration 0016 chỉ thêm cột; row cũ đọc NULL. JSON sai hoặc schema không hợp lệ
là lỗi đọc, không bị xóa dấu vết thành absent. Profile replay vẫn là legacy.

P5 gắn `ContextMeasurementTap` vào `ContextCorePort::build`; runtime giữ cùng
collector và expose snapshot chỉ đọc. Tap đọc read model đã có, giữ tail/cursor
có giới hạn và đếm eviction. Sample không giữ prompt/evidence/tool payload;
cursor nội bộ chỉ giữ path/hash để đo churn. Token là estimate của context engine,
không phải billing; observation proxy không chứng minh physical read. Pack churn,
useful attribution và refresh milliseconds vẫn UNKNOWN. Chưa có A/B optimization.

```text
core capabilities ──► ports (P04/P12/P13 inversion)
        ▲
        │ implements
infrastructure/adapters/wind-adapters ──► wind-platform ──► wind-kernel
        │
        └──► core capabilities (to implement their ports)
```

P13 final: the port inversion is complete (`SqliteSessionStore`,
`SqliteApprovalStore`, `SqliteWorkspaceStore`, `EventStore` implements
`SessionEventLog`), the physical adapters (providers, tools, filesystem,
secrets, agent, messaging) live here, and the bridge crates
(`wind-storage`, `wind-providers`, `wind-tool-runtime`, `wind-artifacts`,
`wind-secrets`) are gone. Business validity still comes from the capability
state machines; this crate guarantees atomicity and mapping only.
