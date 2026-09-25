# wind-runtime — Architecture

Trạng thái: P12/P13 (composition root hoàn tất). Nguồn: `runtime/CAPABILITY.toml`, `docs/architecture/ai-navigation.md`.

## 1. Vai trò

`wind-runtime` là **composition root duy nhất** của hệ thống:

```text
apps/cli ──► wind-runtime (facades)
                 │
                 ├── composition ──► core/kernel, core/protocol, agent/*,
                 │                      services/router, runtime/{execution,
                 │                      security,workspace}   (capability cores)
                 │                ──► infrastructure/adapters/wind-adapters
                 │                     (persistence, providers, tools, secrets)
                 │                ──► infrastructure/platform/wind-platform
                 │                     (database, process, os, messaging,
                 │                      configuration, observability, isolation)
                 └── bootstrap   ──► wind-platform/{configuration,observability}
```

P13 đã xoá `wind-app`, `composition/legacy.rs` và alias `Runtime`; public
surface chỉ còn `WindRuntime { agents, sessions, models, tools, artifacts }`.
CLI chỉ nhìn thấy crate này.

## 2. Authority

Capability owner: `runtime` → `wind-runtime` (`runtime/CAPABILITY.toml`).

| Chủ đề | Owner |
|---|---|
| Thứ tự khởi động (config → storage → recovery → READY) | `src/bootstrap/` + `src/composition/runtime_builder.rs` |
| Wired graph (catalog, adapters, gateway, pipeline, approval, sandbox, agent) | `src/composition/` |
| Command envelope + execute + post-commit publish | `src/composition/core_modules.rs` |
| Control plane transport/server/handler | `src/control/` |
| Course (multi-step run) pipeline | `src/course/` |
| Closed-loop evolution (grader, memory, rollback, skills) | `src/evolution/` |
| Schedule engine + ledger + admission | `src/schedule/` |
| Facade operations (typed, không lộ handle) | `src/facade/` |
| Transition validity | **không thuộc runtime**: `agent/wind-agent`, `agent/session/wind-session`, `agent/context/wind-context` |
| Tool transition validity | **không thuộc runtime**: `runtime/execution/wind-tooling` |
| Atomicity / CAS | adapters + platform database |
| Credential resolution | `src/composition/providers.rs` implement `CredentialResolver` |

Runtime **không** tự phát minh business transition; nó chỉ build command và
execute. Nếu một command bị từ chối, disposition/error vẫn do core quyết định.

## 3. Invariant

```text
1. Không client nào nhận storage/repository/gateway/provider handle.
2. Terminal event chỉ publish sau khi transaction commit (bus.publish post-commit).
3. Model execution không chạy trong SQLite transaction.
4. Recovery chỉ classify durable state (không replay tool, không gọi model).
5. Facade chỉ gọi capability ports; mọi edge đảo chiều nằm trong composition.
```

## 4. Final state (P13)

Module `composition/legacy.rs` đã bị xoá; mọi suite G02–G04 và CLI dùng facade:

```text
P12: facade là bề mặt public; legacy chỉ để test cũ chạy nguyên trạng.
P13: xoá wind-app + legacy module + bridge crates; tests migrate sang facade. DONE.
```

Không client nào nhận storage/repository/gateway/provider handle; DB-level
assert trong test dùng `ReadPool` + adapters repo (hoặc rusqlite dev-dep),
không đi qua runtime.

## 5. File-size

Mọi file production của runtime < 700 LOC. File `runtime.rs` (846 LOC, baseline
P01) của crate `wind-app` đã bị xoá cùng chính crate đó và phân rã thành
`src/composition/*` — debt entry tương ứng được gỡ ở P12. P13 xoá thêm module
legacy trong `composition` nên không còn file nào vượt ngưỡng review.
