# WA00.P2 — Baseline build/test và môi trường

Trạng thái: **P2 hoàn tất (baseline PASS có ghi nhận flake)**. Revision: `8bf74d5a8f27dc57aa2b7ba1057a008e1f420bd9` (main, dirty docs-only).
Run evidence: `artifacts/evidence/target-v1/WA00/20260917T152517Z-8bf74d5/` (environment.json, logs/, fixtures/, manifest.json).

## 1. Môi trường (T1)

| Hạng mục | Giá trị |
|---|---|
| OS | Windows 11 Home Single Language 10.0.26200 (build 26200, 64-bit) |
| CPU | Intel Core i7-14650HX, 16 core / 24 logical, 2200 MHz |
| GPU | Intel UHD Graphics (32.0.101.7076) + NVIDIA RTX 5060 Laptop (32.0.16.1074) — **không tham gia suite nào** |
| RAM | 31.6 GB |
| Disk D: | trống ~139 GiB / dùng ~447 GiB |
| Toolchain | rustup `1.97.1-x86_64-pc-windows-msvc` (theo rust-toolchain.toml), rustc 1.97.1, cargo 1.97.1, git 2.55.0.windows.2, uv 0.11.28, Python 3.12.10, node v22.23.1 |
| Shell gate | Windows PowerShell 5.1 (check.ps1 spawn `powershell -NoProfile`) |
| Config hash | SHA-256 7 file `config/*.toml` ghi trong `environment.json` (không chứa secret; policy chặn credential trong config) |
| Credential live | không set `OPENROUTER_API_KEY` → 2 live suite NOT_RUN |

Phân loại suite (đầu ra T1, chi tiết `environment.json`):

| Loại | Suite |
|---|---|
| Offline | `cargo test --workspace --locked --all-features` (trừ 2 ignored), `check-deps.ps1 -SelfTest`, `schema.ps1`, `uv run pytest`, `lint.ps1`, `build.ps1` |
| Windows-native | `windows_sandbox`, `handle_relative`, `sandbox_preflight`, `p33_windows_acceptance`, `tests/acceptance/p23_install_test.ps1` (chạy riêng) |
| Live-provider | `g03_live_smoke`, `router_live_smoke` — `#[ignore]`, cần `OPENROUTER_API_KEY` + network + quota → **NOT_RUN** |
| Engine/hardware | không có suite trong repo (WA07 sẽ thêm) |

## 2. Kết quả gate (T2)

Lệnh theo README/target-v1: `powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check.ps1`.

| Lần | Kết quả | Chi tiết |
|---|---|---|
| Run 1 (15:27Z) | **FAIL** | lint PASS, build PASS, tests FAIL tại `p27_coding_ux` (2/4 test). Gate dừng trước dependency/schema/python/doctor. Log: `logs/check-p2.out.log` |
| Run 2 (15:33Z) | **PASS** (exit 0, 187.2s) | lint PASS; build PASS; `[test] PASS (suites: rust, dependency, schema, python)`; doctor PASS. Log: `logs/check-p2-rerun.log` |
| Workspace test độc lập | **PASS** (exit 0, 232.4s) | `logs/cargo-test-workspace-rerun.log` |

Số liệu Rust suite (run 2): **1021 passed / 0 failed / 3 ignored** — ignored là `g03_live_smoke`, `router_live_smoke` (live provider) và 1 doctest `wind_kernel` (macros). Dependency/schema/Python/doctor đều PASS thật.

## 3. Flake đã xác định: process spawn `CreateProcessW ... (win32 2)`

Đây là phát hiện chính của baseline (không sửa trong PR baseline theo kế hoạch).

- **Triệu chứng**: `p27_coding_ux::{p27_human_mode_renders_clean_steps, p27_json_mode_is_clean_and_parseable}` fail; report `outcome Failed: "verification failed and repair budget exhausted"`, `mutations: 1`.
- **Root cause (từ DB snapshot)**: `tool_operations` của lệnh verify `exec cmd /C check.cmd` có `state=FAILED`, `error_message_safe = process spawn failed: CreateProcessW failed for "cmd" resolved as Some("C:\\Windows\\System32\\cmd.EXE") (win32 2)`. Win32 error 2 = `ERROR_FILE_NOT_FOUND` dù `cmd.exe` tồn tại. Mutation `write_file` **thành công** (`bug.txt` = `"fixed\n"`, after_hash `0c3071...`); verification `INCONCLUSIVE` (`executed=false`) → repair budget cạn → turn Failed. Đây là lỗi tầng process/sandbox, không phải logic verification.
- **Tần suất**: `cargo test -p wind-cli --test p27_coding_ux` lặp 10 lần → 1/10 fail (stress log `logs/p27-stress-run*.log`). Harness song song 4 worker × 20 run (mỗi run một workspace riêng) → 4 fail / 80 run, cùng một error message (`fixtures/p27-parallel/`). Chạy tuần tự 30 run → 0 fail. Kết luận: chỉ tái hiện dưới tải/đa tiến trình song song.
- **Ảnh hưởng**: bất kỳ turn nào dùng `exec`/verification command đều có thể fail ngẫu nhiên; `verification` INCONCLUSIVE không bao giờ được tính pass (đúng contract). Cần điều tra ở WA01 (S02/S09) và WA03/WA10 (process/sandbox).
- **Bằng chứng giữ lại**: 4 DB snapshot + `bug.txt` + stdout trong `fixtures/p27-parallel/w{1..4}/`; log stress 10 lần.

