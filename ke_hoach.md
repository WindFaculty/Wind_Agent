# Kế hoạch sửa Agent Runtime

Nguồn: audit 2026-10-16 — `docs/audit/2026-10-16/01-agent-runtime.html`.
Commit nền: `35444f5`. Quy ước: mỗi phase phải có test chạy được và gate xanh; không đánh dấu đạt nếu chưa có evidence (`AGENTS.md`).

## P00 — Quick wins: lỗi Critical + sửa cục bộ ✅ (xong 2026-10-16)

**Mục tiêu:** chặn 3 lỗi có thể gây chết tiến trình / rò rỉ bộ nhớ / treo turn, diff nhỏ, không đổi kiến trúc.

| Mã | Lỗi | Sửa |
|---|---|---|
| C1 | `String::truncate(INLINE_CAP)` trên chuỗi `from_utf8_lossy` → panic khi byte 65536 rơi giữa ký tự multi-byte | Thêm helper cắt theo char boundary trong `tools/concrete/mod.rs`, dùng ở 4 call site (`process_tools.rs:199,207`; `verify.rs:119,127`) + test biên |
| C2 | `RequestRegistry.tokens` rò rỉ entry cho mọi request kết thúc bằng expiry/cancel | Remove token trong `expire_with` (khi `expired == true`) và `request_cancel` (khi row terminal); test đếm map = 0 |
| H3 | `RouterClient` không có timeout → router treo nửa-mở TCP làm turn đứng vô hạn | `connect_timeout(15s)` + `read_timeout(90s)` (SSE keep-alive 15 s, `http.rs:49`) |
| M6 | Comment `read_files` ghi "Reads are parallelized" nhưng code tuần tự | Sửa comment cho khớp code |

**File đụng:** `infrastructure/adapters/wind-adapters/src/tools/concrete/{mod,process_tools,verify,batch}.rs`; `services/router/wind-router/src/{client.rs,state/{registry,lifecycle}.rs}`.

**Test:**
```text
cargo test -p wind-adapters --locked --lib -- --test-threads=1
cargo test -p wind-router  --locked --lib -- --test-threads=1
cargo check -p wind-adapters -p wind-router --locked
cargo test -p wind-architecture-tests --locked -- --test-threads=1
```

**Exit criteria:** 4 mục trên có fix + test mới chạy xanh; không file nào vượt gate file-size; các test `state::tests` hiện có (đặc biệt `a_fenced_terminal_write_keeps_the_cancel_token`) vẫn xanh.

**Evidence (đã chạy):**

- `cargo test -p wind-adapters --locked --lib -- --test-threads=1` → 110 passed (3 test mới `concrete::tests::truncate_inline_*`).
- `cargo test -p wind-router --locked --test tool_pipeline --test verification` → 28 + 8 passed.
- `cargo test -p wind-router --locked -- --test-threads=1` → toàn bộ suite xanh (194 passed, 8 ignored live), gồm test mới `state::tests::a_terminal_request_drops_its_cancel_token` và test cũ `a_fenced_terminal_write_keeps_the_cancel_token`.
- `cargo test -p wind-architecture-tests --locked -- --test-threads=1` → 8 suite gate xanh (file_size, public_surface, wiring, …).
- `rustfmt --check` trên 8 file đã sửa → sạch.

**Phát hiện ngoài phạm vi (không sửa ở P00):** HEAD `35444f5` đã đỏ sẵn `cargo fmt --all --check` (~30 file, không file nào của P00) và `cargo clippy --workspace -- -D warnings` (9 lỗi ở `persistence/agent/{delegation/inbox,delegation/writer,turn}.rs`, `persistence/integration.rs`, `quota_scope.rs`, `agent/wind-agent/src/join/parent.rs`) — đều là file P00 không đụng tới. Cần một phase dọn lint riêng trước khi CI lint có thể xanh.

## P01 — C3: lease cho turn (chống hai runner) ✅ (xong 2026-10-16)

Thêm `turns.lease_owner` (migration 0017, **không có cột expiry** — lý do ghi trong header migration); `start_running_if_nonterminal` trở thành admission gate trả `StartOutcome::{Started, Terminal, Leased{owner}}`; `finish_state` và `clear_phase_if_held` (resume tường minh) xoá lease; `RECOVERY_HOLD` **giữ** lease để process mới boot không cướp turn của process đang chạy. Agent mint owner mỗi run (`AgentRuntime::new_runner_id`), TX1 claim/renew, `AgentError::TurnLeased` → `CodingOutcome::Held` (loop dừng, **không finalize**, không charge dead time).

