# Dependency Model

Source of truth: the `POLICIES` table in `apps/cli/src/deps.rs` (37 entries, one
per workspace member) plus the gates in `tests/architecture/`. This document
describes that graph; it does not define it.

## 1. Direction

```text
apps  (wind-cli, wind-host, wind-supervisor, wind-desktop, wind-desktop-app)
  |
  v
runtime (wind-runtime = composition root; wind-router = standalone service)
  |
  +--> adapters (wind-adapters implements the capability ports)
  |        |
  |        v
  +--> capabilities: agent, model, tooling, session, context, security,
  |    workspace, memory, skills, evolution, evaluation, code-intelligence,
  |    integration-*, capture
  |        |
  |        v
  +--> protocol (wind-protocol)
           |
           v
        kernel (wind-kernel)          <- no internal dependency, no external crate
```

Two exceptions to the "never look upward" rule, both explicit in the policy
table:

- `wind-platform` owns OS / SQLite / logging / configuration mechanics and is
  imported *by* capabilities (never imports a capability).
- `wind-fixtures` is a dev-only test-double crate; `wind-architecture-tests` is
  dev-only and depends on `wind-cli` to reuse its checker.

Ngoài ra, **4 trong 37 workspace member không nằm trong `crates` của bất kỳ
`CAPABILITY.toml` nào**: `wind-fixtures`, `wind-architecture-tests`, `wind-cli`,
`wind-desktop-app`. Hai crate đầu là dev-only như trên. Hai crate sau là app
shell — `wind-cli` (binary `wind`, cổng vào của host) và `wind-desktop-app`
(shell Tauri, ADR-020); chúng là *entry point* nên không thuộc capability nào.
`generate-capability-catalog.py` **không** kiểm tra phủ member, và cũng không
có gate nào bắt việc thêm một member mà không khai capability — đây là khoảng
trống của gate, không phải lỗi hiện tại.

`wind-adapters` is the single legacy god-package that still implements provider
HTTP, persistence repositories, the tool pipeline and the artifact store
(split deadline WA03).

## 2. Per-crate policy (37 entries

`allowed internal` and `allowed external` are copied from
`apps/cli/src/deps.rs`. An internal edge not in column 2 is a
`ForbiddenEdge`; an external crate from `FORBIDDEN_EXTERNAL`
(`rusqlite`, `sqlx`, `reqwest`, `tokio`, `hyper`, `axum`, `tauri`, `ureq`) not in
column 3 is a `ForbiddenExternal`; a crate with no row is `MissingPolicy`.
Cycles and missing policies can never be allowlisted.

