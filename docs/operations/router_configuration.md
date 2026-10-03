# Router service — Cấu hình

Tài liệu này mô tả cấu hình của **standalone model router service**
(`services/router/wind-router`, ADR-017) và của **Wind client** nói chuyện với nó. Router
sở hữu vòng đời *logical request* (queue, chọn key, quota, retry/fallback,
deadline, persistence, recovery); Wind chỉ gửi request và theo dõi tiến độ.

Nguồn: [ADR-017](../adr/ADR-017-standalone-router-service-and-request-lifecycle.md),
[router-contract](../architecture/router-contract.md), [ADR-018](../adr/ADR-018-target-v1-baseline.md).

## 1. Nguyên tắc bắt buộc

- **Secret không bao giờ đi qua Wind.** Credential resolver chỉ nằm phía router;
  client chỉ biết `model_id`/`provider_id` và nhận sự kiện đã redacted.
- **Fail-closed cost policy.** Mặc định `FreeOnly`; model paid chỉ dispatch khi có
  authorization `(provider, model)` tường minh. Client **không thể** nâng quyền
  paid bằng bất kỳ trường nào trong payload (ROUTER-04).
- **Một tầng sở hữu retry.** Chỉ router service retry/fallback. Client chỉ
  reconnect (`request_id` + `after_seq`) và gửi cancel.
- **Không fallback ngầm sang gateway in-process.** Khi đã cấu hình router, agent
  chỉ đi router; service lỗi thì báo lỗi rõ, không tự tạo request trùng.

## 2. Biến môi trường của service

Service là `wind-router.exe`; đọc cấu hình từ process environment.

| Biến | Mặc định | Ý nghĩa |
|---|---|---|
| `WIND_ROUTER_ADDR` | `127.0.0.1:8099` | Địa chỉ bind `host:port`. Mặc định loopback. |
| `WIND_ROUTER_TOKEN` | *(rỗng)* | Token local. Rỗng = không xác thực; **chỉ chấp nhận khi bind loopback** (fail-closed: bind non-loopback mà thiếu token thì service từ chối khởi động). |
| `WIND_ROUTER_DB` | `.wind/router.db` | Đường dẫn SQLite (WAL). Thư mục cha được tạo tự động. |
| `WIND_ROUTER_BUDGET_DB` | `<stem của WIND_ROUTER_DB>.budget.db` | Đường dẫn budget journal — trần chi phí dùng chung. Thứ tự thật: `budget.shared_ledger_path` trong file config → biến này → `<stem>.budget.db` (`production.rs:595-608`). Không set thì journal tự có file riêng. |
| `WIND_ROUTER_CONFIG` | *(rỗng)* | Đường dẫn JSON cấu hình production (provider thật + credential pool + access policy + timeout/dispatch/retention). Không đặt = backend scripted offline. |
| `WIND_ROUTER_SCENARIO` | `text-basic` | Backend offline deterministic (smoke/test); chỉ dùng khi không có `WIND_ROUTER_CONFIG`. |

Chạy:

```powershell
$env:WIND_ROUTER_ADDR="127.0.0.1:8099"
$env:WIND_ROUTER_TOKEN="local-secret"
$env:WIND_ROUTER_DB=".wind/router.db"
$env:WIND_ROUTER_CONFIG=".wind/router.json"   # production; bỏ trống để chạy scripted
cargo run -p wind-router
```

Ghi chú triển khai:

- **Loopback và token.** Bind mặc định là loopback. Khi chạy container, cấu hình
  địa chỉ và credential riêng; **không mở service ra mạng mặc định**. Khi đặt
  token, mọi request `/v1/*` và `/metrics` phải gửi `Authorization: Bearer
  <token>` (hoặc header `x-wind-router-token`). `/health/live` và `/health/ready`
  không cần token. Bind non-loopback không token bị **từ chối khởi động**
  (`validate_bind_security`).
- **Không đặt `WIND_ROUTER_DB` trên filesystem chia sẻ/không ổn định.** Store là
  SQLite một-writer; nhiều router cùng mở một DB có thể `database is locked`.
