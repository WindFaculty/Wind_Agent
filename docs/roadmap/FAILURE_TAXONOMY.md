# FAILURE_TAXONOMY — 57 fail của `rust_remaining`

<!-- P0-CURRENT:START -->
## P0 — partition hiện tại, 2026-10-06

Run đầy đủ ở SHA `212cf93c22d588a702970daed296443d19867dec`, dirty scope có hash trước/sau khớp.
Nguồn: `evidence/v2_execution/checks/p0-workspace-all-features-host.log` và
`evidence/v2_execution/p0/workspace-summary.json`. Lịch sử bên dưới giữ nguyên;
không dùng attribution 56/57 cũ làm kết luận của run hiện tại.

Primary labels: **{'ENVIRONMENT': 0, 'CODE': 2, 'WIP': 0, 'UNKNOWN': 9}**, tổng **11 = 11**.
UNKNOWN là chưa chứng minh root cause; secondary tags có thể overlap, không cộng
vào partition. Failure thuộc vùng P6 vẫn giữ ownership USER và không bị sửa.
Retry chỉ chứng minh flake nếu có log đối chứng, không suy từ tên test.

| Package/target | Failure | Primary | Lý do/phạm vi | Dòng log |
|---|---|---|---|---|
| `wind-adapters/tests\delegation_persistence.rs` | `the_attempt_reason_upgrades_an_existing_database_and_round_trips` | CODE | Upgrade test hardcodes migrations [13,14,15] and current_version 15, but current schema adds migration 16; expectation is stale. P6 test preserved. | log:276 |
| `wind-adapters/tests\p21_acceptance.rs` | `every_acceptance_task_plans_with_authoritative_evidence` | UNKNOWN | Mixed capability-ID/root expectations and unmatched task routing; semantic cause requires investigation. No environment attribution established. | log:411 |
| `wind-adapters/tests\p21_mutation_gate.rs` | `blind_write_to_an_indexed_file_is_blocked` | UNKNOWN | Gate permits analyzed plan targets without a prior observed hash; this unread target was allowed. Intended gate contract versus fixture expectation remains unresolved. | log:486 |
| `wind-adapters/tests\planner_routing.rs` | `p14_cases_route_to_the_primary_capability` | CODE | Five expectations use directory roots; capability_area now returns catalog IDs (router/adapters/agent/security). The fixture contract is stale. | log:543 |
| `wind-runtime/tests\delegation_join_production.rs` | `a_dead_required_child_fails_the_parent_durably` | UNKNOWN | P6 assertion/timeout failed; owner diagnosis remains unresolved. | log:5708 |
| `wind-runtime/tests\delegation_join_production.rs` | `a_parent_that_may_not_spawn_runs_as_a_plain_turn` | UNKNOWN | P6 assertion/timeout failed; owner diagnosis remains unresolved. | log:5709 |
| `wind-runtime/tests\delegation_join_production.rs` | `a_rejection_re_queues_with_feedback_in_the_next_prompt` | UNKNOWN | P6 assertion/timeout failed; owner diagnosis remains unresolved. | log:5710 |
| `wind-runtime/tests\delegation_join_production.rs` | `a_superseded_verdict_does_not_complete_a_re_dispatched_parent` | UNKNOWN | P6 assertion/timeout failed; owner diagnosis remains unresolved. | log:5711 |
| `wind-runtime/tests\delegation_join_production.rs` | `a_verifier_cannot_fork_and_the_recursion_stops_there` | UNKNOWN | P6 assertion/timeout failed; owner diagnosis remains unresolved. | log:5712 |
| `wind-runtime/tests\delegation_join_production.rs` | `the_driver_thread_returns_before_the_verdict_exists` | UNKNOWN | P6 assertion/timeout failed; owner diagnosis remains unresolved. | log:5713 |
| `wind-runtime/tests\delegation_join_production.rs` | `the_durable_parent_completes_after_the_runtime_is_dropped` | UNKNOWN | P6 assertion/timeout failed; owner diagnosis remains unresolved. | log:5714 |

