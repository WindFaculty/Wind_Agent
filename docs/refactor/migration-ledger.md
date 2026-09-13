# Migration Ledger (P00 → P15)

Sổ theo dõi tiến độ refactor Core V2. Mỗi phase phải là một trạng thái hợp lệ:
`compile + test được + git bisect được`. Không big-bang, không đổi behavior trước P15.

Cột `Status`: `PENDING` / `IN_PROGRESS` / `DONE` / `BLOCKED`.
Cột `Validation`: gate đã chạy khi đóng phase.

## Bảng ledger

| Phase | Mục tiêu | Phạm vi chính | Status | Validation | Evidence |
|---|---|---|---|---|---|
| **P00** | Freeze runtime behavior | 2 race test + 4 tài liệu baseline | **DONE** | fmt, clippy, workspace test, G04 invariant suite | `tests`: `stale_tool_transition_...`, `cancelled_request_cannot_complete`; `docs/refactor/*` |
| P01 | Architecture guardrails & AI navigation | `tests/architecture/*`, `architecture-debt.toml`, `docs/architecture/ai-navigation.md` | PENDING | architecture tests exist, baseline không fail vì debt cũ | — |
| P02 | Extract `wind-kernel` | ids/error/time/cancellation/event primitives | PENDING | kernel compile độc lập, workspace test | — |
| P03 | Decompose agent runtime in-place | `wind-agent-runtime` → capability layout, xoá `service.rs` | PENDING | 390+ regression, 10/10 invariant, no file >700 LOC | — |
| P04 | Create `core/wind-agent` | ports + `TurnStateMachine::transition`, compat bridge | PENDING | agent không import storage/provider concrete | — |
| P05 | Build `core/wind-model` | gateway + catalog + model domain, `ProviderPort` | PENDING | không import `wind-providers`; stream invariant PASS | — |
| P06 | Refactor Tooling | tool semantics vs execution; `pipeline.rs` xoá, `process.rs` tách | PENDING | tool core không `windows-sys`; stale transition race PASS | — |
| P07 | Session Core | session lifecycle + recovery về `core/session` | PENDING | recovery rời `wind-app`; session tests PASS | — |
| P08 | Context Core | `wind-context-core` + `wind-instruction-runtime` → `core/context` | PENDING | compat-only; Agent dùng `ContextPort` | — |
| P09 | Security + Workspace | policy/approval/sandbox → `core/security`; workspace authority | PENDING | protected violation = 0; core không windows-sys | — |
| P10 | Split persistence & platform | DB mechanics → `platform/database`; persistence adapters | PENDING | atomicity + crash recovery + G04 state invariant PASS | — |
| P11 | Dissolve `wind-contracts` | phân loại symbol về capability owner | PENDING | AI sửa Agent không cần mở `wind-contracts` | — |
| P12 | Build `wind-runtime` composition root | thu nhỏ `wind-app`, facade-only public API | PENDING | CLI chỉ dùng `wind-runtime`; không truy cập repository | — |
| P13 | Remove compatibility crates | xoá legacy re-export crate | PENDING | architecture debt = 0; full gate | — |
| P14 | AI navigation acceptance | đo locality theo case | PENDING | primary capability ≤1, files ≤6 | — |
| P15 | Agent loop & latency optimization | duplicate detection, loop detector, early completion | PENDING | benchmark; correctness không đổi | — |

## P00 deliverables (đã hoàn thành)

1. **P00.1** — `docs/refactor/baseline.md`, `invariants.md`, `migration-ledger.md`, `architecture-debt.md`.
2. **P00.2** — `stale_tool_transition_does_not_publish_a_second_terminal_event`
   trong `crates/wind-tool-runtime/tests/tool_pipeline.rs`.
3. **P00.3** — `cancelled_request_cannot_complete`
   trong `crates/wind-app/tests/g04_stabilization.rs`.
4. **P00.4** — benchmark baseline đóng băng tại `docs/refactor/baseline.md` §4.

## P00 exit gate

| Gate | Yêu cầu | Kết quả |
|---|---|---|
| G0 | `cargo fmt --check` | PASS |
| G1 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS (0 warnings) |
| G2 | `cargo test --workspace --all-features` | 392 passed / 0 failed / 1 ignored |
| G3 | 10/10 G04 invariants PASS | PASS (2 invariant mới có race test) |
| G4 | `scripts/check-deps.ps1 -SelfTest` | **FAIL 6 vi phạm pre-existing** (xem `architecture-debt.md` §3.1); P00 không tạo thêm vi phạm |
| G6 | protected-file violation = 0 | giữ nguyên (không đổi code runtime) |

Ghi chú: G4 fail không do P00. P00 chỉ thêm test + tài liệu, không sửa `Cargo.toml`.
Migration vẫn được phép tiếp tục vì đây là debt G04 đã được ghi nhận và P01 sẽ dựng
allowlist; nếu không xử lý ở P01 thì **STOP** trước P02.

Nếu P00 không đạt G0–G3: **STOP MIGRATION** (không bắt đầu P01).