- **`WIND_ROUTER_TOKEN` ưu tiên hơn `service.token` trong file config.**
- **Provider health thuộc router.** Service mở store SQLite riêng
  `<thư-mục-WIND_ROUTER_DB>/provider_health.db` và là writer duy nhất khi
  router-backed (WA01 B05); runtime Wind không mở store health cạnh tranh ở
  chế độ này. Store không mở được thì service chạy health tạm trong process,
  không chặn khởi động.
- **Backend scripted offline** chỉ dành cho smoke/test; production nạp provider
  thật + credential pool qua `WIND_ROUTER_CONFIG` (mục 4.4).

## 3. Biến môi trường của Wind client

Composition root của Wind (`resolve_router_endpoint`) đọc:

| Biến | Ý nghĩa |
|---|---|
| `WIND_ROUTER_URL` | Base URL đầy đủ, ví dụ `http://127.0.0.1:8099`. **Ưu tiên cao nhất.** |
| `WIND_ROUTER_ADDR` | `host:port`, được mở rộng thành `http://host:port`. Dùng khi không có `WIND_ROUTER_URL`. |
| `WIND_ROUTER_TOKEN` | Token local gửi kèm mọi request `/v1/*`. |

CLI `wind router …` nhận `--url`/`--token` và ghi đè env. Trong ứng dụng nhúng,
`RuntimeOptions::{router_url, router_token}` ghi đè cả env.

Hai flag này khai ở lệnh **cha** `wind router`, nên phải đặt **trước** subcommand.
Đặt sau sẽ bị clap từ chối:

```powershell
wind router --url http://127.0.0.1:8099 --token local-secret status   # đúng
wind router status --url http://127.0.0.1:8099                        # sai: exit 2,
                                                                       # "unexpected argument '--url' found"
```

Còn khi dùng env thì không cần flag:

```powershell
$env:WIND_ROUTER_URL="http://127.0.0.1:8099"
$env:WIND_ROUTER_TOKEN="local-secret"
wind router status
```

Nếu không có `WIND_ROUTER_URL`/`WIND_ROUTER_ADDR`, Wind dùng gateway in-process
(đường legacy để đối chiếu). Đây là lựa chọn *cấu hình*, không phải fallback ngầm
khi service lỗi.

## 4. Credential pool và quota group

Pool là tài nguyên dùng chung của service: nhiều key được chọn theo quota group,
priority và concurrency; cooldown theo key **và** group; probe half-open có lease.
Cấu hình pool là `Vec<CredentialConfig>` + một `QuotaPolicy`, được gắn vào service
qua `RouterService::with_pool` (composition của service; xem ví dụ §4.4).

### 4.1 `CredentialConfig`

| Trường | Kiểu | Ý nghĩa |
|---|---|---|
| `credential_id` | string | ID ổn định dùng trong event/attempt/audit (ví dụ `cred_kira_01`). |
| `secret_ref` | string | **Tham chiếu** secret (`env://NAME`, `secret://name` hoặc tên). Không bao giờ là giá trị. |
| `provider_id` | string | `kira`, `google`, `openrouter`, `scripted`, … |
| `quota_group` | string | Phạm vi quota chia sẻ (xem §4.2). |
| `priority` | u32 | Số nhỏ = ưu tiên cao. Cùng priority → round-robin (least-in-flight). |
| `concurrency_limit` | u32 | Số request đồng thời tối đa giữ key này. |
| `allowed_models` | `Vec<String>` | Allow-list model (glob `*`/`?`). Rỗng = mọi model. |
| `enabled` | bool | Bật/tắt key. |

Constructor tiện dụng: `CredentialConfig::new(id, secret_ref, provider, group)`
với `priority = 0`, `concurrency_limit = 1`, `enabled = true`, mọi model.

### 4.2 Quota group

`quota_group` quyết định phạm vi cooldown:

- **Cùng group** (ví dụ nhiều key cùng một GCP project): một key bị `429` sẽ
  **cool toàn group**; sibling không được thử trước `next_eligible_at`.
- **Group độc lập** (ví dụ mỗi key KiraAI/OpenRouter một tài khoản riêng): lỗi
  một key **không** khóa key khác; sibling độc lập được dùng ngay.