**Evidence (đã chạy):**

- `cargo check --workspace --all-targets --locked` → sạch.
- `cargo test -p wind-adapters --locked --test agent_cas --test stale_commit` → 6 + 2 passed, gồm 2 test mới: `a_second_runner_cannot_start_an_owned_turn`, `an_explicit_resume_frees_the_lease`.
- `cargo test -p wind-agent --locked -- --test-threads=1` → 199 lib + mọi integration suite xanh.
- `cargo test -p wind-platform --locked -- --test-threads=1` → toàn bộ xanh (migrations 7 passed, checksum không đổi sau khi bảng MIGRATIONS chuyển sang macro).
- `cargo test -p wind-runtime --locked -- --test-threads=1` → mọi suite xanh **trừ** `delegation_join_production`; suite đó **fail y hệt trên HEAD khi stash thay đổi P01** (`the fan-out never finished; join notes so far: []`) → lỗi sẵn có, không phải regression của P01.
- system-gates: `engine_recovery`, `upgrade_gates`, `restore_gates`, `wp01_foundation`, `delegation_worker_fencing`, `delegation_recovery_context` → xanh.
- `cargo test -p wind-architecture-tests` → 8 suite gate xanh. Gate `file_size` buộc chuyển bảng `MIGRATIONS` sang macro `migration!(version, name)` (file `migration.rs` bị đẩy lên 1002 LOC; macro giữ bảng là data 1 dòng/migration và bỏ khả năng lệch tên↔file).
- `rustfmt --check` trên mọi file đã sửa → sạch; clippy không phát sinh lỗi mới từ file P01 (danh sách lỗi cũ giữ nguyên, xem P00).

**Ghi chú thiết kế:** lease là mutual-exclusion theo *run*, không phải ownership vĩnh viễn của turn — mọi đường chạy lại một turn non-terminal (`resume_held_if_safe` ở cả ba call site `coding_task`/`run_accepted_coding`/`resume_coding`) đều đi qua `clear_phase_if_held` nên lease được giải phóng; runner chết để lại lease cho tới khi resume/terminal, đúng trạng thái `RECOVERY_HOLD` mô tả.

## P02 — H1 + H2: context window

`Reject` phải có tín hiệu hành động được (tự chuyển drop-oldest + emit `context.history_dropped`), window theo token suy từ catalog thay vì 500 message cứng, nối `usage.input_tokens` thật vào quyết định trim, và fallback path không được tách cặp tool_call/tool_result (drop cả cặp). Test: session dài không fail im lặng; window có lỗ giữa vẫn giữ cặp.

## P03 — H4 + H5 + H6: deadline, trace, approval

Truyền `turn_wall_remaining` vào `RequestBudget.time_budget_ms` + watchdog client-side ở `RouterModelPort` (H4); correlation id per-turn + `turn_id`/`session_id` trong log tool/verify, sửa tuyên bố doc `lib.rs:193-194` (H5); resume wiring cho approval (H6).

**H6 đã có sẵn ở nhánh khác — đừng thêm method thứ hai.** B-01 của audit `2026-10-06` (control
API không có approve/deny) đã được sửa trên `desktop/00-foundation`, commit `9d74422`, và
đã rebase lên `main`. Method trên wire tên là **`GrantsDecide`** (`grants_decide`), không
phải `ApprovalDecide`: nó đi cặp với `grants_get` đã có sẵn, và đổi tên `grants_get` thành
`approval_get` sẽ phá wire vô ích. Phần còn thiếu ở đây là **resume wiring**: sau khi quyết
định được ghi, turn phải thật sự tiếp tục chạy tool đã được duyệt — dùng chính đường
`resume_held_if_safe` mà P01 vừa thêm. Khi hợp nhất, `ControlMethod` chỉ được có **một**
method quyết định approval.

## P04 — H7 + nợ kỹ thuật

Enforce `ToolTimeoutPolicy`/`ToolOutputPolicy`/`required_capabilities` trên dispatch path; non-Windows sandbox + portable launcher (M2); metrics aggregate per-turn (M8); M1/M3-M5/M7/M9 theo thứ tự rủi ro.
