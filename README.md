# WindAgent

Local-first coding agent runtime. Rust là execution authority; UI, provider
và tool đều là adapter phía ngoài.

Repo gồm **38 crate** trong một Cargo workspace, **20 capability owner** và
**8 architecture gate** chạy trong CI.

Ba số trên đo bằng cách: 38 = số `Cargo.toml` dưới workspace trừ manifest
gốc; 20 = số file `CAPABILITY.toml`; 8 = số `[[test]]` khai trong
`tests/architecture/crates/wind-architecture-tests/Cargo.toml` (mỗi `[[test]]`
trỏ đúng một `tests/architecture/*.rs`).

## Quickstart (Windows)

```powershell
git clone <repo>
cd WindAgent
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/bootstrap.ps1

cargo run -p wind-cli -- --version
cargo run -p wind-cli -- doctor
```

`wind` không cần API key, provider, DB server, browser hay Python production
worker để chạy foundation. Cài `wind.exe` ở user scope (không cần
Administrator): [scripts/install.ps1](scripts/install.ps1).

## Vòng lặp phát triển

```powershell
powershell -File scripts/lint.ps1         # cargo fmt --check + clippy -D warnings
powershell -File scripts/build.ps1        # cargo build --workspace --locked
powershell -File scripts/test.ps1         # Rust + dependency + schema + Python
powershell -File scripts/check.ps1        # gate tổng
powershell -File scripts/check-deps.ps1   # dependency direction + forbidden imports
powershell -File scripts/schema.ps1       # schema drift
powershell -File scripts/acceptance.ps1   # acceptance + evidence
```

Chi tiết: [docs/operations/development-setup.md](docs/operations/development-setup.md).

## Bố cục

Bản đồ đầy đủ, ownership và gate: [ARCHITECTURE.md](ARCHITECTURE.md).
 Cây thư mục chi tiết: [cây_thư_mục.md](cây_thư_mục.md).
Ownership máy đọc được: `docs/architecture/capability-catalog.json`.

| Vùng | Nội dung |
|---|---|
| `core/kernel/wind-kernel` | ID, error taxonomy, time, cancellation — không I/O, không business |
| `core/protocol/wind-protocol` | command/event/control envelope, version, schema generation |
| `agent/wind-agent` | turn state, execution loop, completion, termination, verification, delegation |
| `agent/session/wind-session` | session lifecycle, recovery, history, snapshots |
| `agent/context/wind-context` | instruction hierarchy, history, token budget, pack, planner |
| `agent/memory`, `agent/skills`, `agent/evolution` | run evidence, skill package, candidate bundle |
| `runtime/execution/wind-tooling` | tool descriptor, call validation, lifecycle |
| `runtime/security/wind-security` | allow/ask/deny, approval, grant, sandbox preflight |
| `runtime/workspace/wind-workspace` | principal, canonical root, protected path, resource lease |
| `runtime/wind-runtime` | composition root + facade + control plane |
| `services/router/wind-model`, `wind-router` | model protocol/catalog/port; request-lifecycle service (ADR-017) |
| `infrastructure/platform/wind-platform` | SQLite, filesystem, process, IPC, OS, observability |
| `infrastructure/adapters/wind-adapters` | LEGACY god-package: persistence/providers/tools |
| `integrations/sdk,host,mcp` | framework tích hợp: contract, execution gate, MCP |
| `features/*` | vertical capability người dùng thấy: coding, browser, recording, research, film |
| `apps/cli,host,supervisor,desktop,desktop-app` | binary + control plane + Tauri shell |
| `evaluation/wind-evaluation` | evaluator độc lập: task split, grading, regression |
| `tests/architecture` | 8 gate; `tests/system` là system gate; `tests/support/wind-fixtures` là offline double |
| `spikes/` | workspace Cargo riêng, không thuộc workspace chính |

## Tài liệu

- Mục lục: [docs/README.md](docs/README.md)
- Quyết định: [docs/adr/](docs/adr/) (ADR-001 … ADR-021)
- Hợp đồng: [docs/contracts/](docs/contracts/)
- Kiến trúc: [docs/architecture/](docs/architecture/)
- Vận hành: [docs/operations/](docs/operations/)
- Mục trợ giúp AI: [docs/architecture/ai-navigation.md](docs/architecture/ai-navigation.md)
- Phạm vi hỗ trợ của bản hiện tại: [SUPPORT_MATRIX.md](SUPPORT_MATRIX.md)

## Nguyên tắc

- Rust Core là execution authority duy nhất; Python chỉ advisory qua IPC (ADR-001/009).
- Một writer cho mỗi nhóm bảng; quyền sở hữu khai báo trong `CAPABILITY.toml`.
- Không credential trong DTO/event/log; redaction ở đầu vào logging.
- Schema có một nguồn (Rust); CI chặn drift.
- Dependency direction được enforce bằng `cargo run -p wind-cli -- deps check` + gate.
- CI offline: không provider thật, không credential, không paid API.