| Crate | allowed internal | allowed external |
|---|---|---|
| `wind-kernel` | *(none)* | *(none)* |
| `wind-protocol` | `wind-kernel` | *(none)* |
| `wind-agent` | `wind-kernel`, `wind-model`, `wind-tooling` | *(none)* |
| `wind-model` | `wind-kernel` | *(none)* |
| `wind-tooling` | `wind-kernel` | *(none)* |
| `wind-context` | `wind-kernel`, `wind-model` | *(none)* |
| `wind-code-intelligence` | `wind-kernel` | *(none)* |
| `wind-memory` | `wind-kernel` | *(none)* |
| `wind-skills` | `wind-kernel`, `wind-security` | *(none)* |
| `wind-evolution` | `wind-kernel` | *(none)* |
| `wind-evaluation` | `wind-kernel` | *(none)* |
| `wind-session` | `wind-agent`, `wind-fixtures`, `wind-kernel`, `wind-platform`, `wind-protocol` | *(none)* |
| `wind-security` | `wind-fixtures`, `wind-kernel`, `wind-platform`, `wind-protocol`, `wind-tooling` | *(none)* |
| `wind-workspace` | `wind-fixtures`, `wind-kernel`, `wind-platform` | *(none)* |
| `wind-platform` | `wind-kernel` | `windows-sys`, `rusqlite`, `tracing-subscriber`, `toml` |
| `wind-adapters` | `wind-agent`, `wind-code-intelligence`, `wind-context`, `wind-fixtures`, `wind-kernel`, `wind-model`, `wind-platform`, `wind-protocol`, `wind-security`, `wind-session`, `wind-tooling`, `wind-workspace`, `wind-integration-meshy`, `wind-integration-host`, `wind-integration-sdk` | `rusqlite`, `reqwest`, `tokio` |
| `wind-runtime` | `wind-adapters`, `wind-agent`, `wind-code-intelligence`, `wind-context`, `wind-evaluation`, `wind-evolution`, `wind-fixtures`, `wind-kernel`, `wind-memory`, `wind-model`, `wind-platform`, `wind-protocol`, `wind-router`, `wind-security`, `wind-session`, `wind-skills`, `wind-supervisor`, `wind-tooling`, `wind-workspace`, `wind-integration-sdk`, `wind-integration-host`, `wind-integration-browser`, `wind-integration-desktop`, `wind-integration-vscode`, `wind-integration-mcp`, `wind-capture`, `wind-integration-unity`, `wind-integration-unreal`, `wind-integration-research`, `wind-integration-meshy`, `wind-integration-blender` | `rusqlite` |
| `wind-router` | `wind-adapters`, `wind-agent`, `wind-fixtures`, `wind-kernel`, `wind-model`, `wind-security` | `axum`, `reqwest`, `tokio`, `rusqlite` |
| `wind-fixtures` | `wind-kernel`, `wind-model`, `wind-tooling` | *(none)* |
| `wind-cli` | `wind-runtime` | `clap` |
| `wind-host` | `wind-agent`, `wind-fixtures`, `wind-integration-host`, `wind-integration-sdk`, `wind-kernel`, `wind-platform`, `wind-protocol`, `wind-runtime`, `wind-security` | *(none)* |
| `wind-supervisor` | `wind-evolution`, `wind-kernel` | *(none)* |
| `wind-desktop` | `wind-runtime` | *(none)* |
| `wind-desktop-app` | `wind-desktop`, `wind-platform`, `wind-runtime` | `tauri` |
| `wind-architecture-tests` | `wind-cli` | *(none)* |
| `wind-integration-sdk` | `wind-kernel` | *(none)* |
| `wind-integration-host` | `wind-integration-sdk`, `wind-kernel`, `wind-platform`, `wind-security`, `wind-workspace` | *(none)* |
| `wind-integration-browser` | `wind-integration-sdk`, `wind-kernel` | *(none)* |
| `wind-integration-desktop` | `wind-integration-sdk`, `wind-kernel` | *(none)* |
| `wind-integration-vscode` | `wind-integration-sdk`, `wind-kernel` | *(none)* |
| `wind-integration-mcp` | `wind-integration-sdk`, `wind-kernel` | *(none)* |
| `wind-capture` | `wind-integration-sdk`, `wind-kernel`, `wind-security` | *(none)* |
| `wind-integration-unity` | `wind-integration-blender`, `wind-integration-meshy`, `wind-integration-sdk`, `wind-kernel`, `wind-security` | *(none)* |
| `wind-integration-unreal` | `wind-integration-blender`, `wind-integration-meshy`, `wind-integration-sdk`, `wind-kernel`, `wind-security` | *(none)* |
| `wind-integration-research` | `wind-integration-sdk`, `wind-kernel`, `wind-security` | *(none)* |
| `wind-integration-meshy` | `wind-integration-sdk`, `wind-kernel`, `wind-security` | *(none)* |
| `wind-integration-blender` | `wind-integration-sdk` | *(none)* |

Notes that the table makes explicit:

- `wind-host` and `wind-fixtures` appear as `allowed internal` of other crates
  only because `cargo metadata` lists dev-dependencies next to normal ones
  (`tests/architecture/dependency_direction.rs` asserts one policy per workspace
  member, so the count must stay 1:1 with the workspace members).
- `wind-integration-unity` and `wind-integration-unreal` depend on
  `wind-integration-blender` and `wind-integration-meshy` because WP13/WP11
  ingest their manifests; the dependency is acyclic.
