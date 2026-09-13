# Tests

G01 đặt test theo owner crate (registered cargo targets), không để file rời rạc
không có runner:

| Suite | Vị trí (target) | Nội dung |
|---|---|---|
| Domain unit + integration | `crates/wind-domain/src/**` + `tests/` | IDs, error taxonomy, value objects, infrastructure scan |
| Contracts | `crates/wind-contracts/tests/contracts.rs` | Roundtrip envelope, golden fixture, invalid payload, version |
| Schema drift | `crates/wind-contracts/tests/schema_drift.rs` | Deterministic generation, committed drift |
| Fixtures | `crates/wind-contracts/tests/fixtures.rs` (feature `fixtures`) | FIX-001..005 |
| Config | `crates/wind-config/tests/config_contract.rs` | CONFIG-001..007 |
| Logging/redaction | `crates/wind-observability/tests/log_contract.rs` | LOG-001..005 |
| App lifecycle | `crates/wind-app/tests/app_lifecycle.rs` | APP-001..005, doctor |
| Architecture | `crates/*/tests/dependency_rules.rs`, `crates/wind-domain/tests/infrastructure_independence.rs` | DEP-001/003/004 |
| CLI | `apps/cli/tests/cli_contract.rs`, `apps/cli/tests/dependency_rules.rs` | CLI-001..006 |
| Python contracts | `schemas/tests/` | G00-03 T01–T06 |
| Python protocol | `python/tests/` | Protocol fixture worker |

Chạy toàn bộ: `powershell -File scripts/test.ps1` hoặc
`cargo test --workspace --locked --all-features` + `uv run --locked pytest`.

Fixture dùng chung: `tests/architecture/metadata.{valid,violation}.json`,
`tests/acceptance/` là entrypoint acceptance (script + report).

G04 acceptance:

| Suite | Vị trí (target) | Nội dung |
|---|---|---|
| Path authority + TOCTOU | `core/workspace/wind-workspace/tests/path_authority.rs`, `platform/wind-platform/tests/handle_relative.rs` | traversal/junction/reparse, handle-relative race |
| Tool pipeline | `crates/wind-tool-runtime/tests/tool_pipeline.rs` | deny/ask/approval, read tools, E2E-08 stale patch |
| Windows sandbox | `crates/wind-tool-runtime/tests/windows_sandbox.rs` | AppContainer filesystem/network confinement |
| Verification | `crates/wind-agent-runtime/tests/verification.rs` | deterministic criteria, repair budget |
| E2E-01..E2E-07 | `crates/wind-app/tests/g04_e2e.rs` | scripted provider + real SQLite/process |
| G04 CLI | `apps/cli/tests/g04_cli.rs` | task/verify/approvals/recovery ledger |

Evidence: chạy `pwsh -File scripts/g04-evidence.ps1`; kết quả ghi vào
`artifacts/evidence/g04/` (index: `artifacts/evidence/g04/README.md`).

Benchmark sau G04: chạy `powershell -File tests/acceptance/benchmark_spec_test.ps1`
để kiểm tra đặc tả OpenRouter còn đủ 30 coding tasks, 18 operational cases,
JSON mẫu và liên kết tài liệu. Script chỉ kiểm tra đặc tả, không gọi model hoặc
API có tính phí; chiến dịch thực nghiệm được quy định tại
`docs/development/phase-01/post-g04-benchmark-openrouter.md`.