Các check khác có exit khác 0 được ghi riêng, không cộng vào số failure Rust:

| Check | Primary | Exit | Lý do | Log |
|---|---|---|---|---|
| `p0-clippy` | CODE | 101 | Strict Clippy stops in wind-agent join on op_ref and useless_vec. The checked workspace is not lint-clean; later crates are not certified by this failed run. | `evidence\v2_execution\checks\p0-clippy.log` |
| `p0-format-before` | CODE | 1 | rustfmt reports formatting differences in 14 source/test files. The frozen measurement did not format them; eight are P6-owned. | `evidence\v2_execution\checks\p0-format-before.log` |
| `p0-python-contracts` | UNKNOWN | 127 | The relative interpreter launch returned WinError 2 before pytest ran. Absolute interpreter path on the host subsequently ran 31 tests successfully. The failed launch remains recorded. | `evidence\v2_execution\checks\p0-python-contracts.log` |

Quyết định P0.8: giữ job sandbox riêng và hard deny; chỉ AVAILABLE khi sáu test
Windows confinement thật pass, exit 0 và transcript đầy đủ. Generic POLICY_DENIED,
compile error hoặc không chạy test không chứng minh capability. Artifact host
`evidence/v2_execution/p0/sandbox-capability.json`; hosted CI WAIVED_BY_USER.
<!-- P0-CURRENT:END -->
## Lượt tiếp tục 2026-10-06

Các lỗi mới do worker tạo được giữ trong log riêng, không nhập vào partition
57 fail lịch sử: thiếu borrow/receiver/Arc, Mutex clone/clear_poison sai, fixture
hash không tạo changed-state và assertion eviction sai. Sau sửa, context/model,
targeted adapters/runtime và workspace compile all-targets/all-features xanh;
xem `evidence/v2_execution/execution-report.json.checks` theo từng command.

Clippy `-D warnings` vẫn đỏ. `opencode-library-clippy.log` ghi `op_ref` tại
`agent/wind-agent/src/join/parent.rs:595`; run `--no-deps` ghi các lint ở
`wind-adapters/src/persistence/agent/delegation/inbox.rs`, `agent/turn.rs` và
`persistence/integration.rs`. Source/gate delegation thuộc USER được giữ nguyên;
không suppress lint, không chứng nhận strict CI. Một live OpenCode source-QA
smoke solved không xóa blocker baseline OpenRouter HTTP 404 hoặc các fail cũ.

## Lượt thực thi 2026-10-05 (phân biệt với lịch sử bên dưới)

`evidence/v2_execution/checks/runtime-system-final.log`: chạy đầy đủ
`wind-runtime --features system-gates --no-fail-fast -- --test-threads=1`,
exit 101, **305 pass / 33 fail**, 52 result headers, 10 target đỏ. Đây là một
crate với feature explicit, không phải tổng workspace.

| Primary | Count | Cơ sở |
|---|---|---|
| Environment | 26 | Khối failure in rõ sandbox workspace-write unavailable hoặc FFmpegUnavailable |
| UNKNOWN | 7 | Delegation join timeout/assertions; ownership USER, chưa chứng minh nguyên nhân |
| Tổng | 33 | Partition theo từng khối `---- test stdout ----`, không cộng secondary tags |

Index machine-readable nằm ở
`evidence/v2_execution/execution-report.json.runtime_default_sandbox_failure_partition`.
Không gán bảy UNKNOWN thành environment/code chỉ vì các run trước cũng đỏ.

Phép đối chứng OS: `checks/windows-sandbox-host.log` chạy trên host,
**6 pass / 1 helper ignored**, giữ nguyên policy. Runtime affected-target host
rerun có artifact riêng; không trộn nó với full run để tạo workspace total.
FFmpeg chưa có trên PATH; đây là blocker dependency của recording/course tests.

Các số/nhãn 2026-10-03 dưới đây là lịch sử. Câu “56/57 môi trường” trong bản cũ
đã được thay bằng partition được audit: **48 environment / 1 code / 7 WIP /
1 UNKNOWN = 57**; xem bảng primary partition trong `WIND_AGENT_V2.md`.