- `wind-integration-blender` uses `std::process` only — no HTTP, no tokio, no
  SQLite.

## 3. Forbidden imports (source scan)

`tests/architecture/forbidden_imports.rs` scans production `*/src/**/*.rs` and
freezes each infrastructure crate to an owner set:

| Pattern | Owners |
|---|---|
| `rusqlite::` | `wind-platform`, `wind-adapters`, `wind-router` |
| `reqwest::` | `wind-adapters`, `wind-router` |
| `tokio::` | `wind-adapters`, `wind-router` |
| `axum::` | `wind-router` |
| `windows_sys::` | `wind-platform` |
| `tauri::` | `wind-desktop-app` |
| `clap::` | `wind-cli` |
| `sqlx::`, `hyper::`, `ureq::` | *(nobody)* |

## 4. Other gates over the same graph

- `tests/architecture/cyclic_dependencies.rs` — no cycle among `wind-*` crates; a
  synthetic cycle fixture must be detected.
- `tests/architecture/module_boundaries.rs` — no module named `service`,
  `manager`, `helper(s)`, `util(s)`, `common`, `misc`, `types`; `domain/` and
  `ports/` never import an outer layer.
- `tests/architecture/file_size.rs` — `<=400` healthy / `401–700` review /
  `701–1000` warning / `>1000` fail. Một file `>1000` chỉ pass nếu có trong
  `architecture-debt.toml` với trần `baseline_loc` chỉ được giảm; entry không
  còn khớp thì fail.
- `tests/architecture/public_surface.rs` — no glob re-export across crates, no
  infrastructure type leaking into a public signature.
- `tests/architecture/ai_navigation.rs` — the documentation side of the same
  contract: every capability exposes a routing table whose targets resolve.

Existing violations would be frozen in `architecture-debt.toml`; stale entries
fail. **File này không rỗng**: bốn mục dependency / forbidden import / module
boundary / public surface đã rỗng từ P13, nhưng mục file-size được bổ sung lại
ngày 2026-09-27 với 5 `[[file_size_debt]]`. Hai vai khác nhau, đừng gộp:
`production.rs` (đo thật **1143** LOC, trần `baseline_loc = 1250`) là entry duy
nhất mà gate **bắt buộc** — bỏ đi là `file_size.rs` fail. Bốn file kia
(802–994 LOC đo thật) nằm trong dải 701–1000 mà gate chỉ *warn*; entry của chúng
chỉ ghi trần để lần tăng sau này fail thay vì lặng lẽ pass. Mỗi entry là trần
`baseline_loc` chỉ được giảm, kèm `remove_by_phase`.

Con số 5 đếm từ header `[[file_size_debt]]` trong `architecture-debt.toml`; số
LOC đếm bằng `wc -l`, cùng cách `file_size.rs` đếm (`str::lines()`).

`remove_by_phase` **không** phải deadline có machine-check. Schema chỉ validate
nó là `Option<String>` không rỗng và có dạng `P00`–`P15`
(`apps/cli/src/deps/debt.rs:40`, `debt.rs:183-193`); không test nào so nó với
trạng thái hiện tại, nên phase trôi qua không làm gì fail. Hạn thật là text
`reason`.

## 5. Rules that no gate can relax

- `wind-kernel` is a leaf: no internal dependency, no external crate, no
  filesystem, SQLite, HTTP, provider SDK, Python, desktop or browser.
- `wind-adapters` is the only crate that implements capability ports over
  concrete infrastructure.
- `wind-platform` never imports a capability.
- Python reaches Rust only through generated protocol schemas; it never
  imports Rust internal architecture semantics.
- The CLI enters through `wind-runtime` facades only and never touches a
  repository.

## 6. Enforce

```powershell
cargo test -p wind-architecture-tests --no-fail-fast
cargo run -p wind-cli -- deps check --debt architecture-debt.toml
powershell -File scripts/check-deps.ps1 -SelfTest
```
