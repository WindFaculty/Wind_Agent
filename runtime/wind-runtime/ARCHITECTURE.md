# wind-runtime — Architecture

Trạng thái: P12 (composition root). Nguồn: `wind_agnet_v2.md` §P12, `docs/architecture/ai-navigation.md`.

## 1. Vai trò

`wind-runtime` là **composition root duy nhất** của hệ thống:

```text
apps/cli ──► wind-runtime (facades)
                 │
                 ├── composition ──► core/*      (capability cores)
                 │                ──► adapters/*  (persistence, providers, tools)
                 │                ──► platform/*  (database, process, os, messaging)
                 └── bootstrap   ──► wind-config, wind-observability, wind-secrets
```

`wind-app` (P12–P13) chỉ còn là compatibility bridge re-export bề mặt của
`wind-runtime`; CLI không còn nhìn thấy crate nào khác.

## 2. Authority

| Chủ đề | Owner |
|---|---|
| Thứ tự khởi động (config → storage → recovery → READY) | `bootstrap/` + `composition/runtime_builder.rs` |
| Wired graph (catalog, adapters, gateway, pipeline, approval, sandbox, agent) | `composition/` |
| Command envelope + execute + post-commit publish | `composition/core_modules.rs` |
| Facade operations (typed, không lộ handle) | `facade/` |
| Transition validity | **không thuộc runtime**: `core/session`, `core/agent`, `core/tooling` |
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
5. Facade chỉ gọi core/ports; mọi edge đảo chiều nằm trong composition.
```

## 4. Transitional

`composition/legacy.rs` giữ API pre-P12 (cho các suite G02–G04 đang chạy qua
`wind-app`) cho tới P13:

```text
P12: facade là bề mặt public; legacy chỉ để test cũ chạy nguyên trạng.
P13: xoá wind-app + legacy module + bridge crates, migrate tests sang facade.
```

Không thêm method mới vào `legacy.rs`.

## 5. File-size

Mọi file production của runtime < 700 LOC (max `diagnostics/doctor.rs` 489).
`wind-app/src/runtime.rs` (846 LOC, baseline P01) đã bị xoá và phân rã thành
`composition/*` — debt entry tương ứng đã được gỡ ở P12.
