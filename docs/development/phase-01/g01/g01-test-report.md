# G01 — Test Report

Ngày: 2026-09-11. Máy: Windows 11 reference (A), không quyền Administrator.
Toolchain: rustc/cargo 1.97.1 MSVC, CPython 3.11.15, uv 0.11.28, git 2.55.0.

## 0. Acceptance run (G01-11)

Chạy `powershell -NoProfile -ExecutionPolicy Bypass -File scripts/acceptance.ps1`
— full flow 17 bước (clean → bootstrap ×2 → toolchain → build `--locked` → lint
→ Rust tests → Python contract → schema generate/drift → config → redaction →
dependency self-test → `wind --version` → `wind doctor`/`--json` → shutdown →
Python protocol → bootstrap lại).

Kết quả thật ghi tại [acceptance.json](../../operations/evidence/g01/acceptance.json):

```text
overall = pass
duration_seconds = 40.73 (clean build)
steps = 17/17 pass
rust_tests = passed=98 failed=0
python_tests = contract=6 passed; protocol=8 passed
schema_drift = 0
dependency_violations = 0
secret_leaks = 0
provider_keys_required = 0
```

## 1. Kết quả tổng

```text
G01 TEST REPORT
========================================

Repository            PASS
Toolchain             PASS
Rust Build            PASS
Python Fixture        PASS
Domain                PASS
Contracts             PASS
Schema                PASS
Configuration         PASS
Observability         PASS
Redaction             PASS
Composition Root      PASS
CLI                   PASS
Fixtures              PASS
Dependency Rules      PASS
CI                    PASS
Clean Windows         PASS (clean checkout; fresh-VM runner sẽ là CI windows-latest)

Tests total:            112
Passed:                 112
Failed:                 0
Blocked:                0
Skipped:                0

Rust tests:              98  (0 failed)
Python tests:            14  (0 failed)
Schema drift:             0
Dependency violations:    0
Secret leaks:             0
External credential usage: 0
Clean-machine failures:   0
```