## Snapshot lịch sử 2026-10-03

**Nguồn:** [`audit/2026-10-03/rust_remaining.log`](../../audit/2026-10-03/rust_remaining.log)
**Lệnh:** `cargo test --workspace --exclude wind-adapters --locked --offline --all-features --no-fail-fast -- --test-threads=1`
**Exit:** 124 (runner bị timeout ở 1799,99s — xem §4) · **Wall clock:** 1.934,12s
**Ngày:** 2026-10-03 · **SHA gốc:** `fd43bc0` + worktree không sạch

Script phân loại: [`audit/2026-10-03/classify_failures.py`](../../audit/2026-10-03/classify_failures.py) ·
kết quả thô: [`failures_classified.json`](../../audit/2026-10-03/failures_classified.json).
Phương pháp: quét từng khối `---- <test> stdout ----`, bỏ dòng nhiễu
`wind-runtime integration capability=`, lấy dòng `panicked at` + 3 dòng kế.

---

## 1. Đính chính trước

Trong bản nháp `CURRENT_STATE.md` tôi viết *"3 target chưa từng chạy xong"* và
*"57 fail là sweep dở"*. **Cả hai sai.** Kiểm lại bằng đếm cặp header/kết quả:

```text
Running   : 212
Doc-tests : 37
test result: 249     212 + 37 = 249  ✓ khớp chính xác
```

249 header, 249 dòng `test result:`, **không target nào thiếu kết quả**.
`p21_closed_loop`, `wp06_recording`, `wp07_course_pilot` đều có kết quả đầy đủ:

| Target | Kết quả |
|---|---|
| `wind-runtime --test p21_closed_loop` | `FAILED. 0 passed; 2 failed` (0,34s) |
| `wind-runtime --test wp06_recording` | `FAILED. 2 passed; 3 failed` (0,03s) |
| `wind-runtime --test wp07_course_pilot` | `FAILED. 1 passed; 5 failed` (0,00s) |

**Sai ở đâu:** 37 dòng `Doc-tests` không khớp mẫu `Running`, nên 212 vs 249 trông
như thiếu 37 mà không phải. Nguyên nhân gốc giống hệt lần đếm sai bảng SQLite:
**đếm mà không đối chiếu tổng.**

Về exit 124: `error: 21 targets failed:` nằm ở dòng 6388, `AUDIT_RUNNER_ERROR`
nằm ở dòng 6411. **Cargo đã in xong bản tổng kết trước khi runner giết nó** —
nghĩa là phần test đã chạy xong, chỉ là tiến trình không tự thoát. Exit 124 là
timeout của runner, không phải test bị cắt.

**Hệ quả thuận lợi:** 2.452 pass / 57 fail **là con số đầy đủ** cho 37 crate
(trừ `wind-adapters`). Không cần chạy lại để biết còn bao nhiêu.

---

## 2. Phân loại

| Nhóm | Số | Bản chất | Môi trường hay code? |
|---|---:|---|---|
| **S1. Sandbox profile không khả dụng** | **25** | Môi trường | Môi trường |
| **S2. Thiếu FFmpeg** | **18** | Môi trường | Môi trường |
| **S3. Credential DPAPI 1312** | **3** | Môi trường | Môi trường |
| **S4. Delegation join — user WIP** | **7** | Code | **Không phân loại** |
| **S5. Vi phạm policy file size** | **1** | Code | **Code, thật** |
| **S6. AppContainer + plugin proc** | **2** | Môi trường | Môi trường |
| **S7. `context_economics_probe`** | **1** | **Chưa xác nhận** | **Xem dưới** |
| **Tổng** | **57** | | |

25 + 18 + 7 + 3 + 1 + 2 + 1 = **57**, khớp `test result:` của log.

### S7. `phase_d_context_economics_probe` — chưa xác nhận, không gán vào S1