Limit của group = tổng `concurrency_limit` của các key enabled trong group.

> **Google:** phải khai báo group theo project/phạm vi giới hạn thực tế
> (ví dụ `gcp:project_a`). **Không** mặc định mọi Google key dùng chung một quota.
> Hai key cùng project → cùng group; hai project khác nhau → hai group khác nhau.

### 4.3 `QuotaPolicy`

| Trường | Mặc định | Ý nghĩa |
|---|---|---|
| `default_rate_limit_cooldown_ms` | `30000` | Cooldown khi `429` không có `Retry-After`. |
| `max_rate_limit_cooldown_ms` | `300000` | Trần áp cho `Retry-After` (hint luôn được tôn trọng, không rút ngắn để thử sớm). |
| `auth_quarantine_ms` | `300000` | Thời gian cách ly key sau `401/403`; `0` = cách ly đến khi operator gỡ. |
| `probe_lease_ms` | `30000` | Lease của probe half-open; probe treo/restart tự thu hồi sau hạn. |

Hành vi kèm theo:

- **Auth isolation:** `401/403` chỉ quarantine **key lỗi**; provider và các key
  cùng provider vẫn dùng được. Gỡ sớm bằng `CredentialPool::clear_quarantine`.
- **Chờ không tiêu attempt budget:** khi pool bận/cooldown, request chuyển
  `WaitingRetry` với `next_eligible_at_utc`, **không** mở physical attempt
  (ROUTER-09); hết cooldown tự resume trong deadline.
- **Audit không secret:** chỉ `credential_id`, `quota_group`, `provider_id` và
  action (`selected`/`probe_selected`/`released`/`rate_limited`/
  `auth_quarantined`/`recovered`) đi vào audit.

### 4.4 Cấu hình pool và provider (file production)

Production nạp cấu hình qua `WIND_ROUTER_CONFIG` (JSON). Secret chỉ là tham
chiếu `env://…`; giá trị được resolve phía service.

Dưới đây là **ví dụ minh hoạ đủ mọi trường** (hai credential, có
`fallback_models` và `authorized_paid_models`) — không phải nội dung của một file
nào trong repo. File cấu hình chạy được duy nhất trong repo là
`fixtures/router_live_smoke/router.json`, và nó **khác**: một provider
`openrouter`, một credential, không có `fallback_models`, và
`first_meaningful_event_timeout_ms` = 120000 (không phải 45000),
`max_transport_slots` = 2 (không phải 8). Cần một file để chạy thì dùng fixture
đó; cần xem hết trường thì dùng khối dưới.

```json
{
  "service": {
    "retention": { "terminal_retention_ms": 2592000000, "max_terminal_requests": 50000, "prune_interval_ms": 3600000 },
    "timeouts": { "attempt_timeout_ms": 360000, "first_meaningful_event_timeout_ms": 45000, "stream_idle_timeout_ms": 30000 },
    "dispatch": { "max_total_attempts": 5, "max_attempts_per_key": 3, "max_transport_slots": 8, "max_pending_requests": 256 }
  },
  "providers": [
    {
      "id": "kira-main",
      "provider": "kira",
      "protocol": "openrouter",
      "endpoint": "https://kiraai.vn/api/v1",
      "credential_ref": "env://KIRA_KEY_01",
      "model": "kira/glm-5.3-free",
      "fallback_models": ["kira/deepseek-v4-flash-free"]
    }
  ],
  "credentials": [
    { "credential_id": "cred_kira_01", "secret_ref": "env://KIRA_KEY_01", "provider_id": "kira", "quota_group": "kira:acct_01", "concurrency_limit": 2 },
    { "credential_id": "cred_kira_02", "secret_ref": "env://KIRA_KEY_02", "provider_id": "kira", "quota_group": "kira:acct_02", "priority": 1, "concurrency_limit": 2 }
  ],
  "quota": { "default_rate_limit_cooldown_ms": 30000, "max_rate_limit_cooldown_ms": 300000, "auth_quarantine_ms": 300000, "probe_lease_ms": 30000 },
  "access": { "mode": "free_only", "unknown_model_policy": "deny", "pricing_ttl_ms": 604800000, "authorized_paid_models": [] }
}
```

