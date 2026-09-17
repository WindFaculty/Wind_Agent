# P07 — Kiểm thử tích hợp, chuyển đổi và nghiệm thu (Phase 7)

Trạng thái: **đã triển khai và nghiệm thu**. Phạm vi: `crates/wind-router/tests`,
`docs/operations`. Nguồn:
[wind_agnet_v2.md §9/§10](../../../wind_agnet_v2.md),
[ADR-017](../../adr/ADR-017-standalone-router-service-and-request-lifecycle.md),
[.tasks/phase7_task.md](../../../.tasks/phase7_task.md).

Phase 7 là phase nghiệm thu cuối: bổ sung **bộ 12 kịch bản khắt khe**, **kiểm thử
đa tiến trình** (router là process thật, nhiều Wind client), và **tài liệu cấu
hình – migration – vận hành – rollback**, rồi đối chiếu toàn bộ Tiêu chí hoàn
thành (Section 10). Không thêm tính năng sản phẩm mới; Phase 7 khoá hành vi đã có
bằng test và tài liệu.

## 1. Sản phẩm bàn giao

| Tệp | Nội dung |
|---|---|
| `crates/wind-router/tests/router_phase7_integration.rs` | 19 test: 12 kịch bản bắt buộc (+ nhánh phụ) qua `RouterService` và REST/SSE thật |
| `crates/wind-router/tests/router_phase7_multiprocess.rs` | 3 test đa tiến trình: spawn `wind-router.exe` thật, nhiều client, kill/restart |
| `docs/operations/router_configuration.md` | Cấu hình service/client, credential pool, quota group (Google/KiraAI/OpenRouter), timeout/dispatch, health |
| `docs/operations/router_migration_and_rollback.md` | Chuyển đổi in-process → service, zero-downtime/restart, vận hành/giám sát, rollback |
| `docs/development/phase-07/p07-integration-and-migration.md` | Báo cáo này + checklist Section 10 |

## 2. Mười hai kịch bản bắt buộc

| # | Kịch bản | Test | Kết quả |
|---|---|---|---|
| 1 | `429` + `Retry-After` tôn trọng tuyệt đối, không thử sớm | `retry_after_cooldown_is_honoured_exactly` | PASS |
| 2a | Hai key độc lập: sibling dùng ngay | `independent_keys_are_not_blocked_by_a_sibling_rate_limit` | PASS |
| 2b | Hai key chung quota group: cool cùng nhau | `shared_quota_group_cools_together` | PASS |
| 3 | Tất cả key cooldown → `WaitingRetry` → tự resume | `all_keys_cooling_waits_and_resumes_automatically` | PASS |
| 4 | Credential auth lỗi: cách ly một key, provider không sập | `auth_failure_quarantines_only_the_failing_key` | PASS |
| 5a | Lỗi provider trước commitment: retry trong budget | `pre_commitment_failure_retries_within_budget` | PASS |
| 5b | Lỗi provider sau commitment: terminal `Interrupted`, không ghép | `post_commitment_failure_is_terminal_interrupted` | PASS |
| 6 | Tool-call stream cắt giữa fragment: terminal, không stitch | `truncated_tool_call_stream_is_terminal_interrupted` | PASS |
| 7 | Router chết khi waiting / streaming / sau khi lưu kết quả | `restart_while_waiting_resumes_at_next_eligible_at`, `restart_while_streaming_marks_unknown_and_interrupts`, `restart_after_a_stored_result_returns_it_without_a_new_attempt` | PASS |
| 8 | Client mất submit response → reconnect bằng idempotency key | `client_that_loses_the_submit_response_reconnects_by_idempotency` | PASS |
| 9 | Cancel đua completion: một kết quả terminal nhất quán | `cancel_before_finalize_wins_cleanly`, `completion_before_cancel_wins_and_cancel_is_idempotent`, `cancel_and_completion_stress_keeps_one_consistent_outcome` | PASS |
| 10 | Paid route chưa được phép: không physical dispatch (fail-closed) | `paid_route_under_free_only_is_never_physically_dispatched` + positive control `explicitly_authorized_paid_route_is_dispatched` | PASS |
| 11 | Database không ghi được: không xác nhận tiếp nhận bền vững | `store_write_failure_is_never_confirmed_as_accepted` | PASS |
| 12 | Transport không chịu dừng: worker giữ slot đến khi thoát, không vượt trần | `a_transport_that_refuses_to_stop_holds_its_slot_until_retirement` | PASS |

Chi tiết đáng chú ý:

- **#1** đo khoảng thời gian giữa hai lần gọi provider (`Instant`) để chứng minh
  cooldown ≥ `Retry-After` (không rút ngắn), và `attempts_count = 2`.
