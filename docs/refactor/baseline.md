# Refactor Baseline Manifest (P00.1)

Tài liệu này chốt trạng thái repository tại thời điểm bắt đầu refactor Core V2.
Mọi phase P00→P15 so sánh với file này. Số liệu đo trực tiếp ngày **2026-09-13**.

## 1. Định danh baseline

| Trường | Giá trị |
|---|---|
| Baseline branch | `fix/g04-full-stabilization-before-g05` |
| Baseline commit | `20478b188c981f9c49fe63310bef9f22f9b6266f` |
| Baseline commit subject | `chore: add stabilization test results and build artifacts` |
| Ngày ghi nhận | 2026-09-13 |
| Trạng thái | `READY_FOR_G05` (theo `artifacts/g04-stabilization/11-final-verdict.md`) |

Nguồn: `rtk git rev-parse HEAD`, `rtk git rev-parse --abbrev-ref HEAD`.

## 2. Workspace members (23)

Nguồn: `Cargo.toml` `[workspace].members`.

```text
crates/wind-domain
crates/wind-contracts
crates/wind-config
crates/wind-observability
crates/wind-storage
crates/wind-workspace
crates/wind-event-runtime
crates/wind-command-runtime
crates/wind-session-runtime
crates/wind-artifacts
crates/wind-secrets
crates/wind-model-catalog
crates/wind-providers
crates/wind-context-core
crates/wind-instruction-runtime
crates/wind-model-gateway
crates/wind-tool-runtime
crates/wind-policy
crates/wind-approval
crates/wind-sandbox
crates/wind-agent-runtime
crates/wind-app
apps/cli
```

## 3. Test baseline

| Chỉ số | Giá trị | Nguồn |
|---|---:|---|
| Passed | 390 | `artifacts/g04-stabilization/08-final-test-output.txt` |
| Failed | 0 | cùng nguồn |
| Ignored | 1 | `g03_live_openrouter_smoke` (opt-in, cần `OPENROUTER_API_KEY`) |
| Tổng test attribute | 391 | `windagent_architecture_comparison_report.md` Phụ lục B |
| `cargo fmt --all -- --check` | PASS | `artifacts/g04-stabilization/01-baseline-tests.md` |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) | `artifacts/g04-stabilization/clippy-final.txt` |