Ghi chú:

- Mỗi credential có gateway riêng với `credential_ref` của key đó, nên pool
  selection thực sự đổi key. Gateway dưới router chỉ mở **đúng một physical
  attempt** (`retry_max_attempts = 1`, `fallback_enabled = false`); retry/fallback
  thuộc `service.dispatch.*` của router (ADR-017 §3.5(4), ADR-018 §3.1). Cấu
  hình `gateway.retry_*`/`gateway.fallback_enabled` bị validate từ chối thay vì
  bỏ qua im lặng.
- `access.mode` chỉ nhận `free_only` / `authorized_paid_fallback`;
  `unknown_model_policy` chỉ nhận `deny` (fail-closed). Model paid chỉ dispatch
  khi có `authorized_paid_models` tường minh.
- Validate khi khởi động: provider/model rỗng, protocol lạ, credential trỏ tới
  provider không khai báo, `credential_id` trùng, mode lạ → service từ chối chạy.
- `secret_ref` (`env://…`, `secret://…`) được resolve **phía service** qua
  credential resolver; giá trị không bao giờ vào payload, event, log hay attempt row.

## 5. Timeout profile và dispatch policy

Hai nhóm knob tinh chỉnh hành vi service (`with_timeout_profile`,
`with_dispatch_policy`). Mọi giá trị `Copy`, mặc định an toàn cho production.

### 5.1 `TimeoutProfile` (Phase 5)

| Trường | Mặc định | Ý nghĩa |
|---|---|---|
| `attempt_timeout_ms` | `360000` | Trần một physical attempt (luôn bị chặn bởi deadline logical). |
| `first_meaningful_event_timeout_ms` | `45000` | Chờ **output nhìn thấy** đầu tiên (text hoặc tool call). Xem ghi chú bên dưới. |
| `stream_idle_timeout_ms` | `30000` | Khoảng lặng tối đa giữa hai chunk **bất kỳ**, kể cả reasoning. |
| `transport_cleanup_grace_ms` | `4000` | Thời gian dừng worker và thu hồi slot sau timeout. |
| `min_viable_attempt_budget_ms` | `500` | Không mở attempt nếu còn ít hơn mức này trước deadline. |

**Tên key và `alias` (G2.4).** Tên trong JSON là hợp đồng wire: nó được bốn nơi
ngoài crate `wind-router` viết ra, trong đó có chính harness benchmark
(`benchmark_runs/harness/wind_harbor/wind_agent.py:378`). Vì vậy field Rust tên
`first_visible_output_timeout_ms` nhưng serialize/deserialize bằng
`#[serde(rename = "first_meaningful_event_timeout_ms", alias = "first_visible_output_timeout_ms")]`
(`production/schema.rs:94-95`). **Cả hai cách viết đều hợp lệ**; còn mọi tên khác thì
bị `deny_unknown_fields` chặn. Đổi tên key trong file cấu hình của bạn thì được,
nhưng đừng đổi nó trong code.

**Sau G2.4, `45000` là một con số có hiệu lực với model reasoning.** Trước đây
`ReasoningDelta` được tính là "hữu ích", nên một model chỉ suy nghĩ sẽ không bao giờ
chạm ngưỡng này. Nay first-token chỉ nhìn output nhìn thấy, còn
`stream_idle_timeout_ms` mới là ngưỡng mà reasoning vẫn đẩy được. Một model
reasoning cần hơn 45 s trước token nhìn thấy đầu tiên sẽ bị giết.

Mặc định lấy từ `impl Default for TimeoutProfile` (`timeout.rs:132-141`). **Không có
hàm dựng sẵn `TimeoutProfile::reasoning()`** — muốn siết timeout cho model suy
luận thì truyền `with_timeout_profile` (`router.rs:249`) với profile tự dựng. Hai
con số `120000` / `60000` từng xuất hiện trong bản sửa đợi này chỉ là giá trị của
`fixtures/router_live_smoke/router.json`, không phải preset trong code.