- **#7** kiểm tra trực tiếp bảng `router_attempts`: attempt đang stream khi crash
  mang outcome `UnknownOutcome`; request đã commit bị `Failed(StreamInterrupted)`
  với `final_response = None`.
- **#8** gửi HTTP POST thô rồi đóng socket trước khi đọc response; request vẫn
  được persist và xử lý ngầm; client mới submit lại cùng idempotency key nhận
  `Existing`, `attempts_count = 1`.
- **#10** dùng `ModelGatewayService` thật với catalog paid + `ModelAccessPolicy::free_only()`;
  khẳng định `ScriptedAdapter::call_count() == 0` và attempt có
  `access_skip_reason = PaidNotAuthorized`.
- **#11** giữ một connection `BEGIN IMMEDIATE` để khoá writer; HTTP `POST` trả
  `500` (không phải `201`); sau khi mở khoá, cùng idempotency key được nhận bình
  thường.
- **#12** worker cố tình bỏ qua cancel; request kết thúc ngay sau
  `transport_cleanup_grace_ms` với `StreamIdleTimeout`, nhưng worker **giữ
  nguyên transport slot và credential lease** cho tới khi thực sự thoát: request
  kế tiếp phải xếp hàng chờ slot đó (sampler khẳng định
  `in_flight ≤ max_transport_slots`, `active_in_flight ≤ concurrency_limit`).
  Đây là hard bound cho concurrency vật lý; worker treo vĩnh viễn chỉ được giải
  phóng bằng restart service.

## 3. Kiểm thử đa tiến trình

| Test | Kịch bản |
|---|---|
| `many_clients_share_one_router_process` | `wind-router.exe` thật; 4 client × 8 request, session riêng; mọi request `Succeeded`, `attempts_count = 1`, không trùng id |
| `router_restart_recovers_a_committed_in_flight_request` | Submit scenario chậm; chờ `committed`; kill process; restart cùng DB → `Failed(StreamInterrupted)`, attempt `UnknownOutcome`; replay idempotent không tạo attempt mới |
| `clients_survive_a_router_kill_and_restart` | 3 client × 6 request submit liên tục; kill router giữa lúc gửi rồi restart; mọi request kết thúc một trạng thái terminal nhất quán, không mất request, Failed chỉ là `StreamInterrupted` |

Harness dùng `env!("CARGO_BIN_EXE_wind-router")` (fallback dò binary cạnh test
exe), bind port ephemeral, poll `/health/live` + `/health/ready` để chờ sẵn sàng,
và `kill()` + restart cùng `WIND_ROUTER_DB`.

## 4. Kết quả kiểm thử

`cargo test -p wind-router` (tất cả target, sau hardening 2026-09-17):

```text
unittests src/lib.rs ................ 23 passed
router_contract ..................... 10 passed
router_dispatch_wait ................ 10 passed
router_persistence_and_recovery ..... 11 passed
router_quota_pool ...................  9 passed
router_stream_timeouts .............. 11 passed
router_phase7_integration ........... 19 passed   (Phase 7)
router_phase7_multiprocess ..........  3 passed   (Phase 7)
router_production_config ............  5 passed   (hardening)
router_retention ....................  3 passed   (hardening)
doc-tests ...........................  1 passed
-----------------------------------------------
Tổng ................................. 105 passed, 0 failed
```

Live smoke (không chạy trong CI): `evidence/router-live-smoke/20260917T093844Z`
— 8/8 task Succeeded với model free `openrouter/stealth/union-alpha`, 2 worker,
10 attempt (một task cần 3 attempt do 429 → cooldown → thành công), usage 8/8
được ghi nhận, cost $0. Xem
[router_live_smoke.md](../../operations/router_live_smoke.md).

`cargo test --workspace --no-fail-fast`:

```text
Tất cả crate/ target ................ PASS (0 failed)
```

`cargo clippy --workspace --all-targets -- -D warnings`:

```text
0 cảnh báo
```

Ghi chú trung thực: `wind-runtime::g04_e2e::e2e_06_cancel_terminates_a_running_process`
là một test **có sẵn từ baseline và nhạy cảm môi trường** (đã ghi nhận từ Phase 6):
nó phụ thuộc việc `powershell Start-Sleep` chạy đủ lâu trong sandbox của môi
trường này. Ở lần chạy `cargo test --workspace` đầu tiên nó fail; ở lần
`--no-fail-fast` sau đó toàn bộ target `g04_e2e` PASS (10/10). Phase 7 **không
sửa** bất kỳ tệp `wind-runtime/tests` nào, nên đây không phải hồi quy do Phase 7.
Mọi test router và các phase trước đều PASS.

## 5. Tiêu chí hoàn thành toàn bộ (wind_agnet_v2.md §10)

