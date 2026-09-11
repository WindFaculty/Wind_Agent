# WindAgent

Local-first coding agent runtime. Giai đoạn hiện tại: **G01 — Foundation & CI**
(đã nghiệm thu, xem [g01-final-verdict.md](docs/development/phase-01/g01/g01-final-verdict.md)).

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
crates/wind-domain          IDs, error taxonomy, value objects (no I/O)
crates/wind-contracts       envelopes, DTOs, ports, schema generation
crates/wind-config          load -> merge -> validate -> effective
crates/wind-observability   structured logging, correlation, redaction
crates/wind-app             composition root + lifecycle
apps/cli                    `wind` executable (version/doctor/config/schema/deps)
schemas/                    generated contract artifacts (canonical Rust source)
config/                     workspace configuration (no secrets)
scripts/                    bootstrap/build/test/lint/schema/deps
fixtures/                   deterministic offline test fixtures
tests/                      architecture + acceptance fixtures/pointers
```

## Tài liệu

- Kiến trúc & hợp đồng G00: [docs/adr/](docs/adr/), [docs/contracts/](docs/contracts/), [docs/architecture/protocol-v1.md](docs/architecture/protocol-v1.md)
- G01: [bootstrap](docs/development/phase-01/g01/bootstrap.md), [dependency rules](docs/development/phase-01/g01/dependency-rules.md), [config model](docs/development/phase-01/g01/config-model.md), [logging & redaction](docs/development/phase-01/g01/logging-redaction.md), [fixtures](docs/development/phase-01/g01/fixture-strategy.md), [test report](docs/development/phase-01/g01/g01-test-report.md)

## Nguyên tắc

- Rust Core là execution authority; Python chỉ advisory qua IPC (ADR-001/009).
- Không credential trong DTO/event/log; redaction ở đầu vào logging.
- Schema có một nguồn (Rust) và CI chặn drift.
- Dependency direction được enforce bằng checker + architecture tests.
- CI offline: không provider thật, không credential, không paid API.