Test tự viết `policy.toml` với `hard_deny_sandbox_unavailable = true`
([`context_economics_probe.rs:224`](../../runtime/wind-runtime/tests/context_economics_probe.rs#L224))
rồi đòi một turn có mutation phải `completed`. Assert fail ở dòng 902.

**Nghi vấn:** giống hệt S1. **Bằng chứng chưa đủ:** khối stdout của test này
trong log chỉ có dòng nhiễu blender rồi tới assertion — **không in lý do fail**,
nên không kết luận được. Ghi UNKNOWN thay vì gán vào S1 cho đỡ khỏi bịa.

Cần chạy lại riêng target này có `RUST_BACKTRACE=1` để đọc chuỗi lỗi thật.

### S1. Sandbox profile — 25 fail, một nguyên nhân duy nhất

Thông báo lặp y hệt trong 25 test:

```text
POLICY_DENIED: sandbox profile workspace-write is unavailable for this operation;
pick an available profile (config/sandbox.toml), run the operation as READ_ONLY,
or set hard_deny_sandbox_unavailable = false in config/policy.toml
```

Gốc rễ tại [`policy/engine.rs:77-94`](../../runtime/security/wind-security/src/policy/engine.rs#L77-L94):
`hard_deny_sandbox_unavailable = true` ([`config/policy.toml:10`](../../config/policy.toml#L10))
+ `!input.sandbox_available` → `Deny`.

**Đây là hành vi đúng.** Fail-closed nghĩa là: host không bảo đảm được cô lập
process thì không chạy, chứ không chạy không kiểm soát. Đường ngoại lệ được viết
rõ trong thông báo chính. 25 test fail vì máy này không có AppContainer profile
`workspace-write` khả dụng — **không phải 25 bug.**

Bao gồm: toàn bộ `p19_context_pack` (4/4), `p21_closed_loop` (2/2),
`p20_verification_auto` (2/2), `g04_e2e` (2/2), `g04_stabilization` (3/4),
`p15_optimization` (3/3), `g04_cli`, `p27_coding_ux` (2/2), `p33_windows_acceptance`,
`wp03_goal_deliverable` (1/2), `wp04_desktop_app` (2/2), `context_economics_probe`.

Hai test trong nhóm này **không** phải POLICY_DENIED trực tiếp nhưng chuỗi lỗi
của chúng kết thúc bằng nó — `p27_coding_ux.rs:136` và `:184` chỉ assert trên
stdout có chứa `Failed`, mà `Failed` ấy do POLICY_DENIED sinh ra.

**Đây là điểm quan trọng nhất của cả tài liệu:** 25/57 fail là hệ quả của một
cờ fail-closed **đang hoạt động đúng**. Test nào đổi sang "bỏ deny" để xanh là
test nào đang xóa đúng thứ cần giữ.

### S2. Thiếu FFmpeg — 18 fail

```text
FFmpegUnavailable("ffmpeg: program not found")
```

Toàn bộ `wind-capture` (`media::real`, `native`, `wgc`), `wp06_recording` (3/5),
`wp07_course_pilot` (5/6). Test tự bắt buộc media ngoài. Máy không có FFmpeg.

### S3. Credential DPAPI — 3 fail

```text
secret backend failure: CredWriteW failed with code 1312
```

`p25_first_run_and_auth` (2) + `p02_credential_durability` (1). Mã 1312 =
`ERROR_NO_SUCH_LOGON_SESSION` — tài khoản đăng nhập phiên tương tác không có
session để ghi vào Credential Manager. Hệ quả của việc chạy test trong môi
trường không đăng nhập thật, **không phải** lỗi đường ghi credential.

### S4. Delegation join — 7 fail, CHƯA ĐƯỢC PHÂN LOẠI

`delegation_join_production.rs`: 7 fail, target chạy **480,58s** — gấp 17 lần
target thứ hai (`src/lib.rs`, 28,35s). Timeout nằm trong chính test:

```text
assertion failed: delegation.wait_idle(Duration::from_secs(30))
the fan-out never finished; join notes so far: []
```

Đây là **WIP của người dùng** (M6), không phải việc tôi được phép phân loại
hay sửa. Nhóm này giữ nguyên trạng **UNKNOWN** trong `BASELINE.json` cho tới
khi chủ sở hữu quyết định. Nếu roadmap ghi "7 fail này là flake" mà không có
`file:line`, đó là loại ảo giác mà tài liệu này sinh ra để chặn.

### S5. File size policy — 1 fail, CODE THẬT

```text
apps/cli/src/commands/chat.rs is 1022 LOC (> 1000) but is not recorded in
architecture-debt.toml
```

Không liên quan môi trường. `chat.rs` vượt ngưỡng 1.000 LOC mà chưa được khai
trong allowlist. **Đây là fail duy nhất trong 57 là lỗi code thật.**

### S6. AppContainer + plugin process — 2 fail

- `os::windows::sandbox::tests::existing_profile_is_reused_without_recreation` —
  `create hr=0x80070002` (`ERROR_FILE_NOT_FOUND`) khi đăng ký profile AppContainer.
- `p03_a04_hung_child_tree_is_cleaned_up_without_success` — `the plugin process is
  running`: test cố dọn cây tiến trình treo nhưng thấy tiến trình vẫn còn.

Cùng gốc rễ S1 nhưng biểu hiện khác, nên tách riêng.

---

## 3. Target bị ảnh hưởng

11 + 7 + 5 + 4 + 4 + 3 + 3 = 37, cộng 7 target × 2 = 14 → 51, cộng 6 target × 1 = 6 → **57**.

| Target | Fail |
|---|---:|
| `wind-capture --lib` | 11 |
| `delegation_join_production` | 7 |
| `wp07_course_pilot` | 5 |
| `g04_stabilization` | 4 |
| `p19_context_pack` | 4 |
| `wp06_recording` | 3 |
| `p15_optimization` | 3 |
| `p25_first_run_and_auth` · `p27_coding_ux` · `wp04_desktop_app` · `wp03_goal_deliverable` · `g04_e2e` · `p20_verification_auto` · `p21_closed_loop` | 2 mỗi |
| `file_size` · `p33_windows_acceptance` · `p02_credential_durability` · `p03_integration_dispatch` · `context_economics_probe` · `wind-platform --lib` | 1 mỗi |

**21 target đỏ trong 249.**

---

## 4. Ba việc phải làm trước khi từ "57 fail" nói bất cứ điều gì

### 4.1 Cài FFmpeg hoặc gắn feature để skip

18 fail biến mất nếu `ffmpeg` có trên PATH. Đây là thay đổi một dòng, giá trị
lớn nhất trên mặt tỷ lệ. Nhưng **gắn `#[ignore]` chỉ khi có lý do ghi trong
source** — fail im lặng còn tệ hơn fail ồ.

### 4.2 Quyết định về sandbox trong CI

Ba lựa chọn, phải chọn một và ghi vào tài liệu:

1. **Cài AppContainer profile `workspace-write`** trên máy CI → 25 fail thành xanh,
   fail-closed vẫn bật. Đúng nhất, tốn công nhất.
2. **Tách job "integration" khỏi job "unit"** → job unit chạy sạch, job integration
   đỏ đúng như thiết kế, và trạng thái đỏ được giải thích bằng chính nó.
3. **Đặt `hard_deny_sandbox_unavailable = false` trong CI** → nhanh nhất,
   **mất fail-closed ở CI**. Không khuyến nghị: CI là nơi dễ quên nhất rằng
   cờ đã bị tắt.

#### Đã chọn: lựa chọn 2 — tách job. Lựa chọn 3 bị loại vĩnh viễn.

Quyết định ngày **2026-10-04**, chốt mục P0.8.

**Vì sao không phải lựa chọn 1.** Lựa chọn 1 là "đúng nhất" *nếu* runner CI thật sự
enforce được AppContainer. Điều đó **chưa được đo** trên runner này, và roadmap
cấm tuyên bố điều chưa đo. Nếu ta chọn 1 rồi CI vẫn đỏ, ta sẽ không biết là vì
AppContainer thật sự không có hay vì test khác hỏng — tức là ta sẽ tốn công sửa
nhầm.

**Vì sao lựa chọn 3 bị loại, không phải "không khuyến nghị".** Đây là ranh giới
mà repo từ chối vượt. Cờ `hard_deny_sandbox_unavailable = true` là *bằng chứng
duy nhất* rằng fail-closed đang chạy; tắt nó ở CI là xoá bằng chứng đó khỏi nơi
ít ai đọc code nhất. Chính mục §4.2 này đã nêu lo ngại đó ("CI là nơi dễ quên
nhất").

Hệ quả cần nói thẳng: **lựa chọn 2 không thỏa gate "25 fail → 0"** — nó làm đỏ
có nhãn, không làm đỏ biến mất. Ta chấp nhận điều đó thay vì tạo ra một con số
xanh bằng cách tắt cờ. Đây là đánh đổi được **đo và nói ra**, không phải đánh đổi
im lặng.

**Đã làm:**

| Việc | Ở đâu |
|---|---|
| Tách 9 target S1 ra job `ci-sandbox-capability` | `.github/workflows/ci.yml:100` |
| Đo capability của chính runner thay vì giả định | `.github/workflows/ci.yml:119` — grep `POLICY_DENIED` trong output thật, rồi phát `::notice` nói runner có enforce được hay không |
| Thêm `--test-threads=1` vào `ci-rust-test` | `.github/workflows/ci.yml:84` |
| Thêm `--test-threads=1` vào `scripts/test.ps1` | `scripts/test.ps1:33` |

Hai dòng `--test-threads=1` là lỗi thật độc lập với sandbox: `ci-rust-test` chạy
`--workspace --all-features` **không** có cờ này, trái luật đứng trong `AGENTS.md`.
Hệ quả: mọi lần chạy CI có thể flake vì tranh chấp process/port, và người đọc
sẽ quy nhầm cho sandbox hỏng.

**Danh sách 9 target S1 — trích từ log gốc, không đoán:**

```text
wind-runtime : g04_stabilization, p19_context_pack, p15_optimization,
               p20_verification_auto, p21_closed_loop
wind-cli     : g04_cli, p27_coding_ux, p33_windows_acceptance
wind-host    : wp03_goal_deliverable, wp04_desktop_app,
               p02_credential_durability, p03_integration_dispatch
```

Đối chiếu: 22/25 fail trong nhóm S1 chứa nguyên văn chữ ký
`POLICY_DENIED ... workspace-write is unavailable` (quét
`failures_classified.json`). Ba fail còn lại **không in lý do**, nên tôi ghi
chúng là S1 theo target chứ không tự gắn nhãn theo message. Tổng target đỏ đọc
từ `rust_remaining.log` là 57, khớp `test_totals.failed`.

**Việc còn mở:** option 1 chưa bị loại vĩnh viễn. Job `ci-sandbox-capability`
chính là phép đo cho nó — lần chạy đầu sẽ trả lời runner CI có enforce được
AppContainer hay không, và kết quả đó quyết định có nên nâng lựa chọn 1 lên
không.

### 4.3 `delegation_join_production` là của ai

480s cho một target, 7 fail, chủ sở hữu WIP. Hoặc tách riêng khỏi gate, hoặc
chủ sở hữu xác nhận trạng thái. **Để trong gate chính thì mọi lần chạy đều mất
8 phút để nhận thông báo đã biết trước.**

---

## 5. Điều tài liệu này không nói

- Record lịch sử không chứng minh 57 fail là bug: partition đã audit là
  48 environment, 1 code, 7 WIP và 1 UNKNOWN; không đếm WIP vào environment.
- **Không nói** codebase "chưa sẵn sàng production". Bằng chứng ngược lại: 25 fail
  là cơ chế bảo mật đang chạy đúng.
- **Không nói** chỉ cần "bật `hard_deny_sandbox_unavailable = false`" là xanh 25
  test. Bật cờ đó là xanh bằng cách tắt đúng thứ cần giữ.
