# P03 — Credential Pool và điều phối quota (Phase 3)

Trạng thái: **đã triển khai và nghiệm thu**. Phạm vi: `crates/wind-router`.
Nguồn: [wind_agnet_v2.md §5](../../../wind_agnet_v2.md), [ADR-017 §3.4](../../adr/ADR-017-standalone-router-service-and-request-lifecycle.md),
[.tasks/phase3_task.md](../../../.tasks/phase3_task.md).

Phase 3 biến nhiều API key thành **tài nguyên dùng chung** của router service:
chọn key theo quota group / priority / concurrency, cooldown độc lập hay dùng
chung, cách ly key lỗi auth, và lease thăm dò half-open không bị kẹt qua crash
hoặc restart.

## 1. Bề mặt module

| Tệp | Trách nhiệm |
|---|---|
| `src/pool.rs` | `CredentialConfig`, `CredentialPool`, quota group, cooldown, concurrency, probe lease, audit, thuật toán chọn 7 bước |
| `src/router.rs` | `RouterService::with_pool`, runner quota-gated (`acquire_credential`), phản hồi lỗi về pool, `RouterBackend::run_with_credential` |
| `src/state.rs` | `wait_for_quota` (`Queued\|Running -> WaitingRetry`), `quota_scope`, `begin_run_scoped` (ghi `credential_id` vào attempt) |
| `src/persistence.rs` | `wait_for_quota` (durable `next_eligible_at_utc`, không mở attempt), `begin_run(credential_ref)` |
| `src/protocol.rs` | `RequestStatusResponse.next_eligible_at_utc` để client/CLI thấy thời điểm thử lại |

`pool` là một `Arc`-shared, `Mutex`-guarded; `CredentialLease` là RAII guard giải
phóng slot khi drop (kể cả khi runner lỗi/panic).

## 2. Cấu hình credential

```rust
pub struct CredentialConfig {
    pub credential_id: String,       // "cred_kira_01" — định danh duy nhất
    pub secret_ref: String,          // "env://KIRA_API_KEY_1" — tham chiếu, KHÔNG phải secret
    pub provider_id: String,         // "kira" | "google" | "openrouter" | "scripted"
    pub quota_group: String,         // "kira:key_01" | "gcp:project_a"
    pub priority: u32,               // số nhỏ = ưu tiên cao
    pub concurrency_limit: u32,      // request đồng thời tối đa trên key
    pub allowed_models: Vec<String>, // glob `*`/`?`; rỗng = mọi model
    pub enabled: bool,
}
```

`QuotaPolicy` (mặc định): `default_rate_limit_cooldown_ms = 30_000`,
`max_rate_limit_cooldown_ms = 300_000`, `auth_quarantine_ms = 300_000`,
`probe_lease_ms = 30_000`. `auth_quarantine_ms = 0` nghĩa là cách ly vĩnh viễn
cho tới khi operator gọi `clear_quarantine`.

## 3. Thuật toán chọn route & credential (7 bước)

`CredentialPool::acquire(model_id, provider_id, now) -> AcquireOutcome`:

1. **Lọc quyền truy cập:** `enabled`, khớp `provider_id` (nếu request chỉ định),
   và `model_allowed(allowed_models, model_id)` (glob `*`/`?`, rỗng = mọi model).
2. **Loại key cách ly:** `quarantined_auth_failure` còn hiệu lực bị bỏ; hết hạn
   thì tự xóa.
3. **Loại cooldown:** key hoặc quota group còn `now < cooldown_until_utc` bị bỏ;
   ghi lại `next_eligible_at_utc` nhỏ nhất.
4. **Kiểm tra concurrency:** `active_in_flight < concurrency_limit` của key và
   của group (group limit = tổng limit các key enabled trong group).
5. **Ưu tiên:** sắp theo `priority` tăng dần.
6. **Cân bằng:** trong cùng priority + cùng mức in-flight, chọn round-robin qua
   cursor `AtomicU64` (least-in-flight trước).
7. **Không khả dụng:** trả `AcquireOutcome::Wait { next_eligible_at_utc, reason }`
   (`Cooldown`/`ProbeLease`/`Concurrency`), hoặc `Unavailable { PoolError }`
   (`NoEligibleCredential` khi không key nào khớp constraint). Khi hết ngân sách
   chờ, runner trả lỗi cụ thể `RateLimitExhausted`.

Kết quả thành công là một `CredentialLease` giữ `credential_id`, `quota_group`,
cờ `probe`. Runner dùng trước khi mở attempt:

```text
acquire -> Acquired(lease)  -> begin_run_scoped(credential_id) -> dispatch
        -> Wait(next,...)   -> wait_for_quota -> WaitingRetry -> ngủ tới next
                            -> activate_ready -> Queued -> acquire lại
        -> Unavailable      -> finish_failure(specific error)
```

Chờ quota **không mở attempt** nên không tiêu hao attempt budget (ROUTER-09) và
được lưu bền vững qua `next_eligible_at_utc` (ROUTER-10: deadline không reset).

## 4. Quota group — Google, KiraAI, OpenRouter

