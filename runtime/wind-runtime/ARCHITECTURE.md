# wind-runtime — Architecture

Trạng thái: P12/P13 (composition root hoàn tất). Nguồn: `wind_agnet_v2.md` §P12–§P13, `docs/architecture/ai-navigation.md`.

## 1. Vai trò

`wind-runtime` là **composition root duy nhất** của hệ thống:

```text
apps/cli ──► wind-runtime (facades)
                 │
                 ├── composition ──► capabilities/*, kernel, services/*  (capability cores)
                 │                ──► adapters/*  (persistence, providers, tools, secrets)
                 │                ──► platform/*  (database, process, os, messaging,
                 │                                 configuration, observability)
                 └── bootstrap   ──► wind-platform/{configuration,observability}
```

P13 đã xoá `wind-app`, `composition/legacy.rs` và alias `Runtime`; public
surface chỉ còn `WindRuntime { agents, sessions, models, tools, artifacts }`.
CLI chỉ nhìn thấy crate này.

## 2. Authority

| Chủ đề | Owner |
|---|---|
| Thứ tự khởi động (config → storage → recovery → READY) | `bootstrap/` + `composition/runtime_builder.rs` |
| Wired graph (catalog, adapters, gateway, pipeline, approval, sandbox, agent) | `composition/` |
| Command envelope + execute + post-commit publish | `composition/core_modules.rs` |
| Facade operations (typed, không lộ handle) | `facade/` |
| Transition validity | **không thuộc runtime**: `capabilities/agent`, `capabilities/agent`, `capabilities/execution` |
| Atomicity / CAS | adapters + platform database |
| Credential resolution | `composition/providers.rs` implement `CredentialResolver` |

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

`composition/legacy.rs` đã bị xoá; mọi suite G02–G04 và CLI dùng facade:

```text
P12: facade là bề mặt public; legacy chỉ để test cũ chạy nguyên trạng.
P13: xoá wind-app + legacy module + bridge crates; tests migrate sang facade. DONE.
```

Không client nào nhận storage/repository/gateway/provider handle; DB-level
assert trong test dùng `ReadPool` + adapters repo (hoặc rusqlite dev-dep),
không đi qua runtime.

## 5. File-size

Mọi file production của runtime < 700 LOC; `wind-app/src/runtime.rs` (846 LOC,
baseline P01) đã bị xoá và phân rã thành `composition/*` — debt entry tương
ứng được gỡ ở P12. P13 xoá thêm `composition/legacy.rs` nên không còn file
nào vượt ngưỡng review.
