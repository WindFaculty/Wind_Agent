# Local Decision Model — ARCHITECTURE

## Dependency direction

```text
apps/desktop-app (AppCore, 8 decision_* commands)
        │  wind-runtime
        ▼
runtime/wind-runtime::decision  (composition root: mở storage, ghép repo + service)
        │                         │
        │ wind-adapters           │ wind-decision
        ▼                         ▼
persistence/decision.rs      domain/ + ports/ + runtimes/ + decision.rs
(SQLite, migration 0018)     (leaf: serde + thiserror, không I/O)
```

`wind-decision` là leaf crate: engine (`desktop/15`) và repository SQL đều
implement port của nó mà không kéo theo nhau.

## Authority

| Việc | Nơi có quyền |
|---|---|
| Định nghĩa request/response/telemetry/vòng đời | `wind-decision::ports`, `wind-decision::domain` |
| Chọn runtime + fallback + ghi trace | `wind-decision::decision::LocalDecisionService` |
| SQL + bảng trace | `wind-adapters::persistence::decision` (qua `wind-platform::database`) |
| Migration | `wind-platform` `MIGRATIONS` + `migrations/sqlite/0018_*.sql` |
| Chọn engine nào được đăng ký | `wind-runtime::decision::open_local_decision` (chỉ `UnavailableRuntime`) |
| Persist tên runtime đã chọn | `apps/desktop-app` `desktop-app.json` (`decision_runtime`) |

## Invariants

1. **No fake inference.** Production chỉ đăng ký `UnavailableRuntime`;
   `ScriptedRuntime` là test double, không bao giờ được composition root đăng ký.
2. **Honest states.** `configured=false` khi engine không available;
   `not_configured`/`unloaded` luôn kèm `reason`; telemetry không đo được là
   `null`, không bao giờ `0`.
3. **No silent success.** `decide` khi runtime chưa `ready` (hoặc engine lỗi)
   ghi record `fallback=true` + `fallbackReason` + `result=unknown` và trả
   `DecisionOutcome::Fallback`. Không có nhánh "thành công im lặng".
4. **Durable trước khi trả lời.** Record và log được commit vào SQLite trước
   khi outcome trả về; lỗi store trả `DecisionError::Store`, không bị nuốt.
5. **Một writer.** Trace dùng `wind-platform::database::Storage` (single-writer,
   WAL) trên DB app-local `<app data>/local-decision/state/wind.db`; không đụng
   DB của host.
6. **Frozen wire.** DTO serialize `camelCase` khớp
   `apps/desktop-app/src/shared/types/localDecision.ts`; 8 lệnh giữ đúng arity
   Foundation.
7. **Engine-agnostic.** `wind-decision` không biết llama.cpp hay CUDA; mọi phụ
   thuộc engine nằm sau `LocalModelRuntime`.