## 4. Fixture tái lập scripted task (T3)

Harness: workspace temp với `config/providers.toml` (scripted scenario `g04-fix-bug`), `config/policy.toml` ALLOW, `bug.txt` = `"broken\n"`, `check.cmd` kiểm tra `fixed`; chạy `wind run "Fix the failing check" --verify <cmd> --idempotency-key <key> --json`.

| Case | Lệnh verify | Exit | Outcome / verdict | Fixture |
|---|---|---|---|---|
| Thành công | `cmd /C check.cmd` | 0 | `Completed`; verification `PASSED`, evidence process `exit_code 0`, `tree_terminated true`; 3 model calls, 2 tool calls, 0 repair | `fixtures/t3-success/` (report.json, bug.txt `"fixed\n"`, wind-snapshot, db-summary.json) |
| Thất bại có kiểm soát | `cmd /C exit 1` | 70 | `Failed: "verification failed and repair budget exhausted"`; verification `FAILED` (`executed=true`, exit 1); 5 model calls, 2 repairs | `fixtures/t3-failure/` |

Cả hai case lưu đủ: DB snapshot (`wind-snapshot/` gồm wind.db + WAL), receipt/idempotency (`command_idempotency`: `turn.submit` disposition `accepted`, `turn_id`), chuỗi event (`session.created → … → turn.completed | turn.failed`), verdict (`verification_runs.result_json`), artifact (`bug.txt`). Không có secret trong fixture.

## 5. Đo lường hiệu năng/khả năng phục hồi (T4)

Phương pháp: `wind debug startup` (open_ms, indexed_files) cho startup; stopwatch quanh `wind run` cho task; `Start-Process` + sample `WorkingSet64` 20ms cho memory; `--cancel-after-ms` cho cancel; `WIND_FAULT_POINT=after_tool_effect` + reopen cho recovery. Số lần chạy ghi kèm; chưa đặt SLO.

| Chỉ số | Số lần | Kết quả | Variation |
|---|---|---|---|
| Cold start (xóa `.wind`) | 5 | 115, 79, 77, 79, 80 ms | lần đầu +~40% do cache OS |
| Warm start | 5 | 47, 45, 46, 50, 49 ms | ±5% |
| Task completion (scripted success) | 10 | 178–223 ms, trung vị ~184 ms | ±12% |
| Peak working set (task dài, có exec con) | 1 (5s @20ms) | **22.2 MB** (process `wind`; không tính process con) | task ngắn ~180ms quá nhỏ để sample tin cậy (2.6–4.6 MB, undersampled) |
| Cancellation (`--cancel-after-ms 800`) | 3 | 936–960 ms, exit code **12** cả 3 | +~150ms sau deadline |
| Recovery sau abort thật (`after_tool_effect`) | 2 reopen | reopen 63/46 ms; `unknown_operations=1`; file user sửa **không bị replay** | — |

Queue: không có harness queue cho gateway in-process (bounded bởi `max_concurrent_requests`); router service có `/metrics` + `/v1/admin/*` nhưng chưa dựng trong P2 — ghi là chưa đo, có harness ở WA01 khi cần.

## 6. Lỗi cản trở / finding chuyển WA01

1. **Flake process spawn** (mục 3) — ưu tiên cao; reproduction có sẵn; expected: `exec` không được fail với `ERROR_FILE_NOT_FOUND` khi binary tồn tại; test p27 phải ổn định dưới tải.
2. **Crash để lại turn non-terminal**: sau abort tại `after_tool_effect`, `wind session show` báo `nonterminal_turns: 1` (không có bước recovery nào finalize turn). Không replay là đúng, nhưng session không thể `complete` cho tới khi turn được xử lý. Xác minh hành vi mong đợi ở WA01 (S02) — chưa kết luận là bug.
3. Live-provider suites NOT_RUN (thiếu credential) — owner WA01/WA10 khi có grant; không tính pass.
4. Router service chưa được chạy baseline trong P2 (chỉ test in-process `router_*` suite đã PASS) — cần một lần chạy `wind-router` binary + admin/metrics khi WA01 xử lý S01/S02.