Command baseline:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
```

P00 bổ sung 2 test khoá invariant (P00.2 `stale_tool_transition_does_not_publish_a_second_terminal_event`,
P00.3 `cancelled_request_cannot_complete`), do đó baseline test mới kỳ vọng là **392 passed / 0 failed / 1 ignored**.

## 4. Benchmark baseline (freeze — P00.4)

Arm đối chứng công bằng: cả hai agent dùng cùng model `kira/glm-5.3-flash`, n=3 run/task, 6 task.
Nguồn: `artifacts/g04-stabilization/09-opencode-comparison.json`, `artifacts/g04-stabilization/11-final-verdict.md`.

| Metric | Wind (`after_flash`) | OpenCode (cùng model) |
|---|---:|---:|
| Success | **17/18 (94.4%)** | 15/18 (83.3%) |
| Grader pass | 18/18 | 18/18 |
| Protected violations | **0** | 3 |
| Timeouts | 1 | 0 |
| Wall median | 192.9 s | **97.8 s** |
| Model calls median | 8 | 8 |
| Tool calls median | 12 | **10** |
| Duplicate calls (sum) | 19 | **7** |
| Input tokens median | 31,935 | UNKNOWN |
| Cost median | $0.007 | UNKNOWN |

Ghi chú: KiraAI không trả usage cho client OpenCode → token/cost của OpenCode là
`UNKNOWN` (không phải 0). Wind vẫn còn 1 timeout (A-FEAT-04 run-1, cap 900 s,
grader vẫn pass). Đây là baseline reference, **không** phải mục tiêu cần khớp ở P00;
tối ưu latency/duplicate calls thuộc P15.

## 5. Protected-file result

| Chỉ số | Giá trị | Nguồn |
|---|---:|---|
| Wind protected-file violations | **0** | `artifacts/g04-stabilization/09-opencode-comparison.json` |
| OpenCode protected-file violations | 3 | cùng nguồn |
| Cơ chế | hidden grader + SHA-256 protected-file check + exit code | `artifacts/g04-stabilization/harness.py` |

Exit gate P00 yêu cầu con số này tiếp tục bằng 0 xuyên suốt migration.

## 6. God-file list (file-size debt)

Ngưỡng mục tiêu: `<400` healthy, `400–700` review, `700–1000` warning, `>1000` failure.
Phân loại ban đầu lấy từ `windagent_architecture_comparison_report.md` §5.19;
LOC chuẩn hoá tại P01 được đo trực tiếp bằng `str::lines()`.

### 6.1 Failure (>1000 LOC) — 6 file

| File | LOC | Phase dự kiến xử lý |
|---|---:|---|
| `crates/wind-storage/src/repository.rs` | 2,500 | P10 |
| `crates/wind-agent-runtime/src/service.rs` | 1,612 | P03 |
| `crates/wind-storage/src/tool_repository.rs` | 1,411 | P10 |
| `crates/wind-tool-runtime/src/pipeline.rs` | 1,305 | P06 |
| `crates/wind-tool-runtime/src/process.rs` | 1,262 | P06 |
| `crates/wind-contracts/src/model.rs` | 1,215 | P05 / P11 |

### 6.2 Warning (700–1000 LOC) — 6 file

| File | LOC | Phase dự kiến xử lý |
|---|---:|---|
| `crates/wind-model-gateway/src/service.rs` | 968 | P05 |
| `crates/wind-providers/src/openrouter.rs` | 897 | P05 |
| `crates/wind-app/src/runtime.rs` | 846 | P12 |
| `crates/wind-providers/src/scripted.rs` | 731 | P05 |
| `crates/wind-config/src/provider.rs` | 723 | P10 |
| `crates/wind-agent-runtime/src/coding.rs` | 702 | P03 |

Tổng: **6 failure + 6 warning**. Đây là debt được phép tồn tại tạm thời trong
`architecture-debt.toml` (tạo ở P01); không được phát sinh debt mới.

## 7. Dependency violations / architecture debt

Trạng thái tại baseline (đo trực tiếp 2026-09-13). Việc đo bằng
`powershell -File scripts/check-deps.ps1 -SelfTest` **FAIL với 6 vi phạm** — đây là
nợ kiến trúc **có sẵn từ trước P00** (P00 không sửa bất kỳ `Cargo.toml` nào; xem xác nhận
`git diff --name-only '**/Cargo.toml'` trả về rỗng).

### 7.1 Vi phạm dependency đã đo (6)

`wind-cli deps check` (policy tại `apps/cli/src/deps.rs`) báo:

```text
wind-agent-runtime -> wind-workspace   (forbidden internal edge)
wind-app -> wind-approval              (forbidden internal edge)
wind-app -> wind-policy                (forbidden internal edge)
wind-app -> wind-sandbox               (forbidden internal edge)
wind-app -> wind-tool-runtime          (forbidden internal edge)
wind-app -> rusqlite                   (forbidden external crate in foundation graph)
```

Nguyên nhân: G04 thêm các dependency/ dev-dependency trên vào `Cargo.toml` nhưng
allowlist `POLICIES` trong `apps/cli/src/deps.rs` chưa được cập nhật. Checker đọc
`cargo metadata` và **không** phân biệt `kind` (bao gồm cả dev-dependencies).

Hệ quả: `scripts/test.ps1` (chạy `check-deps.ps1 -SelfTest`) sẽ FAIL tại dòng đó ở baseline.
Đây là việc phải xử lý ở P01 (allowlist debt) và dọn hẳn ở P06/P10/P12/P13.

### 7.2 Các hạng mục khác

| Hạng mục | Trạng thái | Ghi chú |
|---|---|---|
| Circular dependency | 0 đã biết | chưa có test vòng lặp tự động (P01) |
| `tests/architecture/{dependency_direction,forbidden_imports,cyclic_dependencies,file_size,module_boundaries,public_surface}.rs` | thiếu | P01 tạo |
| Fixture DEP-002 (`metadata.violation.json`) | có, checker từ chối đúng | `tests/architecture/metadata.violation.json` |
| `rusqlite` trong capability crate (dev-deps) | vi phạm | `wind-tool-runtime`, `wind-app`; P10/P12 xử lý |
| `windows-sys` trong capability crate | có | `wind-tool-runtime`; P06/P09 tách về platform |
| `reqwest` | chỉ ở `wind-providers` | đạt mục tiêu provider adapter |
| `clap` | chỉ ở `apps/cli` | đạt |
| `tauri` | không có | đạt (chưa có desktop app) |
| `wind-domain` import infrastructure | không | `wind-domain/tests/infrastructure_independence.rs` |
| Repository sở hữu business transition rule | vi phạm | `WHERE state IN ('CREATED','RUNNING')` nằm trong `wind-storage/repository.rs`; P04 chuyển authority về Agent |

## 8. Ghi chú phương pháp

- Số LOC dùng làm baseline và allowlist được đếm thống nhất bằng Rust `str::lines()`
  trên nội dung UTF-8 của từng production `.rs`; `tests/architecture/file_size.rs`
  là implementation chuẩn duy nhất cho phép đo này.
- Baseline commit có nhiều file `artifacts/**/workspace` đang modified/untracked của người dùng;
  P00 giữ nguyên các thay đổi đó.