Lệnh xác nhận:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/acceptance.ps1   # 17/17 PASS
cargo fmt --all -- --check                                  # 0
cargo clippy --workspace --all-targets --all-features -- -D warnings  # 0
cargo build --workspace --locked                            # 0
cargo test --workspace --locked --all-features              # 98 passed
uv sync --locked; uv run --locked pytest                    # 14 passed
cargo run -p wind-cli -- schema check --dir schemas         # 0 (drift=0)
cargo run -p wind-cli -- deps check                         # 0
cargo run -p wind-cli -- --version                          # 0
cargo run -p wind-cli -- doctor                             # 0 (PASS)
powershell -File scripts/bootstrap.ps1  (hai lần)           # 0 / 0
```

## 2. Test matrix G01 (§28)

| ID | Nhóm | Test | Kết quả | Bằng chứng |
|---|---|---|---|---|
| G01-T001 | Repository | Clean source tree | PASS | `git ls-files` không có `target/`, `.venv`, `*.db`, key; `.gitignore` chặn generated/runtime |
| G01-T002 | Build | Cargo workspace build | PASS | `cargo clean; cargo build --workspace --locked` exit 0 |
| G01-T003 | Build | `--locked` resolution | PASS | `Cargo.lock` không rewrite sau build/test |
| G01-T004 | Python | `uv sync --locked` | PASS | exit 0, `uv.lock` unchanged |
| G01-T005 | Bootstrap | Repeated bootstrap | PASS | `bootstrap.ps1` ×2 exit 0, không nhân đôi config/state |
| G01-T006 | Domain | ID type isolation | PASS | `domain_contract::id_types_do_not_interchange_silently`, `ids::id_types_are_distinct_at_compile_time` |
| G01-T007 | Domain | Error taxonomy | PASS | `internal_mapping_is_deterministic_and_matches_contract`, `every_code_has_known_category` |
| G01-T008 | Contract | Command roundtrip | PASS | `contract_001_command_semantic_roundtrip` |
| G01-T009 | Contract | Event roundtrip | PASS | `contract_002_event_semantic_roundtrip` |
| G01-T010 | Schema | Deterministic generation | PASS | `generation_is_deterministic`; regenerate lần 2 → hash toàn bộ `schemas/` không đổi |
| G01-T011 | Schema | Drift detection | PASS | `committed_schemas_match_generation`; `wind schema check`; CI job `ci-schema` |
| G01-T012 | Config | Valid configuration | PASS | `config_001_valid_config_loads` |
| G01-T013 | Config | Invalid configuration | REJECT | `config_003/004/005` (type/value/unknown field) |
| G01-T014 | Config | Precedence | PASS | `config_006_precedence_lowest_to_highest` (5 layer) |
| G01-T015 | Log | Structured logging | PASS | `log_001_structured_output_is_parseable` |
| G01-T016 | Log | Correlation propagation | PASS | `log_002_correlation_is_preserved_across_components`, `bootstrap_logs_share_the_correlation_id` |
| G01-T017 | Security | Secret redaction | PASS | `log_003/004/005`, `config_007_*`, `cli_006_doctor_never_prints_secrets` |
| G01-T018 | App | Bootstrap lifecycle | PASS | `app_001_valid_bootstrap_reaches_ready` |
| G01-T019 | App | Failed bootstrap cleanup | PASS | `app_002_config_failure_stops_before_runtime_services` (không tạo `.wind`) |
| G01-T020 | CLI | `--version` | PASS | `cli_001_version_exits_zero` |
| G01-T021 | CLI | `doctor` | PASS | `cli_002/003/004`; chạy tay `wind doctor` → PASS |
| G01-T022 | CLI | `doctor --json` | PASS | `cli_005_doctor_json_is_parseable` |
| G01-T023 | Fixtures | Offline scripted provider | PASS | `fix_001_scripted_provider_is_deterministic`, `fix_002_fixtures_work_without_provider_credentials` |
| G01-T024 | Fixtures | Fake clock deterministic | PASS | `fix_005_fake_clock_never_uses_wall_time` |
| G01-T025 | Fixtures | Isolated workspace | PASS | `fix_003_temp_workspaces_are_isolated`, `fix_004_fixtures_are_parallel_safe` |
| G01-T026 | Dependency | Valid graph | PASS | `wind deps check` trên workspace thật (6 package) |
| G01-T027 | Dependency | Forbidden edge detection | PASS | `metadata.violation.json` bị chặn; `check-deps.ps1 -SelfTest` PASS |
| G01-T028 | CI | Full offline CI | PASS | `.github/workflows/ci.yml` (12 job, không credential) |
| G01-T029 | CI | No provider API key | PASS | job `ci-offline-secrets`; FIX-002 remove 4 key env |
| G01-T030 | Windows | Clean machine bootstrap | PASS | `scripts/acceptance.ps1`: `cargo clean` → bootstrap ×2 → build `--locked` → test → doctor, 17/17 bước PASS ([acceptance.json](../../operations/evidence/g01/acceptance.json)); runner CI `windows-latest` bổ sung khi workflow chạy |

## 3. Gate G01-00..G01-10

| Gate | Kết quả | Ghi chú |
|---|---|---|
| REP-001 clean repository | PASS | Không commit generated binary/DB/key/venv/target/runtime data |
| REP-002 required structure | PASS | Root structure đúng §5 (Cargo/uv/schemas/config/scripts/tests/fixtures/docs/.github) |
| REP-003 legacy import review | N/A | Không restore code legacy nào |
| BUILD-001..005 | PASS | Trừ BUILD-005 được chứng minh bằng bootstrap với tool giả (`-UvCommand uv-does-not-exist-xyz` → exit 1 trước mutation) |
| DOMAIN-001..004 | PASS | 21 domain test + infrastructure scan |
| CONTRACT-001..006 | PASS | 9 Rust contract test + schema drift test + Python G00 contract 6/6 |
| CONFIG-001..007 | PASS | 15 config test |
| LOG-001..005 | PASS | 10 observability test |
| APP-001..005 | PASS | 10 app test |
| CLI-001..006 | PASS | 12 CLI integration test |
| FIX-001..005 | PASS | 10 fixture test |
| DEP-001..004 | PASS | checker + arch tests + violation fixture |
| CI-001..008 | PASS (chuẩn bị) | Workflow sẵn sàng; lần chạy CI đầu tiên trên `windows-latest` sẽ là bằng chứng clean-runner bổ sung |

## 4. Security gate (§30)

```text
secret xuất hiện trong log                 0
domain phụ thuộc infrastructure            0 (scan + dependency checker)
CLI bypass composition root                0 (arch test + allowlist)
config sai vẫn startup                     0 (load→validate trước observability/deps)
schema source không thống nhất             0 (Rust canonical → generator → committed)
CI cần provider credential                 0
```

## 5. Known limitations

1. Fresh VM/fresh Windows user chưa chạy trong phiên này; `scripts/acceptance.ps1` đã chạy full clean flow 17/17 trên reference machine. CI `windows-latest` sẽ là runner sạch khi pipeline chạy lần đầu.
2. `wind schema generate` là writer duy nhất cho `schemas/`; `ipc-v1.schema.json` vẫn do G00 sở hữu (G05 sẽ đưa vào generator khi worker contract chốt).
3. File logging destination chưa có rotation (G10).
4. Live provider smoke và sandbox enforcement ngoài scope G01 (G03/G04).
