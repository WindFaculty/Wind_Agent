# WindAgent

Local-first coding agent runtime. Giai đoạn hiện tại: **Core V2 migration — P14
(AI Navigation Acceptance) đã hoàn tất**; xem
[docs/refactor/migration-ledger.md](docs/refactor/migration-ledger.md) và
[docs/architecture/ai-navigation.md](docs/architecture/ai-navigation.md) §4.1. G01 Foundation
vẫn là nền đã nghiệm thu ([g01-final-verdict.md](docs/development/phase-01/g01/g01-final-verdict.md)).

## Quickstart (Windows)

```powershell
git clone <repo>
cd WindAgent
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/bootstrap.ps1

cargo run -p wind-cli -- --version
cargo run -p wind-cli -- doctor
```

Không cần API key, provider, DB server, browser hay Python production worker cho
foundation.

Cài `wind.exe` toàn cục (user-scope, không cần Administrator):
[scripts/install.ps1](scripts/install.ps1) — hướng dẫn và acceptance tại
[docs/operations/installation.md](docs/operations/installation.md).

## Vòng lặp phát triển

```powershell
powershell -File scripts/lint.ps1         # cargo fmt --check + clippy -D warnings
powershell -File scripts/build.ps1        # cargo build --workspace --locked
powershell -File scripts/test.ps1         # Rust + dependency + schema + Python
powershell -File scripts/check.ps1        # gate tổng
powershell -File scripts/acceptance.ps1   # G01-11 clean acceptance + evidence JSON
```

Chi tiết: [docs/operations/development-setup.md](docs/operations/development-setup.md).

## Cấu trúc

```text
kernel/wind-kernel           IDs, error taxonomy, time, cancellation (no I/O)
capabilities/agent/wind-agent            execution loop, completion, termination, verification, ports
capabilities/agent/session/wind-session  session lifecycle, recovery, history, snapshots
services/router/wind-model   model domain, streaming, routing, gateway, provider port
services/router/wind-router  standalone request-lifecycle service (ADR-017)
capabilities/execution/wind-tooling      tool semantics, validation, lifecycle, budget
capabilities/intelligence/wind-code-intelligence  L1/L2 facts, queries, ranking
capabilities/intelligence/context/wind-context    instruction, history, budget, planner, pack
capabilities/security/wind-security      policy, approval, sandbox preflight
capabilities/workspace/wind-workspace    path authority, protected paths
platform/wind-platform       SQLite/database, process, filesystem, OS, messaging, config, logging
adapters/wind-adapters       LEGACY centralized adapters (persistence/providers/tools); split WA03
runtime/wind-runtime         composition root + facades (agents/sessions/models/tools/artifacts)
protocol/wind-protocol       command/event envelopes, version contracts, schema generation
crates/wind-fixtures         deterministic offline test doubles (dev-only)
crates/wind-architecture-tests  architecture guardrails (dev-only)
apps/cli                     `wind` executable (version/doctor/config/schema/deps)
schemas/                     generated contract artifacts (canonical Rust source)
config/                      workspace configuration (no secrets)
scripts/                     bootstrap/build/test/lint/schema/deps + catalog generator
fixtures/                    deterministic offline test fixtures
tests/                       architecture + acceptance fixtures/pointers
```

Bản đồ đầy đủ và catalog owner: [ARCHITECTURE.md](ARCHITECTURE.md),
`docs/architecture/capability-catalog.json`.

## Tài liệu

- Kiến trúc & hợp đồng G00: [docs/adr/](docs/adr/), [docs/contracts/](docs/contracts/), [docs/architecture/protocol-v1.md](docs/architecture/protocol-v1.md)
- G01: [bootstrap](docs/development/phase-01/g01/bootstrap.md), [dependency rules](docs/development/phase-01/g01/dependency-rules.md), [config model](docs/development/phase-01/g01/config-model.md), [logging & redaction](docs/development/phase-01/g01/logging-redaction.md), [fixtures](docs/development/phase-01/g01/fixture-strategy.md), [test report](docs/development/phase-01/g01/g01-test-report.md)

## Nguyên tắc

- Rust Core là execution authority; Python chỉ advisory qua IPC (ADR-001/009).
- Không credential trong DTO/event/log; redaction ở đầu vào logging.
- Schema có một nguồn (Rust) và CI chặn drift.
- Dependency direction được enforce bằng checker + architecture tests.
- CI offline: không provider thật, không credential, không paid API.