Request/task deadline: `RequestBudget::time_budget_ms` (deadline logical, bắt đầu
khi service nhận và **không reset** khi retry — ROUTER-10) và
`task_deadline_ms` (từ Wind, chặn cả task); deadline hiệu lực là giá trị sớm hơn.
Timeout luôn trả về loại cụ thể kèm telemetry, và timeout local **không** làm hỏng
health của provider/credential. Sáu chuỗi đó đi ra ngoài ở **hai** chỗ, và cả hai đều
là hợp đồng quan sát — đổi một chuỗi là đổi cả alert cũ:

- nhãn metrics `wind_router_timeouts_total{kind="…"}` lấy từ `TimeoutKind::as_str()`
  (`timeout.rs:84-93`, dùng ở `metrics.rs:168`);
- `details_safe["router_timeout"]` (`timeout.rs:455`, chèn ở `:489`) — trường `kind`
  serialize bằng `#[serde(rename_all = "snake_case")]`, cho **đúng cùng sáu chuỗi**.

| `TimeoutKind` | chuỗi ngoài wire |
|---|---|
| `QueueTimeout` | `queue_timeout` |
| `QuotaWaitTimeout` | `quota_wait_timeout` |
| `FirstVisibleOutputTimeout` | `first_visible_output_timeout` |
| `StreamIdleTimeout` | `stream_idle_timeout` |
| `AttemptDurationTimeout` | `attempt_duration_timeout` |
| `LogicalDeadlineExceeded` | `logical_deadline_exceeded` |

Sau G2.4 chuỗi thứ ba đổi từ `first_meaningful_event_timeout` sang
`first_visible_output_timeout`; nó là **chuỗi quan sát**, khác hẳn key cấu hình
`first_meaningful_event_timeout_ms` ở §5.1 — cái sau được giữ nguyên có chủ đích.

### 5.2 `DispatchPolicy` (Phase 4)

| Trường | Mặc định | Ý nghĩa |
|---|---|---|
| `max_total_attempts` | `5` | Trần tổng physical attempt cho một logical request. |
| `max_attempts_per_key` | `3` | Trần attempt trên một key (key "đốt" bị loại khỏi selection). |
| `alternate_stream_on_transient` | `false` | Với protocol `openrouter`, sau lỗi transient có HTTP status trước commitment, luân phiên SSE và JSON buffered trên cùng model. Giữ nguyên nội dung request; vẫn chịu trần attempt và deadline. |
| `retry` (`RetryPolicy`) | `max 3 / base 200ms / max 5000ms` | Backoff + jitter cho lỗi transient; `Retry-After` là floor. |
| `max_transport_slots` | `8` | Số worker transport chạy đồng thời qua fair gate. |
| `max_pending_requests` | `256` | Trần hàng đợi; vượt trần `POST` trả `503 queue_full`. |

Fair gate chia turn theo `session_id` (round-robin) nên một task/session không
chiếm hết key; "đang chờ" tách khỏi "đang chạy" (slot transport chỉ giữ khi worker
provider thực sự chạy).

**Worker bị bỏ rơi (abandoned).** Sau `transport_cleanup_grace_ms`, nếu worker
vẫn không dừng, request được kết thúc ngay với timeout có kiểu, nhưng worker
**giữ nguyên transport slot và credential lease** cho tới khi thực sự thoát.
Nhờ vậy trần concurrency vật lý không bị vượt kể cả khi provider treo; một worker
treo vĩnh viễn chỉ được giải phóng bằng restart service. `GET /metrics` phơi bày
`wind_router_abandoned_workers` / `wind_router_abandoned_workers_total`.

### 5.3 Retention và prune

`service.retention` (hoặc mặc định 30 ngày / 50.000 request terminal):

| Trường | Mặc định | Ý nghĩa |
|---|---|---|
| `terminal_retention_ms` | `2592000000` (30 ngày) | Xoá request terminal cũ hơn ngưỡng. |
| `max_terminal_requests` | `50000` | Giữ tối đa N request terminal mới nhất. |
| `prune_interval_ms` | `3600000` | Chu kỳ prune định kỳ của binary. |

