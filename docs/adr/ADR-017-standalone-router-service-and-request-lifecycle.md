# ADR-017 — Standalone Model Router Service và tách rời Request / Task Lifecycle

- Trạng thái: **accepted** (Phase 0 → Phase 7)
- Owner: model router service (request lifecycle) + Wind agent (task lifecycle)
- Ngày: 2026-09-17
- Giai đoạn sử dụng: Phase 1 trở đi (contract chốt tại Phase 0)
- Nguồn: [ADR-008](ADR-008-stream-commitment-and-budget.md), [ADR-015](ADR-015-provider-reliability-routing.md), [ADR-016](ADR-016-model-cost-access-policy.md), baseline [`c52c797`](https://github.com/WindFaculty/Wind_Agent/commit/c52c7976844f3c449229a9195fb3f95091e55bbe) — `wind_agnet_v2.md` và bảng baseline Phase 0 đã bị xoá khi dọn lại cây thư mục 2026-09

## 1. Vấn đề và động lực

Model gateway hiện chạy **in-process** bên trong mỗi tiến trình Wind
(`ModelGatewayService` được dựng ở composition root
`runtime/wind-runtime/src/composition/providers.rs` dòng 259 và gọi đồng bộ qua
`GatewayModelPort::stream`). Cách này bộc lộ các giới hạn khi tải thật:

- **Timeout 120 giây áp dụng chung.** Một trần duy nhất cho queue + chờ quota +
  attempt + stream không phân biệt được reasoning dài, stream idle hay provider
  chậm; request hợp lệ bị cắt trong khi request treo vẫn chiếm slot.
- **Credential/quota multi-key chưa được quản lý.** Mỗi process tự giữ health
  state và tự chọn instance; nhiều Wind worker dùng chung một provider account
  không phối hợp được cooldown/rate limit, dẫn tới retry storm và 429 dây
  chuyền.
- **Independent rate limiting.** Không có nơi nào sở hữu tập trung "key nào còn
  dùng được, key nào cooldown, thử lại lúc nào"; giới hạn đồng thời bị tính
  riêng lẻ theo process thay vì theo tài nguyên provider.
- **Không phục hồi qua restart.** Request đang chờ/đang stream không tồn tại
  ngoài bộ nhớ process; client chết hoặc router chết là mất dấu request.

Động lực tách service: router trở thành **một service độc lập** sở hữu vòng đời
request (chọn key, quota, retry/fallback, deadline, persistence), còn Wind chỉ
gửi **một logical request** và theo dõi tiến độ. Việc này không chỉ là sửa retry:
nó đặt ra câu hỏi về kết nối Wind–Router, quyền sở hữu request, và trường hợp
mất kết nối trong khi provider vẫn đang xử lý.

## 2. Ràng buộc

- **Non-regression P35/P36/P37.** Canonical failure model + `RetryDirective`,
  provider health/circuit breaker, routing budget, route candidate, stream
  commitment barrier, cost/access policy (`FreeOnly` mặc định, explicit paid
  authorization, pricing freshness) giữ nguyên semantics. ADR này **không**
  rewrite ba ADR trước; nó di chuyển chúng vào một service.
- **Không nhân đôi retry.** Chỉ **một** tầng sở hữu retry/fallback: Router
  service. Wind client không retry provider; khi mất kết nối, client **truy vấn
  lại logical request cũ** trước khi làm bất cứ điều gì khác. Nghiệm thu Phase 0
  là: mỗi điểm gọi gateway có phương án chuyển đổi và không tồn tại hai tầng
  cùng sở hữu retry.
- **Fail-closed cost policy.** Router tự kiểm tra quyền truy cập và giới hạn cấu
  hình; client **không thể nâng quyền paid** bằng bất kỳ trường nào trong
  payload. Paid cần authorization `(provider, model)` tường minh; unknown cost bị
  deny; mọi thay đổi policy snapshot theo từng logical request.
- **Không rò rỉ secret sang Wind.** Credential resolver chỉ nằm ở phía router;
  Key/secret không bao giờ đi qua Wind process, không xuất hiện trong event,
  log, artifact hay lịch sử attempt (I01/I19, COST-12).
- **Không ghép stream.** Không stitch response hoặc tool-call fragments của hai
  attempt; sau commitment là terminal (ADR-008 invariant 28/29, I03).
- **Router không thực thi tool.** Tool execution và side-effect safety thuộc
  Wind agent (I05, I12).
- **Không tự fallback ngầm sang gateway cũ.** Khi service lỗi, không có đường
  fallback in-process mặc định vì sẽ tách đôi quota state và tạo request trùng
  (nguyên tắc này giữ nguyên sau khi tài liệu nguồn wind_agnet_v2.md bị xoá năm
  2026-09).
- **`ProviderErrorKind` là frozen contract**: chỉ thêm variant, không đổi tên.

## 3. Quyết định kiến trúc

### 3.1 Phân định quyền sở hữu (ownership)

```text
Wind Agent          sở hữu TASK lifecycle:
                    mục tiêu task, lịch sử hội thoại, tổng ngân sách,
                    thực thi tool, verification, turn/session state.

Router service      sở hữu REQUEST lifecycle:
                    1 logical request -> N physical attempts -> 1 committed outcome.
                    queue, credential/key selection, quota, retry, fallback,
                    deadline, persistence, recovery.
```

Bất biến trung tâm: **một logical request có thể có nhiều physical attempt,
nhưng chỉ có duy nhất một kết quả cuối được công nhận**. Không có hai tầng cùng
sở hữu retry. Task có thể sống lâu hơn một logical request (multi-step), và
logical request có thể sống lâu hơn một connection HTTP.

### 3.2 Hợp đồng client–service (REST + SSE)

| API | Mục đích |
|---|---|
| `POST /v1/model-requests` | Tạo hoặc nhận lại request theo idempotency key + payload hash |
| `GET /v1/model-requests/{id}` | Đọc trạng thái và kết quả cuối |
| `GET /v1/model-requests/{id}/events?after_seq=…` | SSE; reconnect nối lại từ event đã nhận |
| `POST /v1/model-requests/{id}/cancel` | Yêu cầu hủy idempotent |
| `GET /health/live` | Liveness của service |
| `GET /health/ready` | Service sẵn sàng nhận request (store/credential sẵn sàng) |

Wind dùng API tiện dụng `execute_and_wait(...)`: bên dưới client **submit rồi
theo dõi** request; "đồng bộ" là hành vi đối với agent, **không** bắt buộc một
HTTP connection tồn tại đến cuối. Request payload mang `request_id`,
`session_id`, `turn_id`, idempotency key + payload hash, model/provider
constraints, messages/tool schemas/generation, ngân sách time/token/attempt,
routing profile và cancellation context.

### 3.3 Ranh giới retry và commitment barrier

```text
Trước commitment:  Router được phép retry cùng route / đổi key cùng provider /
                   fallback provider-model khác trong ngân sách.
Sau commitment:    Terminal. Không retry, không đổi route, không stitch.
                   Trả "interrupted" rõ ràng; không replay mù.
```

Ranh giới commitment chuyển nguyên vẹn từ `StreamAssembler` in-process
(`first user-visible content` hoặc external action) sang router service. Router
chỉ **công bố** kết quả cuối cùng sau khi qua barrier; client chỉ nhận **một**
terminal outcome cho mỗi logical request (`Completed` / `Failed` / `Cancelled`).
"Provider chỉ xử lý đúng một lần" **không được hứa**: sau lỗi mạng/restart,
attempt có thể ở trạng thái chưa xác định; hệ thống bảo đảm không công nhận
nhiều kết quả cuối và ghi rõ attempt chưa xác định.

### 3.4 Phạm vi triển khai Phase 1–7

- **Một router instance**, bind **loopback mặc định**, xác thực bằng **local
  token**; phục vụ **nhiều Wind client worker**. Khi chạy container mới cấu hình
  địa chỉ/credential riêng, **không mở service ra mạng mặc định**.
- Phase 1: contract + service skeleton. Phase 2: persistence + restart recovery.
  Phase 3: credential pool + quota group. Phase 4: dispatch có chờ (wait-based
  routing). Phase 5: tách deadline + progress detection. Phase 6: tích hợp Wind
  client/CLI/diagnostics. Phase 7: integration & migration test.
- Trong giai đoạn chuyển đổi, **giữ đường gọi gateway cũ để đối chiếu**; chỉ
  chuyển mặc định sang service sau khi test tích hợp đạt.

### 3.5 Phương án chuyển đổi từng caller gateway

Điểm gọi production duy nhất hiện tại là composition root dựng gateway và
`GatewayModelPort` (bảng call site của baseline Phase 0 đã bị xoá khi dọn lại cây
thư mục 2026-09). Chiến lược:

1. **Thay thế bên dưới `ModelPort`.** Wind agent đã nói chuyện qua trait
   `wind_agent::ports::model_port::ModelPort` (`agent/wind-agent/src/execution/model_step.rs` dòng 213).
   Thêm implementation `RouterModelPort` (client HTTP/SSE) cạnh
   `GatewayModelPort`; composition root chọn một trong hai theo cấu hình. Agent
   core, tool loop và persistence **không đổi**.
2. **Giữ `GatewayConsumer`/`ModelStreamEvent` làm vocabulary.** SSE event của
   router serialize chính canonical `ModelStreamEvent`; CLI renderer
   (`CliConsumer`, `TaskConsumer`) và crash helper không phải viết lại.
3. **Di chuyển quyền sở hữu routing.** `build_candidates`, `dispatch`,
   `attempt`, health store, access policy, credential resolver chuyển sang
   executable service; `wind-model` tiếp tục là thư viện core dùng chung bởi cả
   gateway cũ và service mới (không fork logic).
4. **Loại bỏ retry 2 tầng.** `RetryPolicy`/`RoutingBudgetPolicy`/health/cooldown
   chỉ còn hiệu lực trong service. Client chỉ reconnect (`request_id` +
   `after_seq`) và gửi cancel; không có `max_attempts` ở tầng client.
5. **Cost policy fail-closed ở service.** Client không gửi trường quyền; service
   đọc policy/config của chính nó. `wind models`/`wind providers` chuyển sang đọc
   cost_class/eligibility/policy revision qua API service thay vì tự quyết.
6. **Test.** Deterministic tests vẫn chạy in-process gateway cũ để đối chiếu;
   thêm process integration (nhiều client, kill/restart router, reconnect,
   recovery) ở Phase 7.

## 4. Phân chia trách nhiệm

```text
Wind Agent / Router client   quyết định LÀM GÌ (task, tool, verification).
Router service               quyết định DÙNG key/route nào và NHƯ THẾ NÀO
                             (queue, quota, retry, fallback, deadline).
Provider adapter             HTTP/SSE + chuẩn hóa response/error.
Credential resolver          đọc secret phía router; không qua Wind.
```

Luồng đích:

```text
Task (Wind)
  -> Router client submit logical request (idempotency key + payload hash)
  -> Router service: persist Queued -> Running
  -> Credential pool chọn key (quota group, priority, concurrency)
  -> Dispatch (P35 reliability) trong ngân sách; chờ cooldown nếu cần
  -> Adapter -> provider
  -> Stream assembler + commitment barrier
  -> 1 committed outcome + events (SSE, seq tăng dần)
  -> Wind client nhận kết quả cuối + tiến độ; usage/attempts → storage/CLI
```

## 5. Thay đổi hành vi (không im lặng)

| Khía cạnh | Trước (in-process) | Sau (standalone service) |
|---|---|---|
| Vị trí router | trong mỗi process Wind | một service loopback dùng chung |
| Retry | tầng gateway trong process | tầng service (client không retry) |
| Mất kết nối | request thuộc sở hữu process | client query lại request cũ trước |
| Credential/quota | process-local | pool + quota group dùng chung |
| Timeout | một trần 120 s | profile: queue/quota/first-event/idle/attempt/deadline |
| Restart | mất request in-flight | persist + recovery; attempt chưa rõ được đánh dấu |
| Cost policy | process-local, client không nâng quyền | service fail-closed, client không thấy secret |
| Cancel | in-process signal | endpoint idempotent + reconnect an toàn |

## 6. Invariants

Kế thừa nguyên vẹn: ADR-008 I03/I05 (commitment/tool), I01/I19 (không secret),
P35 replay invariants; COST-01..COST-12 (ADR-016) và P37 pricing freshness.
Bổ sung cho kiến trúc service:

```text
ROUTER-01 One logical request has exactly one committed outcome.
ROUTER-02 Exactly one layer owns retry/fallback (the router service).
ROUTER-03 Client never holds provider credentials or secrets.
ROUTER-04 A client cannot widen paid authorization via payload.
ROUTER-05 Reconnect never creates a new attempt for the same logical request.
ROUTER-06 Post-commitment failures are terminal; no stream stitching.
ROUTER-07 Cancel is effective while queued, waiting for quota, or streaming.
ROUTER-08 A restart never produces two final outcomes for one request.
ROUTER-09 Waiting for quota does not consume the physical-attempt budget.
ROUTER-10 Request deadline starts at acceptance and never resets on retry.
```

## 7. Evidence (Phase 0)

- Call graph & data-flow audit + baseline manifest: tài liệu trong docs/refactor/
  đã bị xoá khi dọn lại cây thư mục 2026-09; số liệu audit giữ nguyên tại commit
  `c52c797`.
- `cargo test -p wind-model` — **150/150 pass** (unit 90, model_access_policy 23,
  model_contract 11, model_schema_drift 2, provider_reliability 20,
  stream_invariants 4) tại commit `c52c797`.
- Inventory điểm gọi trong bảng Phase 0, khẳng định **một** production call site
  (`GatewayModelPort::stream`) và một construction site
  (`runtime/wind-runtime/src/composition/providers.rs`).
- Test suite giả định gateway in-process được liệt kê đầy đủ để đối chiếu ở
  Phase 1 và Phase 7.

## 8. Trạng thái sau Phase 7

Phase 0–7 đã triển khai. Bằng chứng và phạm vi:

- Executable `wind-router` (REST + SSE, loopback, local token), persistence
  SQLite WAL, recovery sweep, credential pool + quota group + probe lease,
  wait-based dispatch, sáu mức timeout, `RouterModelPort` trong composition root
  của Wind, lệnh `wind router status|health|requests|request|cancel` và tài liệu
  cấu hình/migration/rollback.
- Gate phase và bằng chứng từng phase: ledger và báo cáo phase trước đây nằm ở
  docs/development/, đã bị xoá khi dọn lại cây thư mục 2026-09; bằng chứng còn
  giữ dưới `artifacts/evidence/`.
- **Fail-closed bind:** non-loopback bind mà không có token bị từ chối
  (`validate_bind_security`, Phase 7 hardening).
- **Retention:** chính sách retention/prune cho request terminal được cấu hình và
  thực thi qua store + `POST /v1/admin/prune` + `wind router prune`.
- **Observability:** `GET /v1/meta` (api version, service version) và
  `GET /metrics` (Prometheus text) bổ sung cho `/health/live|ready`.
- Quota group thực tế của Google vẫn do operator khai báo theo project/phạm vi;
  không mặc định mọi Google key dùng chung một quota.

Giới hạn còn lại (không thuộc ADR này):

- **Một router instance** (SQLite single-writer); "zero-downtime" là request sống
  qua restart + client reconnect, không phải active-active. Đa instance + store
  dùng chung nằm ngoài phạm vi.
- Chuyển mặc định sang service là **thao tác cấu hình của operator**
  (`WIND_ROUTER_URL`); không có fallback ngầm về gateway in-process.
- Composition provider thật + credential pool của production được nạp qua
  `WIND_ROUTER_CONFIG` (xem `docs/operations/router_configuration.md`); backend
  scripted vẫn là mặc định khi không có config.
- Live smoke/benchmark có harness riêng, chạy khi operator có credential
  (`docs/operations/router_live_smoke.md`); không chạy trong CI (CI cấm
  credential).

## Ghi chú sau cấu trúc 2026-09

Quyết định giữ nguyên; chỉ cập nhật vị trí file sau khi cây thư mục được dọn lại:

- core/agent/wind-agent/ → agent/wind-agent/.
- Composition root vẫn là `runtime/wind-runtime/`; executable router là
  `services/router/wind-router/`, thư viện routing dùng chung là
  `services/router/wind-model/`.
- Tài liệu nguồn wind_agnet_v2.md, bảng baseline Phase 0 và ledger phase (trước đây
  nằm trong docs/refactor/ và docs/development/) đã bị xoá khi dọn lại cây thư mục
  2026-09; tài liệu vận hành còn lại là
  [router configuration](../operations/router_configuration.md),
  [router migration/rollback](../operations/router_migration_and_rollback.md) và
  [router contract](../architecture/router-contract.md).