- **Google / multi-project:** các key cùng `quota_group` (cùng project GCP)
  nhận **chung** cooldown. `record_rate_limit` đặt `cooldown_until_utc` cho cả
  key lẫn group, nên key B cùng project cũng bị coi là cooling trước
  `Retry-After`. Key ở project khác (`gcp:project_b`) không bị ảnh hưởng.
- **KiraAI / OpenRouter:** mặc định mỗi key một nhóm riêng (`kira:key_01`,
  `openrouter:acct_2`); nếu operator gán cùng group thì chúng chia sẻ cooldown.
- **Auth isolation:** 401/403 chỉ cách ly key đó (`record_auth_failure`), không
  đụng tới group hay provider; key anh em vẫn phục vụ.
- **Bảo mật:** chỉ `credential_id` + `quota_group` xuất hiện trong audit, attempt
  và log. `secret_ref` và giá trị secret không bao giờ đi vào các bề mặt này.

## 5. Half-open probe lease

Khi key/group vừa hết cooldown, `acquire` chỉ cấp **một** lease thăm dò
(`is_probe() == true`) và đặt `probe_lease_expires_at_utc = now + probe_lease_ms`
cho cả key lẫn group. Các request khác nhận `Wait { reason: ProbeLease,
next_eligible_at_utc: <expiry> }`.

- Probe thành công (`record_success`) → xóa cooldown + `recovering`.
- Probe lỗi rate-limit → gia hạn cooldown; probe lỗi auth → cách ly.
- Probe bị crash (lease không được drop) hoặc router restart → lần `acquire` sau
  thời điểm hết hạn sẽ **thu hồi** slot cũ (giảm in-flight đúng một lần) và cấp
  probe mới. Nhờ đó probe không kẹt vĩnh viễn.

## 6. Audit trail

`CredentialPool::audit_events()` là log append-only gồm
`credential_id`, `quota_group`, `provider_id`, `action`
(`selected`/`probe_selected`/`released`/`rate_limited`/`auth_quarantined`/`recovered`),
`at_utc`. Attempt row lưu `credential_ref = credential_id`. Không có secret,
`Authorization`, `Bearer` hay `sk-` trong cả hai.

## 7. Bộ test bắt buộc (`tests/router_quota_pool.rs`)

| # | Kịch bản | Test |
|---|---|---|
| 1 | 429 đổi key độc lập | `rate_limited_key_switches_to_an_independent_key` |
| 2 | Cùng quota group nhận chung cooldown | `shared_quota_group_receives_a_common_cooldown` |
| 3 | Tất cả key cooldown → WaitingRetry → tự resume | `all_keys_cooling_wait_then_resume_successfully` |
| 4 | Lỗi auth cách ly key, provider không sập | `auth_failure_quarantines_one_key_and_uses_another` |
| 5 | Giới hạn concurrency (pool + service 3 request) | `concurrency_limit_parks_the_third_request_until_a_slot_frees`, `concurrent_requests_never_exceed_the_key_limit` |
| 6 | Half-open probe lease single-flight + tự thu hồi | `probe_lease_is_single_flight_and_auto_revokes` |
| 7 | Audit trail không lộ secret | `audit_trail_exposes_only_credential_id` |
| + | Hết ngân sách chờ → `RateLimitExhausted` | `no_budget_for_cooldown_reports_rate_limit_exhausted` |

Kết quả (môi trường Windows, toolchain ghim theo `rust-toolchain.toml`):

```text
cargo test -p wind-router
  src/lib.rs unittests ................. 7 passed  (gồm 3 unit test pool)
  tests/router_contract.rs ............. 8 passed  (Phase 1)
  tests/router_persistence_and_recovery 11 passed  (Phase 2)
  tests/router_quota_pool.rs ........... 9 passed  (Phase 3)

cargo test -p wind-model ............... 150 passed (90+23+11+2+20+4)
cargo test -p wind-architecture-tests .. all passed
cargo clippy -p wind-router --all-targets -- -D warnings   -> không cảnh báo
cargo build --workspace ................ thành công
```

## 8. Bất biến được giữ

- ROUTER-01/08: một logical request một kết quả cuối; restart không tạo kết quả
  thứ hai (t3 dùng SQLite file-backed).
- ROUTER-03: pool không resolve secret; không rò secret ra audit/attempt/log.
- ROUTER-07: cancel/expire có hiệu lực cả khi đang chờ quota (kiểm tra terminal
  mỗi vòng lặp chờ; deadline chặn chờ vô hạn).
- ROUTER-09: chờ quota mở `WaitingRetry` (không attempt).
- ROUTER-10: deadline tính từ lúc nhận request, không reset khi chờ/retry.

## 9. Giới hạn & chuyển tiếp Phase 4

- Health/cooldown của pool là **in-memory** cho một router instance; trạng thái
  chờ ở mức request (`next_eligible_at_utc`) mới bền vững qua SQLite. Phase 4/7
  có thể persist pool state nếu cần nhiều instance.
- Dispatcher hiện retry **trước dispatch** theo cooldown/concurrency. Retry sau
  lỗi mạng/5xx trong ngân sách, fairness giữa session và giới hạn queue là phạm
  vi Phase 4 (wait-based routing).
- `main.rs` vẫn dùng backend scripted offline; Phase 6 nối cấu hình operator /
  credential resolver thật vào pool.