| # | Tiêu chí | Trạng thái | Bằng chứng |
|---|---|---|---|
| 1 | Wind dùng router service riêng qua một request logic theo dõi lại được | ✅ | `apps/cli/tests/router_cli_integration.rs`; `RouterModelPort::attach`; S8 |
| 2 | Router tự đổi key độc lập, chờ cooldown, retry trong ngân sách | ✅ | S1, S2a/b, S3, S5a; `router_dispatch_wait`, `router_quota_pool` |
| 3 | Quota Google quản lý theo nhóm khai báo | ✅ | S2b; `CredentialConfig.quota_group`; docs cấu hình §4 |
| 4 | Restart giữ request đang chờ + xử lý minh bạch attempt chưa rõ | ✅ | S7 (3 test); multiprocess M2; `router_persistence_and_recovery` |
| 5 | Không trộn stream, không tự thực thi tool, không vượt quyền paid | ✅ | S5b, S6, S10; router crate không có tool executor |
| 6 | Deadline bao queue/chờ/retry, phân loại timeout rõ | ✅ | `router_stream_timeouts` (6 loại); S1/S3 timing |
| 7 | CLI hỗ trợ trạng thái, reconnect, cancel | ✅ | `wind router status/health/requests/request/cancel`; `router_cli_integration.rs` |
| 8 | Test đa process và kiểm thử lỗi đạt | ✅ | 3 test multiprocess + 19 test 12 kịch bản |
| 9 | Tài liệu cấu hình, migration, vận hành, rollback đầy đủ | ✅ | `router_configuration.md`, `router_migration_and_rollback.md` |

## 6. Bất biến được giữ (ADR-017 §6)

- **ROUTER-01** một logical request → đúng một committed outcome (S9, M3).
- **ROUTER-02** chỉ service sở hữu retry; client không retry (S5a, S8, M2).
- **ROUTER-03** client không giữ credential/secret (toàn bộ suite HTTP; attempt
  log chỉ có `credential_ref`).
- **ROUTER-04** client không nâng quyền paid (S10 fail-closed).
- **ROUTER-05** reconnect không tạo attempt mới (S8, M2, `router_contract`).
- **ROUTER-06** lỗi sau commitment terminal, không stitch (S5b, S6, M2).
- **ROUTER-07** cancel hiệu lực khi queued/waiting/streaming (S9).
- **ROUTER-08** restart không tạo hai kết quả cuối (S7, M2, `router_persistence_and_recovery`).
- **ROUTER-09** chờ quota không tiêu attempt budget (S3).
- **ROUTER-10** deadline bắt đầu khi nhận, không reset khi retry (S1, timeouts).

## 7. Cách tái lập

```powershell
cargo test -p wind-router
cargo test --workspace --no-fail-fast
cargo clippy --workspace --all-targets -- -D warnings
```

Riêng Phase 7:

```powershell
cargo test -p wind-router --test router_phase7_integration
cargo test -p wind-router --test router_phase7_multiprocess
```

## 8. Giới hạn còn lại

- Phạm vi là **một router instance** (SQLite single-writer); "zero-downtime" là
  request sống qua restart + client reconnect, không phải active-active. Mở rộng
  đa instance + store dùng chung nằm ngoài ADR-017.
- Binary `wind-router` vẫn mặc định backend scripted offline khi **không** có
  `WIND_ROUTER_CONFIG`; production nạp provider thật + credential pool qua file
  JSON (tài liệu cấu hình §4.4, `production.rs`).
- Live smoke cần credential thật nên không chạy trong CI; bằng chứng gần nhất
  nằm ở `evidence/router-live-smoke/`.
- `g04_e2e::e2e_06_*` vẫn nhạy cảm môi trường như đã ghi ở §4 (không thuộc Phase 7).

## 9. Hardening sau nghiệm thu (2026-09-17)

Tám lỗ hổng được đóng sau Phase 7 (bảng đầy đủ:
[router-phase-gate-ledger.md](../router-phase-gate-ledger.md) §2):

1. Live smoke/benchmark có harness + runbook + evidence thật (8/8 PASS).
2. Production composition `WIND_ROUTER_CONFIG` (provider thật + pool + access).
3. Retention/prune terminal requests (tuổi + số lượng).
4. Bind non-loopback thiếu token bị từ chối (fail-closed).
5. Worker bị bỏ rơi giữ slot đến khi thoát (hard bound concurrency).
6. ADR-017 §8 cập nhật theo trạng thái sau Phase 7.
7. Báo cáo P01/P02 + ledger gate + archive kế hoạch cũ.
8. `GET /v1/meta`, header `x-wind-router-api` (426), `GET /metrics`.