## 7. Gate P2

| Tiêu chí | Kết quả |
|---|---|
| Baseline coding chạy được | PASS — scripted success + controlled failure tái lập, fixture đầy đủ |
| Suite quan trọng có kết quả thật | PASS — rust/dependency/schema/python/doctor có exit code + log; live suite NOT_RUN có lý do |
| Không sửa behavior trong PR baseline | Tuân thủ (chỉ thêm harness/tài liệu/evidence) |
| Lỗi cản trở có reproduction | Có — flake p27 + crash non-terminal turn |

## 8. Handoff WA01 (P4 — baseline được khóa)

**Read-set bắt đầu WA01** (đọc theo từng bug, không nạp cả bảng):

| Ưu tiên | Đọc | Để làm |
|---|---|---|
| B01 | `apps/cli/tests/p27_coding_ux.rs`, `platform/wind-platform/src/process/{managed,spec}.rs`, `adapters/wind-adapters/src/tools/concrete/process_tools.rs`, `core/agent/wind-agent/src/verification/runner.rs` | Xác định tầng gây `CreateProcessW win32 2` |
| B02/B03 | `core/session/wind-session/src/{recovery/coordinator.rs,lifecycle/hold.rs}`, `core/agent/wind-agent/src/domain/turn_state.rs`, `core/agent/wind-agent/src/execution/{execute_turn,model_step}.rs`, `adapters/wind-adapters/src/persistence/agent/turn.rs` | Đường tiếp tục sau recovery hold + finalize turn |
| B04/B05 | `crates/wind-router/src/{router,production}.rs`, `core/model/wind-model/src/{application,gateway,routing}`, `runtime/wind-runtime/src/composition/providers.rs` | Một tầng retry/health |
| B06 | `crates/wind-router/tests/router_phase7_multiprocess.rs`, `scripts/wa00-fault-harness.ps1` | Fault test interleaving 2 process |
| B09 | `crates/wind-router/src/{main,http,admin}.rs`, `docs/operations/router_*.md` | Chạy router baseline + metrics |

**Baseline hashes (nguồn khóa)**: manifest đã hash-verified của 3 run WA00:
- P1: `artifacts/evidence/target-v1/WA00/20260917T144919Z-8bf74d5/manifest.json`
- P2: `artifacts/evidence/target-v1/WA00/20260917T152517Z-8bf74d5/manifest.json` (baseline gate + fixtures)
- P3: `artifacts/evidence/target-v1/WA00/20260917T160247Z-8bf74d5/manifest.json` (claims + harness)
Revision `8bf74d5a8f27dc57aa2b7ba1057a008e1f420bd9`; config hash trong `20260917T152517Z-8bf74d5/environment.json`.

**Commands tái lập**:
```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check.ps1
cargo test -p wind-router --locked
cargo test -p wind-cli --test p27_coding_ux --locked
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/wa00-fault-harness.ps1 -ReportPath <evidence>/fault-harness-report.json
```

**Open questions** (không tự quyết ở WA00):
1. Giải pháp F-P3-1: resume logical request sau hold hay finalize + submit mới (WA01.P1; ADR-018 §8.1).
2. Vị trí provider health store sau khi gom authority (WA01.P2; ADR-018 §8.2).
3. Ngưỡng/flake tolerance của gate trước khi B01 xong (không đặt SLO tùy tiện; đo lại sau fix).
4. Disk quota (S15) và live-provider grant (B07/B08) — owner WA10/WA01 khi có cơ chế.

> Cập nhật WA01 (18/09/2026): cả 4 open questions đã chốt — #1 ADR-018 §8.1 (B02, `20260917T181534Z-1fbd6a6`); #2 ADR-018 §8.2 (B05, `20260917T184643Z-fbdb428`); #3 đo lại sau B01 (p27 10/10, stress 0/120, `20260917T174947Z-86aff15`); #4 B07 `20260917T200708Z-0382b02` + B08 `20260917T194247Z-43a17b8`. Kết quả WA01: [WA01-backlog](../../development/target-v1/WA01-backlog.md).

**Backlog**: `docs/development/target-v1/WA01-backlog.md` (B01–B09, severity, test cần đạt).
**Batch WA02**: `migration-map.md` §4 (B1–B4 + spike SP-A..SP-E).