- Prune chạy lúc khởi động, định kỳ, và theo yêu cầu (`wind router prune`).
- **Chỉ request terminal** (kèm attempts/events của nó) bị xoá; request đang
  chờ/đang chạy không bao giờ bị prune.
- Muốn giữ vĩnh viễn: đặt hai ngưỡng rất lớn (không có cờ tắt riêng).
- **Kiểm soát truy cập dữ liệu:** HTTP chỉ đọc/ghi qua `/v1/*` + `/metrics` sau
  token gate; DB là file cục bộ, bảo vệ bằng ACL của OS (không đặt trên
  filesystem chia sẻ). Attempt log chỉ chứa `credential_ref`, không chứa secret
  hay nội dung reasoning.

## 6. Health check và giám sát

| Endpoint | Ý nghĩa |
|---|---|
| `GET /health/live` | Liveness: process còn phản hồi. |
| `GET /health/ready` | Readiness: durable store truy cập được (sẵn sàng nhận request). Trả `503 store_unavailable` khi store lỗi; payload kèm `version` + `api_version`. |
| `GET /v1/meta` | Version handshake: `api_version`, `service_version` (cần token như mọi `/v1/*`). |
| `GET /metrics` | Prometheus text: counters (`wind_router_requests_total`, `wind_router_attempts_total`, `wind_router_timeouts_total{kind=…}`, `wind_router_abandoned_workers_total`) + gauges (`wind_router_transport_in_flight`, `…_waiters`, `…_capacity`, `wind_router_active_requests`). Cần token khi service có token. |
| `POST /v1/admin/prune` | Chạy retention prune (chỉ terminal); trả `{"deleted_requests": N}`, `409 retention_disabled` nếu không có policy. |

Client gửi header `x-wind-router-api: 1`; service trả `426 Upgrade Required` khi
version lệch (trước cả kiểm tra token), nên lỗi version skew có thông báo rõ.

```powershell
wind router status                 # liveness + readiness + api/service version
wind router health                 # alias
wind router requests --limit 50    # request gần đây, mới nhất trước
wind router request <request_id>   # state, attempts, lỗi redacted
wind router cancel <request_id>    # cancel idempotent
wind router meta                   # api_version + service_version
wind router metrics                # Prometheus text
wind router prune                  # retention prune terminal requests
```

Định kỳ kiểm tra `/health/ready`; nếu không ready, **không** xóa DB hay restart
mù — kiểm tra ổ đĩa/khoá file trước.

## 7. Kiểm chứng (test)

- `services/router/wind-router/tests/router_phase7_integration.rs` — 12 kịch bản bắt buộc,
  gồm quota group độc lập/chung, auth isolation, cancel, paid fail-closed, store
  write failure, transport không dừng (worker giữ slot đến khi thoát).
- `services/router/wind-router/tests/router_quota_pool.rs` — 7 bước chọn key, cooldown
  group, probe lease, concurrency, audit sạch secret.
- `services/router/wind-router/tests/router_phase7_multiprocess.rs` — nhiều client đồng
  thời, kill/restart router thật.
- `services/router/wind-router/tests/router_contract.rs` — local token gate, SSE
  reconnect, version handshake/`426`, metrics counters.
- `services/router/wind-router/tests/router_production_config.rs` — nạp `WIND_ROUTER_CONFIG`,
  pool selection theo priority, validate fail-closed.
- `services/router/wind-router/tests/router_retention.rs` — prune theo tuổi/số lượng, giữ
  request đang hoạt động.
- `services/router/wind-router/tests/router_live_smoke.rs` — live smoke có credential
  (ignored trong CI; xem [router_live_smoke.md](router_live_smoke.md)).

## 8. Tham chiếu

- [router_migration_and_rollback.md](router_migration_and_rollback.md)
- [router_live_smoke.md](router_live_smoke.md)
- [ADR-017](../adr/ADR-017-standalone-router-service-and-request-lifecycle.md)
- [ADR-015](../adr/ADR-015-provider-reliability-routing.md),
  [ADR-016](../adr/ADR-016-model-cost-access-policy.md)
- `services/router/wind-router/README.md`
